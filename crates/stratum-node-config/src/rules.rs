//! Field-specific rules applied after the type check. Each returns a
//! lowercase message on failure and never echoes secret values.

use std::net::SocketAddr;

use stratum_node_core::{check_browser_origins, check_https_origin, BrowserOriginsError};

use crate::recipient;
#[cfg(doc)]
use crate::schema::MAX_BROWSER_ORIGINS;
use crate::schema::{MAX_BACKUP_RECIPIENTS, MAX_STEWARDS};
use crate::value::Value;

/// Longest accepted `node.name`, in characters.
const MAX_NODE_NAME_CHARS: usize = 64;

pub(crate) fn node_name(value: &Value) -> Result<(), String> {
    let s = value.as_str().unwrap_or_default();
    if s.is_empty() {
        return Err("must not be empty".to_owned());
    }
    if s.chars().count() > MAX_NODE_NAME_CHARS {
        return Err(format!("must be at most {MAX_NODE_NAME_CHARS} characters"));
    }
    if s.chars().any(char::is_control) {
        return Err("must not contain control characters".to_owned());
    }
    Ok(())
}

pub(crate) fn canonical_origin(value: &Value) -> Result<(), String> {
    let s = value.as_str().unwrap_or_default();
    if s.is_empty() {
        return Ok(());
    }
    check_https_origin(s).map_err(|err| err.to_string())
}

/// `node.browser_origins`: at most [`MAX_BROWSER_ORIGINS`] entries, each a
/// non-empty origin that passes the `node.canonical_origin` rule (so
/// `https://` only, a lowercase host, no path, and never `null`, `*` or a
/// wildcard), and no entry twice. The count is checked first. The rule is
/// [`check_browser_origins`], the function the gate decides a directory's
/// list by.
pub(crate) fn browser_origins(value: &Value) -> Result<(), String> {
    let list = value.as_string_list().unwrap_or_default();
    check_browser_origins(None, list).map_err(|err| err.to_string())
}

/// The cross-field rule between `node.browser_origins` and
/// `node.canonical_origin`: the node's own origin is never listed, since a
/// request from it is same-origin already. Only that finding is reported
/// here; any other is [`browser_origins`]'s.
pub(crate) fn browser_origins_beside(canonical: &str, origins: &[String]) -> Result<(), String> {
    match check_browser_origins(Some(canonical), origins) {
        Err(err @ BrowserOriginsError::Canonical { .. }) => Err(err.to_string()),
        _ => Ok(()),
    }
}

/// `membership.stewards`: at most [`MAX_STEWARDS`] entries, each an x-only
/// public key written as 64 lower-case hexadecimal digits with no prefix
/// (no `npub`, no `did:nostr:`) that names a point on secp256k1, and no
/// key twice. The count is checked first.
pub(crate) fn stewards(value: &Value) -> Result<(), String> {
    let list = value.as_string_list().unwrap_or_default();
    if list.len() > MAX_STEWARDS {
        return Err(format!(
            "must hold at most {MAX_STEWARDS} keys, found {}",
            list.len()
        ));
    }
    for (i, key) in list.iter().enumerate() {
        let n = i + 1;
        let hex = key.len() == 64
            && key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !hex {
            return Err(format!(
                "entry {n} must be an x-only public key in 64 lower-case hexadecimal digits, \
                 with no npub or did:nostr: prefix"
            ));
        }
        if !is_xonly_key(key) {
            return Err(format!("entry {n} is not a valid x-only public key"));
        }
        if list[..i].contains(key) {
            return Err(format!("entry {n} repeats an earlier entry"));
        }
    }
    Ok(())
}

/// Whether 64 lower-case hexadecimal digits are the x-coordinate of a
/// point on secp256k1, by `k256`.
fn is_xonly_key(hex: &str) -> bool {
    let mut bytes = [0u8; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        let Some(pair) = hex.get(2 * i..2 * i + 2) else {
            return false;
        };
        let Ok(value) = u8::from_str_radix(pair, 16) else {
            return false;
        };
        *byte = value;
    }
    k256::schnorr::VerifyingKey::from_bytes(&bytes.into()).is_ok()
}

/// Parses a listen address; shared with [`crate::Config`].
pub(crate) fn parse_loopback(s: &str) -> Result<SocketAddr, String> {
    let addr: SocketAddr = s
        .parse()
        .map_err(|_| "must be a socket address such as 127.0.0.1:7460 or [::1]:7460".to_owned())?;
    if !addr.ip().is_loopback() {
        return Err("must use a loopback ip address".to_owned());
    }
    Ok(addr)
}

pub(crate) fn loopback_socket_address(value: &Value) -> Result<(), String> {
    parse_loopback(value.as_str().unwrap_or_default()).map(|_| ())
}

pub(crate) fn absolute_path(value: &Value) -> Result<(), String> {
    let s = value.as_str().unwrap_or_default();
    let Some(rest) = s.strip_prefix('/') else {
        return Err("must be an absolute path starting with \"/\"".to_owned());
    };
    if rest.is_empty() {
        return Err("must not be the filesystem root".to_owned());
    }
    if s.chars().any(char::is_control) {
        return Err("must not contain control characters".to_owned());
    }
    if rest.ends_with('/') {
        return Err("must not end with \"/\"".to_owned());
    }
    for component in rest.split('/') {
        match component {
            "" => return Err("must not contain empty components".to_owned()),
            "." | ".." => return Err("must not contain \".\" or \"..\" components".to_owned()),
            _ => {}
        }
    }
    Ok(())
}

/// The cross-field rule between the two storage directories, checked only
/// when both are individually valid. Returns the message for `backup_dir`.
pub(crate) fn distinct_dirs(state_dir: &str, backup_dir: &str) -> Result<(), String> {
    let inside = |inner: &str, outer: &str| {
        inner
            .strip_prefix(outer)
            .is_some_and(|rest| rest.starts_with('/'))
    };
    if state_dir == backup_dir {
        Err("must differ from storage.state_dir".to_owned())
    } else if inside(backup_dir, state_dir) {
        Err("must not lie inside storage.state_dir".to_owned())
    } else if inside(state_dir, backup_dir) {
        Err("must not contain storage.state_dir".to_owned())
    } else {
        Ok(())
    }
}

/// At most [`MAX_BACKUP_RECIPIENTS`] entries, each an age post-quantum
/// hybrid recipient (ADR D14); see [`crate::recipient`] for exactly what is
/// checked. The count is checked first, so a list that is too long is
/// reported as such whatever its entries hold.
pub(crate) fn age_recipients(value: &Value) -> Result<(), String> {
    let list = value.as_string_list().unwrap_or_default();
    if list.len() > MAX_BACKUP_RECIPIENTS {
        return Err(format!(
            "must hold at most {MAX_BACKUP_RECIPIENTS} recipients, found {}",
            list.len()
        ));
    }
    for (i, r) in list.iter().enumerate() {
        recipient::check_post_quantum(r).map_err(|e| format!("entry {} {}", i + 1, e.message()))?;
    }
    Ok(())
}

/// `egress.lan_cidrs`: at most [`MAX_LAN_CIDRS`](stratum_node_core::MAX_LAN_CIDRS)
/// ranges, each in canonical form, inside private space, overlapping nothing
/// no class may reach, none twice; the same rules the egress service applies
/// to the ranges it is given, so that what is refused here is not honoured
/// there.
pub(crate) fn lan_cidrs(value: &Value) -> Result<(), String> {
    let list = value.as_string_list().unwrap_or_default();
    stratum_node_core::parse_lan_cidrs(list)
        .map(|_| ())
        .map_err(|(index, why)| {
            if index >= stratum_node_core::MAX_LAN_CIDRS
                && list.len() > stratum_node_core::MAX_LAN_CIDRS
            {
                format!(
                    "must hold at most {} ranges",
                    stratum_node_core::MAX_LAN_CIDRS
                )
            } else {
                format!("entry {} {why}", index + 1)
            }
        })
}

pub(crate) fn secret_ref(value: &Value) -> Result<(), String> {
    let s = value.as_str().unwrap_or_default();
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("must not contain whitespace or control characters".to_owned());
    }
    Ok(())
}
