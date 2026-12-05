//! E3b.33, the member listener (contract revision 2, last "Contract
//! changes" row): `--listen` takes a host name as well as an address,
//! resolved once at start through the same code as `--proxy-listen`, so the
//! deployment can bind it to the gate's `gate-edge` address alone instead
//! of every interface.

use std::net::SocketAddr;
use std::time::Duration;

use stratum_gate::{GateOptions, ManualClock, ProxyListen, StartError};
use tokio::net::TcpStream;

use crate::common::{get_req, options, pk, send, Harness, LogCapture, Upstream, T0};

/// Starts a gate on the stand-ins with `opts` applied to the harness's
/// ordinary options, returning what `start` answered.
async fn try_start(
    opts: impl FnOnce(GateOptions) -> GateOptions,
) -> Result<stratum_gate::GateHandle, StartError> {
    let tmp = tempfile::tempdir().expect("tempdir");
    let upstream = Upstream::start().await;
    let clock = ManualClock::new(T0);
    let log = LogCapture::default();
    stratum_gate::start(opts(options(&upstream, tmp.path(), &clock, &log))).await
}

/// A host name binds only the addresses it resolves to (`localhost`, which
/// on this test host answers loopback only), and each serves the member
/// listener. Another loopback address on the same port is not bound, which
/// an unspecified bind (`0.0.0.0`, every interface) would have accepted.
#[tokio::test]
async fn e3b_33_member_listen_host_binds_only_what_it_names() {
    let h = Harness::start_with(
        |o| o.with_listen_at("localhost:0".parse().expect("host")),
        |_| {},
    )
    .await;
    let gate = h.gate.as_ref().expect("gate");
    let addrs = gate.local_addrs().to_vec();
    assert!(!addrs.is_empty(), "at least one address bound");
    assert_eq!(gate.local_addr(), addrs[0], "first address");
    assert!(
        addrs.iter().all(|a| a.ip().is_loopback()),
        "localhost resolves to loopback only: {addrs:?}"
    );
    assert!(
        addrs.iter().all(|a| !a.ip().is_unspecified()),
        "nothing bound on every interface: {addrs:?}"
    );
    let target = format!("/pods/{}/", pk(&h.a));
    for addr in &addrs {
        let r = send(*addr, &get_req(&target, None)).await;
        assert_eq!(r.status, 401, "{addr} serves the member listener");
    }
    for addr in addrs.iter().filter(|a| a.is_ipv4()) {
        let other = SocketAddr::from(([127, 0, 0, 2], addr.port()));
        let refused = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(other))
            .await
            .expect("connect ends");
        assert!(
            refused.is_err(),
            "{other} is not bound: the name names only {addrs:?}"
        );
    }
}

/// A host name that resolves to nothing is refused at start, naming the
/// member listener, before anything is bound.
#[tokio::test]
async fn e3b_33_member_listen_host_that_resolves_to_nothing_is_refused() {
    let listen: ProxyListen = "stratum-gate-test.invalid:7461".parse().expect("host form");
    let refused = tokio::time::timeout(
        Duration::from_secs(60),
        try_start(|o| o.with_listen_at(listen)),
    )
    .await
    .expect("resolution ends")
    .expect_err("refused");
    assert!(
        matches!(&refused, StartError::ListenUnresolved { host, .. } if host == "stratum-gate-test.invalid"),
        "{refused:?}"
    );
    let message = refused.to_string();
    assert!(
        message.contains("member listener") && message.contains("stratum-gate-test.invalid"),
        "a clear message: {message}"
    );
}

/// A literal address behaves as before: loopback binds exactly it, and a
/// non-loopback address without the private-network assertion is refused
/// with `NotLoopback`, whether given as an address or through
/// `with_listen_at`.
#[tokio::test]
async fn e3b_33_member_listen_literal_address_behaves_as_before() {
    let gate = try_start(|o| o.with_listen("127.0.0.1:0".parse().expect("addr")))
        .await
        .expect("starts");
    assert_eq!(gate.local_addrs().len(), 1, "one address");
    assert_eq!(
        gate.local_addr().ip(),
        std::net::Ipv4Addr::LOCALHOST,
        "exactly the address given"
    );
    gate.shutdown().await;

    let unspecified: SocketAddr = "0.0.0.0:0".parse().expect("addr");
    for as_address in [true, false] {
        let refused = try_start(|o| {
            if as_address {
                o.with_listen(unspecified)
            } else {
                o.with_listen_at(ProxyListen::Addr(unspecified))
            }
        })
        .await
        .expect_err("refused");
        assert!(
            matches!(refused, StartError::NotLoopback(addr) if addr.ip().is_unspecified()),
            "{refused:?}"
        );
    }

    let gate = try_start(|o| {
        o.with_listen_at("0.0.0.0:0".parse().expect("addr"))
            .with_bind_private_network()
    })
    .await
    .expect("starts with the assertion");
    assert!(gate.local_addr().ip().is_unspecified(), "as before");
    gate.shutdown().await;
}
