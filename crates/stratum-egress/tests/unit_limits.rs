//! The shipped systemd unit leaves the proxy room for its threads and
//! descriptors (issue #76).

use stratum_egress::proxy::{descriptor_shortfall, BLOCKING_THREADS, MAX_CONNECTIONS};

/// Threads beside the blocking pool: the runtime workers, the signal and
/// timer machinery and the main thread.
const THREAD_MARGIN: u64 = 256;

fn unit_value(key: &str) -> u64 {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../deploy/host/stratum-egress-proxy@.service"
    );
    let text = std::fs::read_to_string(path).expect("the shipped unit is readable");
    let prefix = format!("{key}=");
    text.lines()
        .find_map(|line| line.strip_prefix(prefix.as_str()))
        .unwrap_or_else(|| panic!("the unit sets {key}"))
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("{key} is a plain number"))
}

#[test]
fn the_shipped_unit_has_room_for_the_blocking_pool_and_two_descriptors_a_tunnel() {
    let tasks = unit_value("TasksMax");
    let wanted = u64::try_from(BLOCKING_THREADS).unwrap() + THREAD_MARGIN;
    assert!(
        tasks >= wanted,
        "TasksMax={tasks} leaves no room for {BLOCKING_THREADS} blocking threads and {THREAD_MARGIN} more"
    );
    let files = unit_value("LimitNOFILE");
    assert_eq!(
        descriptor_shortfall(files, MAX_CONNECTIONS),
        None,
        "LimitNOFILE={files} is below what {MAX_CONNECTIONS} connections need"
    );
}
