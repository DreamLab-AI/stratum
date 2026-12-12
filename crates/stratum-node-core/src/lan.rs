//! The address classes of approved egress (Step 4f, slice 4): the table of
//! addresses no class may ever reach, networks (`Cidr`) and the rules that
//! decide whether an address belongs to the **LAN class**.
//!
//! The LAN class inverts the question the external class asks. The external
//! class reaches what is public; the LAN class reaches **only** what the
//! operator wrote in `egress.lan_cidrs`, and even there never:
//!
//! * loopback, the unspecified address, link-local space (the metadata
//!   address `169.254.169.254` among it, and AWS's IPv6 metadata network
//!   `fd00:ec2::/32`; and, by address, Alibaba's `100.100.100.200` and
//!   Google's `fd20:ce::254`, which lie inside private space), multicast, the reserved block `240.0.0.0/4` with the
//!   broadcast address, and the site-local block;
//! * an IPv4-mapped (`::ffff:a.b.c.d`), IPv4-compatible, NAT64 (`64:ff9b::/96`
//!   and `64:ff9b:1::/48`), 6to4 or Teredo address, **whatever IPv4 address it
//!   carries**: these forms are refused outright and never unwrapped,
//!   because the gateway that translates them may reach what the node must
//!   not;
//! * the network address and the directed broadcast address of an IPv4
//!   range the operator wrote;
//! * an address on a network the egress service itself is attached to (its
//!   bridge, whose gateway is the host).
//!
//! A range the operator writes must lie **inside private space** (the
//! RFC 1918 blocks, `100.64.0.0/10` and `fc00::/7`), have no host bits set,
//! and not overlap anything in the table above. The same rules run in three
//! places: when configuration is read, when a manifest names an IP literal,
//! and in the egress service, which does not trust the view for them.
//!
//! # Examples
//!
//! ```
//! use stratum_node_core::{lan_address_allowed, Cidr};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let ranges = [Cidr::parse("192.168.10.0/24")?];
//! let ip = |text: &str| text.parse().unwrap();
//! assert!(lan_address_allowed(ip("192.168.10.7"), &ranges, &[]));
//! // Outside the range, whatever else is true of it.
//! assert!(!lan_address_allowed(ip("192.168.11.7"), &ranges, &[]));
//! // The network and broadcast addresses of the range are not hosts.
//! assert!(!lan_address_allowed(ip("192.168.10.0"), &ranges, &[]));
//! assert!(!lan_address_allowed(ip("192.168.10.255"), &ranges, &[]));
//! // An IPv4-mapped form of an address in the range is refused, not unwrapped.
//! assert!(!lan_address_allowed(ip("::ffff:192.168.10.7"), &ranges, &[]));
//! // A range that reaches the metadata address cannot be written at all.
//! assert!(Cidr::parse("169.254.0.0/16")?.lan_refusal().is_some());
//! # Ok(())
//! # }
//! ```

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};

/// The most ranges `egress.lan_cidrs` may hold.
pub const MAX_LAN_CIDRS: usize = 16;

/// Ranges no class may ever reach; a LAN range may overlap none of them and
/// no address in them is ever classified LAN. IPv4 first, then IPv6. The
/// IPv6 entries `::/8` (which holds `::`, `::1`, the IPv4-compatible block
/// and the IPv4-mapped block `::ffff:0:0/96`), `64:ff9b::/96`,
/// `64:ff9b:1::/48`, `2001::/32` and `2002::/16` are the forms that carry
/// another address inside them.
const DENIED: [&str; 16] = [
    "0.0.0.0/8",
    "127.0.0.0/8",
    "169.254.0.0/16",
    "224.0.0.0/4",
    "240.0.0.0/4",
    "::/8",
    "64:ff9b::/96",
    "64:ff9b:1::/48",
    "100::/64",
    "2001::/32",
    "2002::/16",
    "fe80::/10",
    "fec0::/10",
    "ff00::/8",
    "fd00:ec2::/32",
    "2001:db8::/32",
];

/// Cloud metadata services that sit **inside private space**, so that a range
/// the operator may legitimately write (`100.64.0.0/10`, `fc00::/7`) can hold
/// them. They are refused address by address and are not part of the table a
/// range may not overlap, so the ranges stay writable. This is a **named
/// list**, not "every metadata address": Alibaba Cloud's
/// `100.100.100.200` and Google Cloud's IPv6 `fd20:ce::254` (both from those
/// vendors' own documentation), beside the link-local ones in the table
/// (`169.254.169.254`, and AWS's `fd00:ec2::254`).
const METADATA_HOSTS: [&str; 2] = ["100.100.100.200", "fd20:ce::254"];

/// The private space a LAN range must lie inside.
const PRIVATE: [&str; 5] = [
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "100.64.0.0/10",
    "fc00::/7",
];

/// Why a range is not accepted as a LAN range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LanCidrError {
    /// Not `address/prefix`, or the address is not in its canonical text,
    /// or the prefix is not a plain decimal number in range.
    #[error("not a network written as address/prefix in canonical form")]
    Syntax,
    /// Bits are set below the prefix (`192.168.1.5/24`).
    #[error("bits are set below the prefix length")]
    HostBits,
    /// The range reaches outside private space.
    #[error("the range is not inside private address space")]
    NotPrivate,
    /// The range overlaps loopback, link-local, multicast or another
    /// address that no class may reach.
    #[error("the range overlaps addresses no class may reach")]
    Denied,
}

/// A network: an address with its host bits clear, and a prefix length.
///
/// # Examples
///
/// ```
/// use stratum_node_core::Cidr;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let net = Cidr::parse("10.1.0.0/16")?;
/// assert!(net.contains("10.1.200.3".parse()?));
/// assert!(!net.contains("10.2.0.1".parse()?));
/// assert_eq!(net.to_string(), "10.1.0.0/16");
/// assert!(Cidr::parse("10.1.0.1/16").is_err(), "host bits");
/// assert!(Cidr::parse("10.1.0.0/033").is_err(), "not canonical");
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Cidr {
    v6: bool,
    network: u128,
    prefix: u8,
}

impl Cidr {
    /// Parses `address/prefix`. The address must be in the canonical text of
    /// its family (no leading zeros, no zone, lower-case compressed IPv6),
    /// the prefix a plain decimal number from 0 to 32 (IPv4) or 128 (IPv6),
    /// and no bit below the prefix may be set.
    ///
    /// # Errors
    ///
    /// [`LanCidrError::Syntax`] or [`LanCidrError::HostBits`].
    pub fn parse(text: &str) -> Result<Self, LanCidrError> {
        let (address, prefix) = text.split_once('/').ok_or(LanCidrError::Syntax)?;
        let ip: IpAddr = address.parse().map_err(|_| LanCidrError::Syntax)?;
        if ip.to_string() != address {
            return Err(LanCidrError::Syntax);
        }
        let plain = !prefix.is_empty()
            && prefix.bytes().all(|b| b.is_ascii_digit())
            && (prefix == "0" || !prefix.starts_with('0'));
        let prefix: u8 = prefix
            .parse()
            .ok()
            .filter(|_| plain)
            .ok_or(LanCidrError::Syntax)?;
        let (v6, bits, width) = widen(ip);
        if prefix > width {
            return Err(LanCidrError::Syntax);
        }
        let net = Self {
            v6,
            network: bits,
            prefix,
        };
        if net.network != bits & net.mask() {
            return Err(LanCidrError::HostBits);
        }
        Ok(net)
    }

    fn width(self) -> u8 {
        if self.v6 {
            128
        } else {
            32
        }
    }

    fn mask(self) -> u128 {
        let host = u32::from(self.width() - self.prefix);
        let all = if self.v6 {
            u128::MAX
        } else {
            u128::from(u32::MAX)
        };
        if host >= 128 {
            0
        } else {
            all & !((1_u128 << host) - 1)
        }
    }

    fn first(self) -> u128 {
        self.network
    }

    fn last(self) -> u128 {
        self.network
            | (!self.mask()
                & if self.v6 {
                    u128::MAX
                } else {
                    u128::from(u32::MAX)
                })
    }

    /// Returns the prefix length.
    pub fn prefix(self) -> u8 {
        self.prefix
    }

    /// Whether `ip` is in this network. An IPv4 address is never in an IPv6
    /// network, an IPv4-mapped address included.
    pub fn contains(self, ip: IpAddr) -> bool {
        let (v6, bits, _) = widen(ip);
        v6 == self.v6 && bits & self.mask() == self.network
    }

    /// Whether the two networks share an address.
    pub fn overlaps(self, other: Self) -> bool {
        self.v6 == other.v6 && self.first() <= other.last() && other.first() <= self.last()
    }

    /// Whether `other` lies entirely inside this network.
    pub fn covers(self, other: Self) -> bool {
        self.v6 == other.v6 && self.first() <= other.first() && other.last() <= self.last()
    }

    /// Returns the network address.
    pub fn network_address(self) -> IpAddr {
        if self.v6 {
            IpAddr::V6(Ipv6Addr::from(self.network))
        } else {
            IpAddr::V4(Ipv4Addr::from(u32::try_from(self.network).unwrap_or(0)))
        }
    }

    /// Whether `bits` is an address of this network that names no host: the
    /// network address (for IPv6 the Subnet-Router anycast address, which
    /// reaches a router) and, for an IPv4 network of 30 bits or fewer, the
    /// directed broadcast address. A point-to-point `/31` or `/32` (IPv6
    /// `/127` or `/128`) has none.
    fn is_edge(self, bits: u128) -> bool {
        if self.v6 {
            self.prefix <= 126 && bits == self.first()
        } else {
            self.prefix <= 30 && (bits == self.first() || bits == self.last())
        }
    }

    /// Why this range cannot be a LAN range, if it cannot: it must lie
    /// inside private space and overlap nothing no class may reach.
    pub fn lan_refusal(self) -> Option<LanCidrError> {
        if DENIED
            .iter()
            .filter_map(|text| Self::parse(text).ok())
            .any(|denied| denied.overlaps(self))
        {
            return Some(LanCidrError::Denied);
        }
        if !PRIVATE
            .iter()
            .filter_map(|text| Self::parse(text).ok())
            .any(|private| private.covers(self))
        {
            return Some(LanCidrError::NotPrivate);
        }
        None
    }
}

impl fmt::Display for Cidr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.network_address(), self.prefix)
    }
}

impl Serialize for Cidr {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Cidr {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

/// An address as (is IPv6, its bits, the width of its family).
fn widen(ip: IpAddr) -> (bool, u128, u8) {
    match ip {
        IpAddr::V4(v4) => (false, u128::from(u32::from(v4)), 32),
        IpAddr::V6(v6) => (true, u128::from(v6), 128),
    }
}

/// The environment variable that holds the node host's own addresses,
/// comma-separated: read by the egress service (also as `--host-address`)
/// and by the controller, which refuses a LAN range that covers one.
pub const HOST_ADDRESSES_ENV: &str = "STRATUM_EGRESS_HOST_ADDRESSES";

/// Reads the node host's own addresses from flag values and the
/// comma-separated text of [`HOST_ADDRESSES_ENV`]. Blank entries (a
/// trailing comma, an empty variable) are skipped; anything else must be a
/// canonical CIDR (`192.0.2.7/32`, `2001:db8::7/128`).
///
/// # Errors
///
/// A description of the first entry that is not a CIDR, so that a caller
/// can refuse to start on it. The entry is quoted; it is operator input.
///
/// # Examples
///
/// ```
/// use stratum_node_core::parse_host_addresses;
///
/// let found = parse_host_addresses(&["192.0.2.7/32".to_owned()], Some("2001:db8::7/128,")).unwrap();
/// assert_eq!(found.len(), 2);
/// assert!(parse_host_addresses(&["192.0.2.7".to_owned()], None).is_err());
/// ```
pub fn parse_host_addresses(flags: &[String], env: Option<&str>) -> Result<Vec<Cidr>, String> {
    flags
        .iter()
        .map(String::as_str)
        .chain(env.into_iter().flat_map(|text| text.split(',')))
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            Cidr::parse(entry).map_err(|err| format!("host address {entry:?} is not a CIDR: {err}"))
        })
        .collect()
}

/// The index of the first of `ranges` that shares an address with any of
/// `hosts`, if one does: a LAN range that covers an address the node host
/// holds.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{first_overlap, Cidr};
///
/// let ranges = [Cidr::parse("10.0.0.0/24").unwrap(), Cidr::parse("10.0.1.0/24").unwrap()];
/// let host = [Cidr::parse("10.0.1.7/32").unwrap()];
/// assert_eq!(first_overlap(&ranges, &host), Some(1));
/// assert_eq!(first_overlap(&ranges, &[]), None);
/// ```
pub fn first_overlap(ranges: &[Cidr], hosts: &[Cidr]) -> Option<usize> {
    ranges
        .iter()
        .position(|range| hosts.iter().any(|host| range.overlaps(*host)))
}

/// Reads a list of ranges as `egress.lan_cidrs` is written: at most
/// [`MAX_LAN_CIDRS`], each a [`Cidr`] that passes
/// [`lan_refusal`](Cidr::lan_refusal), no two the same.
///
/// # Errors
///
/// The index of the first range refused, and why.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{parse_lan_cidrs, LanCidrError};
///
/// let ok = parse_lan_cidrs(&["192.168.10.0/24".to_owned(), "fd12:3456::/48".to_owned()]);
/// assert_eq!(ok.map(|v| v.len()), Ok(2));
/// assert_eq!(parse_lan_cidrs(&["0.0.0.0/0".to_owned()]), Err((0, LanCidrError::Denied)));
/// assert_eq!(parse_lan_cidrs(&["8.8.8.0/24".to_owned()]), Err((0, LanCidrError::NotPrivate)));
/// ```
pub fn parse_lan_cidrs(texts: &[String]) -> Result<Vec<Cidr>, (usize, LanCidrError)> {
    if texts.len() > MAX_LAN_CIDRS {
        return Err((MAX_LAN_CIDRS, LanCidrError::Syntax));
    }
    let mut ranges: Vec<Cidr> = Vec::with_capacity(texts.len());
    for (index, text) in texts.iter().enumerate() {
        let range = Cidr::parse(text).map_err(|err| (index, err))?;
        if let Some(err) = range.lan_refusal() {
            return Err((index, err));
        }
        if ranges.contains(&range) {
            return Err((index, LanCidrError::Syntax));
        }
        ranges.push(range);
    }
    Ok(ranges)
}

/// Whether `ip` is in space no class may ever reach: the table in the
/// module documentation. An IPv4-mapped, IPv4-compatible, NAT64, 6to4 or
/// Teredo address is in it, whatever it carries.
///
/// # Examples
///
/// ```
/// use stratum_node_core::is_never_reachable;
///
/// for text in ["127.0.0.1", "169.254.169.254", "::1", "fe80::1", "224.0.0.1",
///              "255.255.255.255", "::ffff:10.0.0.1", "64:ff9b::a00:1", "2002:a00:1::1",
///              "fd00:ec2::254", "0.0.0.0"] {
///     assert!(is_never_reachable(text.parse().unwrap()), "{text}");
/// }
/// assert!(!is_never_reachable("192.168.1.1".parse().unwrap()));
/// assert!(!is_never_reachable("fd12:3456::1".parse().unwrap()));
/// ```
pub fn is_never_reachable(ip: IpAddr) -> bool {
    DENIED
        .iter()
        .filter_map(|text| Cidr::parse(text).ok())
        .any(|denied| denied.contains(ip))
        || METADATA_HOSTS
            .iter()
            .filter_map(|text| text.parse::<IpAddr>().ok())
            .any(|host| host == ip)
}

/// Whether `ip` is inside private space: the RFC 1918 blocks,
/// `100.64.0.0/10` and `fc00::/7`.
pub fn is_private_space(ip: IpAddr) -> bool {
    PRIVATE
        .iter()
        .filter_map(|text| Cidr::parse(text).ok())
        .any(|private| private.contains(ip))
}

/// Whether an IP literal may be named as a LAN destination in a manifest:
/// in private space and never in the table of addresses no class may reach.
/// Whether it is also in the node's `egress.lan_cidrs` is the node's
/// business, decided where the destination is offered and again where it is
/// connected to.
pub fn lan_literal_allowed(ip: IpAddr) -> bool {
    !is_never_reachable(ip) && is_private_space(ip)
}

/// Whether the egress service may connect to `ip` as a LAN address: it is in
/// one of `ranges`, in private space, never in the table of addresses no
/// class may reach, not the network or directed broadcast address of an IPv4
/// range, and not in any network in `own` (those the service is itself
/// attached to: its bridge, whose gateway is the host).
///
/// `ranges` are taken as given; a caller that does not trust them filters
/// them through [`Cidr::lan_refusal`] first, as the service does.
pub fn lan_address_allowed(ip: IpAddr, ranges: &[Cidr], own: &[Cidr]) -> bool {
    if is_never_reachable(ip) || !is_private_space(ip) {
        return false;
    }
    if own.iter().any(|network| network.contains(ip)) {
        return false;
    }
    let (_, bits, _) = widen(ip);
    ranges
        .iter()
        .any(|range| range.contains(ip) && !range.is_edge(bits))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("an address")
    }

    #[test]
    fn host_addresses_parse_from_flags_and_environment_and_reject_malformed() {
        let found = parse_host_addresses(&["192.0.2.7/32".to_owned()], Some(" 2001:db8::7/128 ,,"));
        assert_eq!(found.map(|v| v.len()), Ok(2));
        assert_eq!(parse_host_addresses(&[], Some("")), Ok(Vec::new()));
        for bad in [
            "192.0.2.7",
            "192.0.2.7/33",
            "192.0.2.7/24",
            "nonsense",
            "2001:db8::7/129",
        ] {
            assert!(
                parse_host_addresses(&[bad.to_owned()], None).is_err(),
                "{bad}"
            );
            assert!(parse_host_addresses(&[], Some(&format!("192.0.2.1/32,{bad}"))).is_err());
        }
    }

    #[test]
    fn a_range_is_canonical_with_no_host_bits() {
        for good in [
            "10.0.0.0/8",
            "192.168.10.0/24",
            "fd12:3456::/48",
            "10.0.0.7/32",
        ] {
            assert_eq!(Cidr::parse(good).expect(good).to_string(), good);
        }
        for (bad, why) in [
            ("10.0.0.1/8", LanCidrError::HostBits),
            ("10.0.0.0", LanCidrError::Syntax),
            ("10.0.0.0/", LanCidrError::Syntax),
            ("10.0.0.0/+8", LanCidrError::Syntax),
            ("10.0.0.0/08", LanCidrError::Syntax),
            ("10.0.0.0/33", LanCidrError::Syntax),
            ("010.0.0.0/8", LanCidrError::Syntax),
            ("fd12:3456:0::/48", LanCidrError::Syntax),
            ("FD12:3456::/48", LanCidrError::Syntax),
            ("fe80::1%eth0/64", LanCidrError::Syntax),
        ] {
            assert_eq!(Cidr::parse(bad), Err(why), "{bad}");
        }
    }

    #[test]
    fn a_lan_range_must_be_private_and_clear_of_the_table() {
        for good in [
            "10.0.0.0/8",
            "172.16.0.0/12",
            "192.168.0.0/16",
            "100.64.0.0/10",
            "fd12:3456::/48",
            "fc00::/8",
        ] {
            assert_eq!(Cidr::parse(good).expect(good).lan_refusal(), None, "{good}");
        }
        for (bad, why) in [
            ("0.0.0.0/0", LanCidrError::Denied),
            ("0.0.0.0/1", LanCidrError::Denied),
            ("128.0.0.0/1", LanCidrError::Denied),
            ("127.0.0.0/8", LanCidrError::Denied),
            ("127.1.0.0/16", LanCidrError::Denied),
            ("169.254.0.0/16", LanCidrError::Denied),
            ("169.254.169.254/32", LanCidrError::Denied),
            ("224.0.0.0/4", LanCidrError::Denied),
            ("240.0.0.0/4", LanCidrError::Denied),
            ("255.255.255.255/32", LanCidrError::Denied),
            ("::/0", LanCidrError::Denied),
            ("::1/128", LanCidrError::Denied),
            ("::ffff:0.0.0.0/96", LanCidrError::Denied),
            ("::ffff:10.0.0.0/104", LanCidrError::Denied),
            ("fc00::/7", LanCidrError::Denied),
            ("fe80::/10", LanCidrError::Denied),
            ("fd00:ec2::/32", LanCidrError::Denied),
            ("fd00::/8", LanCidrError::Denied),
            ("64:ff9b::/96", LanCidrError::Denied),
            ("2002::/16", LanCidrError::Denied),
            ("8.8.8.0/24", LanCidrError::NotPrivate),
            ("172.32.0.0/16", LanCidrError::NotPrivate),
            ("192.0.2.0/24", LanCidrError::NotPrivate),
            ("2a00::/12", LanCidrError::NotPrivate),
        ] {
            let net = Cidr::parse(bad).expect(bad);
            assert_eq!(net.lan_refusal(), Some(why), "{bad}");
        }
    }

    #[test]
    fn the_table_holds_what_it_says() {
        for text in [
            "127.0.0.1",
            "127.255.255.254",
            "0.0.0.0",
            "169.254.169.254",
            "169.254.0.1",
            "224.0.0.251",
            "239.255.255.250",
            "255.255.255.255",
            "240.0.0.1",
            "::",
            "::1",
            "::ffff:192.168.1.1",
            "::ffff:127.0.0.1",
            "::192.168.1.1",
            "64:ff9b::c0a8:101",
            "64:ff9b:1::1",
            "2002:c0a8:101::1",
            "2001:0:4136:e378:8000:63bf:3fff:fdd2",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "fd00:ec2::254",
            "100::1",
        ] {
            assert!(is_never_reachable(ip(text)), "{text}");
            assert!(
                !lan_address_allowed(
                    ip(text),
                    &[
                        Cidr::parse("10.0.0.0/8").unwrap(),
                        Cidr::parse("fc00::/7").unwrap()
                    ],
                    &[]
                ),
                "{text}"
            );
        }
        for text in [
            "10.0.0.1",
            "192.168.1.1",
            "172.16.5.5",
            "100.64.1.1",
            "fd12::1",
            "fc00::1",
        ] {
            assert!(!is_never_reachable(ip(text)), "{text}");
            assert!(is_private_space(ip(text)), "{text}");
        }
        for text in [
            "8.8.8.8",
            "1.1.1.1",
            "2606:4700::1111",
            "172.32.0.1",
            "192.169.0.1",
        ] {
            assert!(!is_private_space(ip(text)), "{text}");
        }
    }

    #[test]
    fn an_address_is_lan_only_inside_a_range_and_clear_of_the_edges_and_own_networks() {
        let ranges = [
            Cidr::parse("192.168.10.0/24").unwrap(),
            Cidr::parse("10.5.5.0/31").unwrap(),
            Cidr::parse("fd12:3456::/48").unwrap(),
        ];
        let own = [Cidr::parse("192.168.10.128/25").unwrap()];
        assert!(lan_address_allowed(ip("192.168.10.7"), &ranges, &own));
        assert!(
            !lan_address_allowed(ip("192.168.10.0"), &ranges, &own),
            "network address"
        );
        assert!(
            !lan_address_allowed(ip("192.168.10.255"), &ranges, &own),
            "broadcast"
        );
        assert!(
            !lan_address_allowed(ip("192.168.10.129"), &ranges, &own),
            "own network"
        );
        assert!(
            !lan_address_allowed(ip("192.168.10.7"), &[], &own),
            "no ranges"
        );
        assert!(
            !lan_address_allowed(ip("192.168.11.7"), &ranges, &own),
            "outside"
        );
        // A point-to-point /31 has no network or broadcast address.
        assert!(lan_address_allowed(ip("10.5.5.0"), &ranges, &[]));
        assert!(lan_address_allowed(ip("10.5.5.1"), &ranges, &[]));
        assert!(lan_address_allowed(ip("fd12:3456::1"), &ranges, &own));
        assert!(!lan_address_allowed(ip("fd12:3457::1"), &ranges, &own));
        // A hand-written range that is not private is never honoured.
        let public = [Cidr::parse("8.8.8.0/24").unwrap()];
        assert!(!lan_address_allowed(ip("8.8.8.8"), &public, &[]));
    }

    #[test]
    fn a_list_of_ranges_is_bounded_and_has_no_repeat() {
        let many: Vec<String> = (0..=MAX_LAN_CIDRS)
            .map(|n| format!("10.{n}.0.0/16"))
            .collect();
        assert_eq!(
            parse_lan_cidrs(&many),
            Err((MAX_LAN_CIDRS, LanCidrError::Syntax))
        );
        assert!(parse_lan_cidrs(&many[..MAX_LAN_CIDRS]).is_ok());
        let twice = vec!["10.0.0.0/8".to_owned(), "10.0.0.0/8".to_owned()];
        assert_eq!(parse_lan_cidrs(&twice), Err((1, LanCidrError::Syntax)));
        assert_eq!(parse_lan_cidrs(&[]), Ok(Vec::new()));
    }

    /// Cloud metadata services inside private space are refused by address,
    /// and a range that holds them stays writable.
    #[test]
    fn metadata_hosts_inside_private_space_are_refused_by_address() {
        let ranges = [
            Cidr::parse("100.64.0.0/10").unwrap(),
            Cidr::parse("fd20::/16").unwrap(),
        ];
        for range in &ranges {
            assert_eq!(range.lan_refusal(), None, "{range} stays writable");
        }
        for text in ["100.100.100.200", "fd20:ce::254"] {
            assert!(is_never_reachable(ip(text)), "{text}");
            assert!(!lan_address_allowed(ip(text), &ranges, &[]), "{text}");
        }
        // Its neighbours are ordinary addresses of the range.
        for text in ["100.100.100.201", "100.100.100.199", "fd20:ce::253"] {
            assert!(lan_address_allowed(ip(text), &ranges, &[]), "{text}");
        }
    }

    /// The all-zero host of an IPv6 range (Subnet-Router anycast) is not a
    /// host, as the network address of an IPv4 range is not; a `/128` is.
    #[test]
    fn the_ipv6_network_address_is_not_a_host() {
        let ranges = [
            Cidr::parse("fd12:3456::/48").unwrap(),
            Cidr::parse("fd12:9999::7/128").unwrap(),
        ];
        assert!(!lan_address_allowed(ip("fd12:3456::"), &ranges, &[]));
        assert!(lan_address_allowed(ip("fd12:3456::1"), &ranges, &[]));
        assert!(lan_address_allowed(ip("fd12:9999::7"), &ranges, &[]));
    }
}
