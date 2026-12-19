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
///
/// Two modes:
///
/// - **Listed** ([`Allowlist::new`]): a host must match an exact entry or a
///   `*.suffix` entry.
/// - **Any public host** ([`Allowlist::any_public_host`]): every host name
///   passes the name check. This is for a single-operator node whose
///   workspaces need unhindered web access. The other guards are unchanged:
///   IP literals are still refused, the port list still applies, and the
///   proxy still drops every DNS answer that is not a public address
///   ([`is_public_ip`]), so the LAN, loopback and cloud metadata stay out of
///   reach.
///
/// ```
/// use stratum_egress::Allowlist;
///
/// let listed = Allowlist::new(vec!["example.org".to_owned()], vec![443]);
/// assert!(listed.allows_host("example.org"));
/// assert!(!listed.allows_host("rust-lang.org"));
///
/// let open = Allowlist::any_public_host(vec![443]);
/// assert!(open.allows_host("rust-lang.org"));
/// assert!(!open.allows_host("192.0.2.1"), "IP literals stay refused");
/// assert!(!open.allows_port(22), "ports still apply");
/// ```
#[derive(Debug, Clone)]
pub struct Allowlist {
    patterns: Vec<String>,
    allowed_ports: Vec<u16>,
    any_host: bool,
}

impl Allowlist {
    /// Builds an allowlist from domain patterns (exact host or `*.suffix`) and
    /// allowed destination TCP ports.
    ///
    /// Each pattern is trimmed and lower-cased. Text from a `#` onwards is a
    /// comment, whether the line starts with it or it follows an entry
    /// (`example.org  # why`), and blank results are dropped.
    pub fn new(patterns: impl IntoIterator<Item = String>, allowed_ports: Vec<u16>) -> Self {
        let patterns = patterns
            .into_iter()
            .filter_map(|p| {
                let entry = p.split('#').next().unwrap_or("").trim();
                (!entry.is_empty()).then(|| entry.to_ascii_lowercase())
            })
            .collect();
        Self {
            patterns,
            allowed_ports,
            any_host: false,
        }
    }

    /// Builds an allowlist that accepts any host name on the given ports.
    ///
    /// IP literals are still refused, and the proxy still dials only public
    /// addresses after resolution; see the type-level documentation.
    pub fn any_public_host(allowed_ports: Vec<u16>) -> Self {
        Self {
            patterns: Vec::new(),
            allowed_ports,
            any_host: true,
        }
    }

    /// Returns `true` when this list accepts any host name
    /// ([`Allowlist::any_public_host`]).
    pub fn is_any_public_host(&self) -> bool {
        self.any_host
    }

    /// Returns the number of domain patterns held (zero in any-host mode).
    pub fn pattern_count(&self) -> usize {
        self.patterns.len()
    }

    /// Returns `true` when `port` is permitted.
    pub fn allows_port(&self, port: u16) -> bool {
        self.allowed_ports.contains(&port)
    }

    /// Returns `true` when `host` matches an exact entry or `*.suffix` entry,
    /// or, in any-host mode, when it is a non-empty host name.
    /// Raw IP literals are never permitted, in either mode.
    pub fn allows_host(&self, host: &str) -> bool {
        let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty() || host.parse::<IpAddr>().is_ok() {
            return false;
        }
        if self.any_host {
            return true;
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

/// Returns `true` strictly for globally routable public IP addresses.
///
/// The test is positive: an address is public only when it is in a range
/// that is allocated to be reached across the Internet and in none of the
/// special-purpose ranges inside it.
///
/// - IPv4 refuses `0.0.0.0/8`, `10.0.0.0/8`, `100.64.0.0/10`,
///   `127.0.0.0/8`, `169.254.0.0/16`, `172.16.0.0/12`, `192.0.0.0/24`,
///   `192.0.2.0/24`, `192.88.99.0/24`, `192.168.0.0/16`, `198.18.0.0/15`,
///   `198.51.100.0/24`, `203.0.113.0/24`, `224.0.0.0/4`, `240.0.0.0/4` and
///   the broadcast address.
/// - IPv6 is public only inside `2000::/3`, minus `2001::/23` (Teredo,
///   benchmarking, `ORCHID`, and the other special-purpose blocks),
///   `2001:db8::/32` (documentation), `2002::/16` (6to4) and `3fff::/20`
///   (documentation). Everything else is refused, which covers `::`, `::1`,
///   the IPv4-compatible `::/96`, NAT64 (`64:ff9b::/96` and
///   `64:ff9b:1::/48`), `fc00::/7`, `fe80::/10`, `fec0::/10` and
///   `ff00::/8`.
/// - An IPv4-mapped address (`::ffff:a.b.c.d`) is refused, never judged by
///   the IPv4 address it carries. No public service publishes one, and the
///   mapped form is the one a list of the host's own IPv4 addresses (which
///   is matched on the form given) would not catch. A caller that holds a
///   mapped address from a socket and means the IPv4 address calls
///   [`IpAddr::to_canonical`] first, as the gateway does.
///
/// A range that translates to or embeds an IPv4 address (NAT64, 6to4,
/// Teredo, IPv4-compatible, IPv4-mapped) is refused rather than judged by
/// the embedded address: the translating gateway may reach what the node
/// cannot.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let special = matches!(
        (a, b, c),
        (0 | 10 | 127 | 224..=255, _, _)
            | (100, 64..=127, _)
            | (169, 254, _)
            | (172, 16..=31, _)
            | (192, 0, 0 | 2)
            | (192, 88, 99)
            | (192, 168, _)
            | (198, 18 | 19, _)
            | (198, 51, 100)
            | (203, 0, 113)
    );
    !special
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if ip.to_ipv4_mapped().is_some() {
        return false;
    }
    let [s0, s1, ..] = ip.segments();
    let global_unicast = (s0 & 0xe000) == 0x2000;
    let special = (s0 == 0x2001 && (s1 < 0x0200 || s1 == 0x0db8))
        || s0 == 0x2002
        || (s0 == 0x3fff && (s1 & 0xf000) == 0);
    global_unicast && !special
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
        assert!(!list.allows_host("192.0.2.1"), "ip literal blocked");
        assert!(list.allows_port(443), "443 allowed");
        assert!(!list.allows_port(80), "80 blocked");
        assert!(!list.is_any_public_host(), "listed mode by default");
    }

    #[test]
    fn inline_comments_and_blank_lines_are_not_patterns() {
        let list = Allowlist::new(
            [
                "# a heading",
                "example.org   # why it is here",
                "*.example.net#tight",
                "",
                "   ",
                "  # indented comment",
            ]
            .map(str::to_owned),
            vec![443],
        );
        assert_eq!(list.pattern_count(), 2);
        assert!(list.allows_host("example.org"), "entry before a comment");
        assert!(list.allows_host("a.example.net"), "comment with no space");
        assert!(!list.allows_host("#"), "a comment is not a host");
    }

    #[test]
    fn any_public_host_accepts_names_and_keeps_the_other_guards() {
        let list = Allowlist::any_public_host(vec![443]);
        assert!(list.is_any_public_host());
        assert_eq!(list.pattern_count(), 0);
        for host in [
            "rust-lang.org",
            "en.wikipedia.org",
            "posccaesar.org",
            "WWW.EXAMPLE.CO.UK",
            "example.org.",
        ] {
            assert!(list.allows_host(host), "{host} should pass");
        }
        for refused in ["", "  ", ".", "192.0.2.1", "10.0.0.1", "::1", "2001:db8::1"] {
            assert!(!list.allows_host(refused), "{refused:?} should be refused");
        }
        assert!(list.allows_port(443));
        assert!(!list.allows_port(22), "the port list still applies");
    }

    #[test]
    fn anti_ssrf_blocks_private_and_metadata_ips() {
        for blocked in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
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

    /// SJ99: every special-purpose range is refused, at its first and last
    /// address and one inside; the neighbours that are public are not.
    #[test]
    fn sj99_every_special_purpose_range_is_refused() {
        let refused = [
            // IPv4
            "0.0.0.0",
            "0.255.255.255",
            "10.0.0.1",
            "10.255.255.255",
            "100.64.0.0",
            "100.127.255.255",
            "127.0.0.1",
            "127.255.255.255",
            "169.254.0.0",
            "169.254.169.254",
            "172.16.0.0",
            "172.31.255.255",
            "192.0.0.0",
            "192.0.0.255",
            "192.0.2.0",
            "192.0.2.255",
            "192.88.99.1",
            "192.168.0.1",
            "192.168.255.255",
            "198.18.0.0",
            "198.19.255.255",
            "198.51.100.0",
            "198.51.100.255",
            "203.0.113.0",
            "203.0.113.255",
            "224.0.0.1",
            "239.255.255.255",
            "240.0.0.0",
            "255.255.255.254",
            "255.255.255.255",
            // IPv4-mapped carrying a refused address
            "::ffff:10.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:192.168.1.1",
            "::ffff:169.254.169.254",
            "::ffff:0.0.0.0",
            // IPv6: unspecified, loopback, IPv4-compatible, NAT64, 6to4, Teredo
            "::",
            "::1",
            "::10.0.0.1",
            "::8.8.8.8",
            "64:ff9b::a00:1",
            "64:ff9b::808:808",
            "64:ff9b:1::1",
            "64:ff9b:1:ffff::1",
            "2002::1",
            "2002:a00:1::1",
            "2002:808:808::1",
            "2001:0::1",
            "2001:0:4136:e378:8000:63bf:3fff:fdd2",
            "2001:1::1",
            "2001:2::1",
            "2001:10::1",
            "2001:1ff::1",
            // IPv6: documentation, site-local, unique-local, link-local, multicast, discard
            "2001:db8::1",
            "2001:db8:ffff::1",
            "3fff::1",
            "3fff:fff::1",
            "fec0::1",
            "feff::1",
            "fc00::1",
            "fd00::1",
            "fdff::1",
            "fe80::1",
            "febf::1",
            "ff00::1",
            "ff02::1",
            "100::1",
            "5f00::1",
            "4000::1",
            "8000::1",
            "e000::1",
            // IPv4-mapped, whatever the IPv4 address: refused, not judged.
            "::ffff:8.8.8.8",
            "::ffff:93.184.216.35",
            "::ffff:10.0.0.1",
        ];
        for text in refused {
            let ip: IpAddr = text.parse().expect(text);
            assert!(!is_public_ip(ip), "{text} must be refused");
        }
    }

    /// SJ99: the neighbours of each special-purpose range, and ordinary
    /// global unicast addresses, are public.
    #[test]
    fn sj99_the_neighbours_of_the_special_ranges_are_public() {
        let public = [
            "1.1.1.1",
            "8.8.8.8",
            "9.255.255.255",
            "11.0.0.0",
            "100.63.255.255",
            "100.128.0.0",
            "126.255.255.255",
            "128.0.0.1",
            "169.253.255.255",
            "169.255.0.0",
            "172.15.255.255",
            "172.32.0.0",
            "192.0.1.1",
            "192.0.3.1",
            "192.88.98.1",
            "192.88.100.1",
            "192.167.255.255",
            "192.169.0.0",
            "198.17.255.255",
            "198.20.0.0",
            "198.51.99.1",
            "198.51.101.1",
            "203.0.112.1",
            "203.0.114.1",
            "223.255.255.255",
            "2001:200::1",
            "2001:4860:4860::8888",
            "2606:4700:4700::1111",
            "2a00:1450:4009:81f::200e",
            "2003::1",
            "2400:cb00::1",
            "3ffe::1",
            "3ffe:ffff::1",
            "2000::1",
        ];
        for text in public {
            let ip: IpAddr = text.parse().expect(text);
            assert!(is_public_ip(ip), "{text} must be allowed");
        }
    }
}
