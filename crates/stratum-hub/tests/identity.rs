//! Running a server as another user: what the hub refuses.

mod common;

use stratum_hub::{Config, Hub};

fn text(dir: &tempfile::TempDir, extra: &str) -> String {
    format!(
        "socket_dir = {:?}\n[[server]]\nname = \"web\"\nkind = \"resident\"\n\
         command = \"/bin/sh\"\n{extra}\n",
        dir.path().display().to_string()
    )
}

#[tokio::test]
async fn a_user_the_hub_cannot_become_is_refused_at_start() {
    // Nobody but root may become another uid; the tests do not run as root.
    assert_ne!(rustix::process::geteuid().as_raw(), 0, "precondition");
    let dir = tempfile::tempdir().expect("tempdir");
    let config = Config::parse(&text(&dir, "user = 65534\ngroup = 65534")).expect("valid config");
    let error = Hub::start(&config).expect_err("must be refused");
    assert!(error.to_string().contains("web"), "{error}");
}

#[tokio::test]
async fn the_hubs_own_user_is_accepted() {
    let uid = rustix::process::geteuid().as_raw();
    let dir = tempfile::tempdir().expect("tempdir");
    let config = Config::parse(&text(&dir, &format!("user = {uid}"))).expect("valid config");
    let hub = Hub::start(&config).expect("its own uid needs no privilege");
    hub.shutdown().await;
}

#[test]
fn a_group_without_a_user_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(Config::parse(&text(&dir, "group = \"docker\"")).is_err());
}

#[test]
fn supplementary_groups_are_not_a_key() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(Config::parse(&text(&dir, "user = 1\ngroups = [1]")).is_err());
}
