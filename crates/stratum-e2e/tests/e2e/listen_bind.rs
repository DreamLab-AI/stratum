//! The administrator listener is bound to one address, not to every
//! interface (E1.1, issue 123).
//!
//! Linux routes all of 127/8 to the loopback device, so two loopback
//! addresses stand in for two container networks: a node that binds one of
//! them must refuse a connection to the other at the TCP level. A 403 would
//! mean the boundary was the `Host` rule, which does not tell peers apart;
//! a refused connection means it is the bind.

use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use crate::support::process::listen_addresses;
use crate::support::stack::free_port;
use crate::support::{http, Stack};

/// `stratumd serve --listen 127.0.0.2:PORT --bind-private-network`
/// answers `/healthz` on `127.0.0.2` and refuses a connection to the same
/// port on `127.0.0.3`, whatever `Host` the request would have carried.
#[test]
fn a_listener_bound_to_one_address_refuses_the_others() {
    let port = free_port();
    let stack = Stack::start_unclaimed_listening_on(&format!("127.0.0.2:{port}"));
    let bound: SocketAddr = format!("127.0.0.2:{port}").parse().expect("addr");

    let health = http::exchange(
        bound,
        &http::request("GET", "/healthz", &format!("127.0.0.1:{port}"), &[], None),
    );
    assert_eq!(health.status, 200, "healthz on the bound address");

    let rows = listen_addresses(stack.controller_pid(), port);
    assert_eq!(
        rows,
        vec!["127.0.0.2".parse::<std::net::Ipv4Addr>().expect("addr")],
        "the only LISTEN row on {port} is 127.0.0.2, not 0.0.0.0"
    );

    let other: SocketAddr = format!("127.0.0.3:{port}").parse().expect("addr");
    let refused = TcpStream::connect_timeout(&other, Duration::from_secs(3))
        .expect_err("a connection to the unbound address");
    assert_eq!(
        refused.kind(),
        std::io::ErrorKind::ConnectionRefused,
        "refused by the bind, not answered: {refused}"
    );
    // The exact case in the issue: a loopback Host, from an address the
    // listener is not bound to. It never gets as far as a Host check.
    assert!(
        http::try_exchange(
            other,
            &http::request("GET", "/healthz", &format!("127.0.0.1:{port}"), &[], None),
        )
        .is_none(),
        "no answer from {other}"
    );
}
