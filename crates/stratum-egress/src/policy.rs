//! Domain allowlist and anti-SSRF IP address filtering.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Default allowlisted HTTPS destinations for coding harnesses (Claude Code,
/// Codex, Antigravity, `OpenCode`) and code/package registries.
pub const DEFAULT_ALLOWLIST: &[&str] = &[
    // Anthropic (Claude Code)
    "api.anthropic.com",
    "*.anthropic.com",
    "claude.ai",
    "*.claude.ai",
    "claude.com",
    "*.claude.com",
    // OpenAI (Codex)
    "api.openai.com",
    "*.openai.com",
    "chatgpt.com",
    "*.chatgpt.com",
    // Google (Antigravity / Gemini)
    "*.googleapis.com",
    "accounts.google.com",
    "oauth2.googleapis.com",
    "cloudcode-pa.googleapis.com",
    // OpenCode / multi-LLM
    "openrouter.ai",
    "*.openrouter.ai",
    "opencode.ai",
    "*.opencode.ai",
    "models.dev",
    "*.models.dev",
    // Code & package registries
    "github.com",
    "api.github.com",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
    "crates.io",
    "static.crates.io",
    "index.crates.io",
    "registry.npmjs.org",
    "pypi.org",
    "files.pythonhosted.org",
];

/// Returns the default allowlist patterns as owned strings.
pub fn default_allowlist() -> Vec<String> {
    DEFAULT_ALLOWLIST.iter().map(|s| (*s).to_owned()).collect()
}

/// Domain and port allowlist enforced on every HTTP `CONNECT` request.
#[derive(Debug, Clone)]
pub struct Allowlist {
    patterns: Vec<String>,
    allowed_ports: Vec<u16>,
}

impl Allowlist {
    /// Builds an allowlist from domain patterns (exact host or `*.suffix`) and
    /// allowed destination TCP ports.
    pub fn new(patterns: impl IntoIterator<Item = String>, allowed_ports: Vec<u16>) -> Self {
        let patterns = patterns
            .into_iter()
            .map(|p| p.trim().to_ascii_lowercase())
            .filter(|p| !p.is_empty() && !p.starts_with('#'))
            .collect();
        Self {
            patterns,
            allowed_ports,
        }
    }

    /// Returns `true` when `port` is permitted.
    pub fn allows_port(&self, port: u16) -> bool {
        self.allowed_ports.contains(&port)
    }

    /// Returns `true` when `host` matches an exact entry or `*.suffix` entry.
    /// Raw IP literals are never permitted by domain patterns.
    pub fn allows_host(&self, host: &str) -> bool {
        let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty() || host.parse::<IpAddr>().is_ok() {
            return false;
        }
        for pat in &self.patterns {
            if let Some(suffix) = pat.strip_prefix("*.") {
                if host.len() > suffix.len() + 1
                    && host.ends_with(suffix)
                    && host.as_bytes()[host.len() - suffix.len() - 1] == b'.'
                {
                    return true;
                }
            } else if host == *pat {
                return true;
            }
        }
        false
    }
}

/// Returns `true` strictly for globally routable public IP addresses, refusing
/// loopback, RFC 1918 private, CGNAT (`100.64.0.0/10`), link-local / cloud
/// metadata (`169.254.0.0/16`), multicast, documentation, and IPv6 ULA/mapped
/// private addresses.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    let is_cgnat = a == 100 && (64..=127).contains(&b);
    let is_benchmark = a == 198 && (b == 18 || b == 19);
    !ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_broadcast()
        && !ip.is_documentation()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && a != 0
        && a < 240
        && !is_cgnat
        && !is_benchmark
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    let seg0 = ip.segments()[0];
    let is_ula = (seg0 & 0xfe00) == 0xfc00;
    let is_link_local = (seg0 & 0xffc0) == 0xfe80;
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && !is_ula
        && !is_link_local
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_exact_and_wildcard_matching() {
        let list = Allowlist::new(default_allowlist(), vec![443]);
        assert!(list.allows_host("api.anthropic.com"), "exact match");
        assert!(
            list.allows_host("platform.claude.com"),
            "claude.com wildcard match"
        );
        assert!(list.allows_host("claude.ai"), "claude.ai exact match");
        assert!(list.allows_host("API.OPENAI.COM"), "case-insensitive");
        assert!(
            list.allows_host("generativelanguage.googleapis.com"),
            "wildcard match"
        );
        assert!(
            !list.allows_host("googleapis.com"),
            "wildcard requires subdomain"
        );
        assert!(
            !list.allows_host("evilgoogleapis.com"),
            "wildcard requires dot boundary"
        );
        assert!(!list.allows_host("example.com"), "unlisted blocked");
        assert!(!list.allows_host("10.10.10.1"), "ip literal blocked");
        assert!(list.allows_port(443), "443 allowed");
        assert!(!list.allows_port(80), "80 blocked");
    }

    #[test]
    fn anti_ssrf_blocks_private_and_metadata_ips() {
        for blocked in [
            "127.0.0.1",
            "10.10.10.1",
            "172.16.0.1",
            "192.168.2.1",
            "169.254.169.254",
            "100.89.121.85",
            "0.0.0.0",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:10.10.10.1",
            "::ffff:127.0.0.1",
        ] {
            let ip: IpAddr = blocked.parse().unwrap();
            assert!(!is_public_ip(ip), "{blocked} must be rejected");
        }
        for allowed in ["1.1.1.1", "8.8.8.8", "140.82.121.4", "2606:4700:4700::1111"] {
            let ip: IpAddr = allowed.parse().unwrap();
            assert!(is_public_ip(ip), "{allowed} must be allowed");
        }
    }
}
