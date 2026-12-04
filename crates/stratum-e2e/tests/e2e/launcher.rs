//! Scenario 9: the launcher's closed-registration guarantee in the full
//! stack (E2.17) and `/readyz` (E2.19).

use crate::support::{http, tree, Stack, ORIGIN, POD_VERSION};

/// The eight variables the launcher passes, and no others.
const SERVER_ENV: [&str; 8] = [
    "JSS_HOST",
    "JSS_PORT",
    "JSS_ROOT",
    "JSS_BASE_URL",
    "JSS_PUBLIC_BASE_URL",
    "SOLID_ADMIN_KEY",
    "SOLID_ALLOWED_ORIGINS",
    "RUST_LOG",
];

/// Every stack starts the launcher with `JSS_OPEN_REGISTRATION=true`,
/// `JSS_INVITE_ONLY=false`, `JSS_CONFIG` and `JSS_TRUST_PROXY` in its
/// environment. The pod server it became still has registration closed,
/// holds exactly the eight variables and no arguments, refuses a
/// well-formed `POST /.pods` and creates nothing; `/readyz` reports the
/// pod reachable, at the pinned version, registration closed, and `build`.
#[test]
fn registration_stays_closed_and_readyz_reports_the_pod() {
    let stack = Stack::fresh(&[]);
    let pid = stack.pod_pid();

    let exe = std::fs::read_link(format!("/proc/{pid}/exe")).expect("server executable");
    let bins = crate::support::binaries::binaries();
    assert_eq!(
        exe,
        std::fs::canonicalize(&bins.pod_server).expect("pod server path"),
        "the launcher replaced itself with the pod server"
    );
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).expect("cmdline");
    assert_eq!(
        cmdline
            .split(|b| *b == 0)
            .filter(|arg| !arg.is_empty())
            .count(),
        1,
        "no arguments beyond argv[0]"
    );
    let environ = std::fs::read(format!("/proc/{pid}/environ")).expect("environ");
    let mut names: Vec<String> = environ
        .split(|b| *b == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let text = String::from_utf8_lossy(entry);
            text.split_once('=')
                .map_or(&*text, |(name, _)| name)
                .to_owned()
        })
        .collect();
    names.sort();
    let mut expected: Vec<String> = SERVER_ENV.iter().map(|name| (*name).to_owned()).collect();
    expected.sort();
    assert_eq!(names, expected, "exactly the eight variables");
    let base = environ
        .split(|b| *b == 0)
        .find_map(|entry| entry.strip_prefix(b"JSS_BASE_URL="))
        .expect("JSS_BASE_URL");
    assert_eq!(base, ORIGIN.as_bytes());

    let nodeinfo = http::exchange(
        stack.pod_addr(),
        &http::request("GET", "/.well-known/nodeinfo/2.1", "127.0.0.1", &[], None),
    );
    assert_eq!(nodeinfo.status, 200, "{}", nodeinfo.text());
    let info: serde_json::Value = serde_json::from_slice(&nodeinfo.body).expect("nodeinfo JSON");
    assert_eq!(info["openRegistrations"], false, "{info}");
    assert_eq!(info["software"]["version"], POD_VERSION, "{info}");

    let before = tree(&stack.dirs.pods);
    let register = http::exchange(
        stack.pod_addr(),
        &http::request(
            "POST",
            "/.pods",
            "127.0.0.1",
            &[("Content-Type", "application/json")],
            Some(br#"{"name":"intruder"}"#),
        ),
    );
    assert_eq!(register.status, 403, "{}", register.text());
    assert_eq!(
        tree(&stack.dirs.pods),
        before,
        "registration created nothing"
    );
    assert!(
        !stack.dirs.pods.join("intruder").exists()
            && !stack.dirs.pods.join("pods/intruder").exists(),
        "no intruder pod"
    );

    let status = stack.admin(&["--json", "status"]).ok().json();
    assert_eq!(status["status"], "ready", "{status}");
    assert_eq!(status["pod"]["reachable"], true, "{status}");
    assert_eq!(status["pod"]["version"], POD_VERSION, "{status}");
    assert_eq!(status["pod"]["open_registrations"], false, "{status}");
    assert!(status["pod"]["free_bytes"].is_u64(), "{status}");
    assert_eq!(
        status["build"]["version"],
        env!("CARGO_PKG_VERSION"),
        "{status}"
    );
    // Outside an image build the lock file hash is not embedded.
    assert!(status["build"]["lock_sha256"].is_null(), "{status}");
}
