//! The lease directory and socket modes hold whatever the process umask:
//! `chmod` after `mkdir` and after `bind` (plan 3.8, contract "Processes
//! and networks"). The umask is process-wide, so this binary holds one
//! test.

#[path = "proxy/support.rs"]
mod support;

use std::os::unix::fs::MetadataExt as _;

use rustix::fs::Mode;
use support::{lease, lease_id, pod, request, Harness};

#[tokio::test]
async fn e3b_33_lease_directory_0750_and_socket_0660_under_umask_077() {
    let previous = rustix::process::umask(Mode::from_raw_mode(0o077));
    let h = Harness::new(vec![lease(1)]).await;
    let dir = h.lease_dir().join(lease_id(1).to_hex());
    let dir_mode = std::fs::metadata(&dir).expect("dir").mode() & 0o7777;
    let socket_mode = std::fs::symlink_metadata(h.socket(1))
        .expect("socket")
        .mode()
        & 0o7777;
    let answer = h
        .send(
            1,
            &request(
                "GET",
                &pod("inputs/a"),
                Some(&Harness::bearer(1)),
                &[],
                None,
            ),
        )
        .await;
    rustix::process::umask(previous);
    assert_eq!(dir_mode, 0o750, "lease directory mode under umask 077");
    assert_eq!(socket_mode, 0o660, "lease socket mode under umask 077");
    assert_eq!(answer.status, 201, "and it is served: {}", answer.text());
}
