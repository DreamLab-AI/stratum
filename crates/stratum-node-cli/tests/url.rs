//! Loopback-only URLs, and that proxies are never used.

mod support;

use std::net::TcpListener;

use stratum_node_cli::{exit, LoopbackUrl, ParseUrlError};
use support::{FakeNode, Fixture};

#[test]
fn non_loopback_urls_are_refused_before_any_connection() {
    // A listener on a real non-loopback address would prove nothing here;
    // what matters is that the CLI refuses at parse time with the usage code.
    let fx = Fixture::new();
    for url in [
        "http://192.0.2.10:7460",
        "http://10.0.0.1:7460",
        "http://128.0.0.1:7460",
        "http://127.1:7460",
        "http://example.org:7460",
        "http://localhost.example.org:7460",
        "http://[::2]:7460",
        "http://0.0.0.0:7460",
        "https://127.0.0.1:7460",
        "ftp://127.0.0.1:7460",
        "http://user:pw@127.0.0.1:7460",
        "http://127.0.0.1:7460?x=1",
        "http://LOCALHOST:7460",
        "http://127.0.0.1:0",
        "http://127.0.0.1:65536",
        "127.0.0.1:7460",
    ] {
        let run = fx.run(url, &["status"]);
        assert_eq!(run.code, i32::from(exit::USAGE), "{url}: {}", run.stderr);
        assert!(run.stdout.is_empty(), "{url}");
    }
}

#[test]
fn the_url_option_overrides_the_environment_and_is_validated() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    let run = fx.run("http://127.0.0.1:9", &["status", "--url", &node.url()]);
    assert_eq!(
        run.code,
        i32::from(exit::UNCONFIGURED),
        "stderr: {}",
        run.stderr
    );
    let run = fx.run(&node.url(), &["status", "--url", "http://192.0.2.1:1"]);
    assert_eq!(run.code, i32::from(exit::USAGE));
}

#[test]
fn a_path_on_the_url_is_refused_for_api_commands() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    let run = fx.run(&format!("{}/api", node.url()), &["status"]);
    assert_eq!(run.code, i32::from(exit::USAGE), "stderr: {}", run.stderr);
    assert!(node.take().is_empty(), "nothing was sent");
}

#[test]
fn proxy_environment_variables_are_ignored() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    let proxy = TcpListener::bind("127.0.0.1:0").expect("bind proxy");
    proxy.set_nonblocking(true).expect("nonblocking");
    let proxy_url = format!(
        "http://127.0.0.1:{}",
        proxy.local_addr().expect("addr").port()
    );
    let run = fx.run_env(
        &node.url(),
        &["status"],
        &[
            ("HTTP_PROXY", &proxy_url),
            ("http_proxy", &proxy_url),
            ("ALL_PROXY", &proxy_url),
            ("all_proxy", &proxy_url),
            ("NO_PROXY", ""),
        ],
    );
    assert_eq!(
        run.code,
        i32::from(exit::UNCONFIGURED),
        "stderr: {}",
        run.stderr
    );
    assert_eq!(
        node.take().len(),
        1,
        "the request reached the node directly"
    );
    assert!(proxy.accept().is_err(), "the proxy saw no connection");
}

#[test]
fn canonical_form_always_has_a_port() {
    let cases = [
        ("http://127.0.0.1", "127.0.0.1:80", ""),
        ("http://127.0.0.1:7460/", "127.0.0.1:7460", ""),
        ("http://[::1]:7460", "[::1]:7460", ""),
        (
            "http://localhost:8080/api/v1/bootstrap/claim",
            "localhost:8080",
            "/api/v1/bootstrap/claim",
        ),
    ];
    for (text, authority, path) in cases {
        let url: LoopbackUrl = text.parse().expect(text);
        assert_eq!(url.authority(), authority, "{text}");
        assert_eq!(url.path(), path, "{text}");
        assert_eq!(
            url.to_url_string(),
            format!("http://{authority}{path}"),
            "{text}"
        );
    }
}

#[test]
fn parse_errors_name_the_reason() {
    assert_eq!(
        "https://127.0.0.1".parse::<LoopbackUrl>(),
        Err(ParseUrlError::NotHttp)
    );
    assert_eq!(
        "http://128.0.0.3".parse::<LoopbackUrl>(),
        Err(ParseUrlError::NotLoopback)
    );
    assert_eq!(
        "http://a@127.0.0.1".parse::<LoopbackUrl>(),
        Err(ParseUrlError::UserInfo)
    );
    assert_eq!(
        "http://127.0.0.1:x".parse::<LoopbackUrl>(),
        Err(ParseUrlError::InvalidPort)
    );
    assert_eq!(
        "http://[::1]x".parse::<LoopbackUrl>(),
        Err(ParseUrlError::InvalidPort)
    );
    assert_eq!(
        "http://127.0.0.1/a b".parse::<LoopbackUrl>(),
        Err(ParseUrlError::InvalidPath)
    );
    assert_eq!(
        "http://127.0.0.1/a#f".parse::<LoopbackUrl>(),
        Err(ParseUrlError::InvalidPath)
    );
    assert_eq!(
        "http://127.0.0.1/%41".parse::<LoopbackUrl>(),
        Err(ParseUrlError::InvalidPath)
    );
}
