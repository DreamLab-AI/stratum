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
    // A system without IPv6 has no table; that is no networks, not a failure.
    let v6 = std::fs::read_to_string("/proc/net/ipv6_route").unwrap_or_default();
    let mut networks = parse_route_table(&v4);
    networks.extend(parse_ipv6_route_table(&v6));
    Some(networks)
}

/// The on-link IPv4 networks of a `/proc/net/route` table: every row with
/// no gateway and a non-empty mask. Addresses are the kernel's host-order
/// hexadecimal, which on a little-endian machine is the address's bytes
/// reversed.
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
            if prefix == 0 || mask.swap_bytes().leading_ones() != u32::from(prefix) {
                return None;
            }
            let [a, b, c, d] = u32::from_str_radix(destination, 16).ok()?.to_le_bytes();
            let network = Cidr::parse(&format!("{}/{prefix}", Ipv4Addr::new(a, b, c, d))).ok()?;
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

    const V4: &str =
        "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
eth0\t00000000\t010011AC\t0003\t0\t0\t0\t00000000\t0\t0\t0
eth0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0
eth1\t0064A8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0
eth2\t0000FEA9\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0
eth3\t0100A8C0\t010011AC\t0003\t0\t0\t0\t00FFFFFF\t0\t0\t0
";

    #[test]
    fn the_on_link_routes_are_the_networks() {
        let found: Vec<String> = parse_route_table(V4)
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
        let ragged = "h\neth0\t000011AC\t00000000\t0001\t0\t0\t0\t0100FFFF\t0\t0\t0\n";
        assert_eq!(parse_route_table(ragged), Vec::<Cidr>::new());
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
}
