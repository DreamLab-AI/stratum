//! The networks this service is attached to, read from the kernel's own
//! routing tables (Linux): the on-link routes, which are the subnets of its
//! interfaces. An address in one of them is never reached as a LAN address,
//! because the gateway of the service's own bridge is the host, and the
//! other addresses on that bridge are other containers.

use std::net::{Ipv4Addr, Ipv6Addr};

use stratum_node_core::Cidr;

/// Reads the on-link networks of the running system. Anything that cannot be
/// read is `None`: the caller then has no reading and must fail closed.
pub fn read_own_networks() -> Option<Vec<Cidr>> {
    let v4 = std::fs::read_to_string("/proc/net/route").ok()?;
    // A system without IPv6 has no table (`NotFound`); that is no IPv6
    // networks. Any other failure to read it is no reading at all.
    let v6 = read_or_empty("/proc/net/ipv6_route")?;
    let addresses = read_or_empty("/proc/net/if_inet6")?;
    own_networks_of(&v4, &v6, &addresses)
}

/// A file's text, empty when it does not exist, `None` on any other failure.
fn read_or_empty(path: &str) -> Option<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(String::new()),
        Err(_) => None,
    }
}

/// The networks the route tables and the interface addresses describe, or
/// `None` when they cannot be trusted. Two checks keep the LAN class closed on a table this parser did
/// not understand: the IPv4 table must hold an on-link row (every interface
/// with an address has one), and an IPv6 table that yields no on-link row
/// while `if_inet6` lists a global-scope address is IPv6 that is live but
/// unread, so the answer is "no reading", not "no IPv6 networks".
fn own_networks_of(v4: &str, v6: &str, addresses: &str) -> Option<Vec<Cidr>> {
    let mut networks = parse_route_table(v4);
    if networks.is_empty() {
        return None;
    }
    let v6_networks = parse_ipv6_route_table(v6);
    if v6_networks.is_empty() && has_global_ipv6_address(addresses) {
        return None;
    }
    networks.extend(v6_networks);
    // The interface addresses themselves, independent of the route parser:
    // each global address with its prefix length is a network of its own.
    for network in global_ipv6_networks(addresses) {
        if !networks.contains(&network) {
            networks.push(network);
        }
    }
    Some(networks)
}

/// The network of every global-scope address of `/proc/net/if_inet6`
/// (fields: address as 32 hex digits, interface index, prefix length in
/// hex, scope, flags, name), with its prefix length. A line this cannot
/// read adds nothing.
fn global_ipv6_networks(text: &str) -> Vec<Cidr> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let (address, prefix, scope) = (fields.first()?, fields.get(2)?, fields.get(3)?);
            if *scope != "00" || address.len() != 32 {
                return None;
            }
            let prefix = u8::from_str_radix(prefix, 16)
                .ok()
                .filter(|p| (1..=128).contains(p))?;
            let bits = u128::from_str_radix(address, 16).ok()?;
            let mask = u128::MAX << (128 - u32::from(prefix));
            Cidr::parse(&format!("{}/{prefix}", Ipv6Addr::from(bits & mask))).ok()
        })
        .collect()
}

/// Whether `/proc/net/if_inet6` lists an address of global scope (the scope
/// field, the fourth, is `00`); loopback (`10`) and link-local (`20`) do not
/// count, because they would not make an on-link route a reading requires.
fn has_global_ipv6_address(text: &str) -> bool {
    text.lines()
        .any(|line| line.split_whitespace().nth(3) == Some("00"))
}

/// The on-link IPv4 networks of a `/proc/net/route` table: every row with
/// no gateway and a non-empty mask. The kernel prints each `__be32` as a
/// native `%08X`, so the bytes of the address are the native bytes of the
/// number, on any endianness.
pub fn parse_route_table(text: &str) -> Vec<Cidr> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let (destination, gateway, mask) = (fields.get(1)?, fields.get(2)?, fields.get(7)?);
            if u32::from_str_radix(gateway, 16).ok()? != 0 {
                return None;
            }
            let mask = u32::from_str_radix(mask, 16).ok()?;
            let prefix = u8::try_from(mask.count_ones()).ok()?;
            if prefix == 0
                || u32::from_be_bytes(mask.to_ne_bytes()).leading_ones() != u32::from(prefix)
            {
                return None;
            }
            let octets = u32::from_str_radix(destination, 16).ok()?.to_ne_bytes();
            let network = Cidr::parse(&format!("{}/{prefix}", Ipv4Addr::from(octets))).ok()?;
            Some(network)
        })
        .collect()
}

/// The on-link IPv6 networks of a `/proc/net/ipv6_route` table: every row
/// with an all-zero next hop and a non-empty prefix.
pub fn parse_ipv6_route_table(text: &str) -> Vec<Cidr> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let (destination, prefix, next_hop) = (fields.first()?, fields.get(1)?, fields.get(4)?);
            if destination.len() != 32
                || next_hop.len() != 32
                || next_hop.bytes().any(|b| b != b'0')
            {
                return None;
            }
            let prefix = u8::from_str_radix(prefix, 16)
                .ok()
                .filter(|p| (1..=128).contains(p))?;
            let bits = u128::from_str_radix(destination, 16).ok()?;
            Cidr::parse(&format!("{}/{prefix}", Ipv6Addr::from(bits))).ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row of `/proc/net/route` as the kernel prints it on this machine.
    fn row(iface: &str, destination: [u8; 4], gateway: [u8; 4], mask: [u8; 4]) -> String {
        let hex = |octets: [u8; 4]| format!("{:08X}", u32::from_ne_bytes(octets));
        format!(
            "{iface}\t{}\t{}\t0001\t0\t0\t0\t{}\t0\t0\t0\n",
            hex(destination),
            hex(gateway),
            hex(mask)
        )
    }

    fn v4_table() -> String {
        let header =
            "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n";
        let none = [0; 4];
        format!(
            "{header}{}{}{}{}{}",
            row("eth0", none, [172, 17, 0, 1], none),
            row("eth0", [172, 17, 0, 0], none, [255, 255, 0, 0]),
            row("eth1", [192, 168, 100, 0], none, [255, 255, 255, 0]),
            row("eth2", [169, 254, 0, 0], none, [255, 255, 0, 0]),
            row(
                "eth3",
                [192, 168, 1, 0],
                [172, 17, 0, 1],
                [255, 255, 255, 0]
            ),
        )
    }

    #[test]
    fn the_on_link_routes_are_the_networks() {
        let found: Vec<String> = parse_route_table(&v4_table())
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            found,
            ["172.17.0.0/16", "192.168.100.0/24", "169.254.0.0/16"],
            "no default route, nothing behind a gateway"
        );
    }

    #[test]
    fn a_ragged_mask_or_a_short_row_is_left_out() {
        assert_eq!(parse_route_table("h\nx\n"), Vec::<Cidr>::new());
        let ragged = format!(
            "h\n{}",
            row("eth0", [172, 17, 0, 0], [0; 4], [255, 0, 255, 255])
        );
        assert_eq!(parse_route_table(&ragged), Vec::<Cidr>::new());
        assert_eq!(parse_route_table(""), Vec::<Cidr>::new());
    }

    #[test]
    fn the_on_link_ipv6_routes_are_the_networks() {
        let table = "\
fd120000000000000000000000000000 40 00000000000000000000000000000000 00 00000000000000000000000000000000 00000100 00000001 00000000 00000001 eth0
00000000000000000000000000000000 00 00000000000000000000000000000000 00 fe800000000000000000000000000001 00000400 00000001 00000000 00000003 eth0
fe800000000000000000000000000000 40 00000000000000000000000000000000 00 00000000000000000000000000000000 00000100 00000001 00000000 00000001 eth0
fd340000000000000000000000000000 40 00000000000000000000000000000000 00 fe800000000000000000000000000001 00000100 00000001 00000000 00000003 eth0
";
        let found: Vec<String> = parse_ipv6_route_table(table)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(found, ["fd12::/64", "fe80::/64"]);
    }

    /// The tables are read the same way whatever the machine's byte order,
    /// because the numbers are built from the native bytes: a `/24` is a `/24`.
    #[test]
    fn a_native_encoding_of_the_mask_is_a_contiguous_prefix() {
        let table = format!(
            "h\n{}",
            row("eth0", [10, 1, 2, 0], [0; 4], [255, 255, 255, 0])
        );
        let found: Vec<String> = parse_route_table(&table)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(found, ["10.1.2.0/24"]);
    }

    /// No on-link row at all is a table this parser did not understand, and
    /// that is no reading; an IPv6 table that is absent is no IPv6 networks.
    #[test]
    fn a_table_without_an_on_link_row_is_no_reading() {
        let only_default = format!("h\n{}", row("eth0", [0; 4], [172, 17, 0, 1], [0; 4]));
        assert_eq!(own_networks_of(&only_default, "", ""), None);
        assert_eq!(own_networks_of("", "", ""), None);
        let one = format!(
            "h\n{}",
            row("eth0", [10, 1, 2, 0], [0; 4], [255, 255, 255, 0])
        );
        assert_eq!(own_networks_of(&one, "", "").map(|n| n.len()), Some(1));
    }

    const GLOBAL: &str = "fd120000000000000000000000000002 02 40 00 80 eth0\n";
    const LOCAL_ONLY: &str = "00000000000000000000000000000001 01 80 10 80 lo\nfe800000000000000000000000000002 02 40 20 80 eth0\n";

    fn one_v4() -> String {
        format!(
            "h\n{}",
            row("eth0", [10, 1, 2, 0], [0; 4], [255, 255, 255, 0])
        )
    }

    /// Live IPv6 that reads as no routes (an absent, masked or unparsable
    /// table) is no reading; so is a global address with only rows the
    /// parser leaves out. IPv6 that is genuinely off, or only loopback and
    /// link-local, is no IPv6 networks.
    #[test]
    fn live_ipv6_that_reads_as_no_routes_is_no_reading() {
        assert_eq!(own_networks_of(&one_v4(), "", GLOBAL), None);
        assert_eq!(own_networks_of(&one_v4(), "garbage\n", GLOBAL), None);
        assert_eq!(own_networks_of(&one_v4(), "", "").map(|n| n.len()), Some(1));
        assert_eq!(
            own_networks_of(&one_v4(), "", LOCAL_ONLY).map(|n| n.len()),
            Some(1)
        );
        let table = "fd120000000000000000000000000000 40 00000000000000000000000000000000 00 00000000000000000000000000000000 00000100 00000001 00000000 00000001 eth0\n";
        assert_eq!(
            own_networks_of(&one_v4(), table, GLOBAL).map(|n| n.len()),
            Some(2)
        );
    }

    /// A global interface address is a network of its own, whatever the
    /// route table lists: a table that holds only a local `/128` row and
    /// lacks the prefix row still excludes the address's whole network.
    #[test]
    fn a_global_interface_address_is_excluded_with_its_prefix_length() {
        let local = "fd120000000000000000000000000002 80 00000000000000000000000000000000 00 00000000000000000000000000000000 00000000 00000001 00000000 80200001 lo\n";
        let found = own_networks_of(&one_v4(), local, GLOBAL).unwrap();
        let text: Vec<String> = found.iter().map(ToString::to_string).collect();
        assert!(
            text.contains(&"fd12::/64".to_string()),
            "the /64 of the address: {text:?}"
        );
        assert_eq!(global_ipv6_networks(LOCAL_ONLY).len(), 0);
        assert_eq!(global_ipv6_networks("not a line\nfd12 02 40 00\n").len(), 0);
    }
}
