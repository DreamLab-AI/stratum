//! Configuration refusals and start-up checks, through the public API.

use std::os::unix::fs::{symlink, PermissionsExt as _};

use stratum_hub::{Config, Hub, Server, StartError};

fn text(dir: &std::path::Path, server: &str) -> String {
    format!("socket_dir = {:?}\n{server}", dir.display().to_string())
}

const GOOD: &str = "[[server]]\nname = \"a\"\nkind = \"resident\"\ncommand = \"/bin/true\"\n";

#[test]
fn a_bad_name_a_missing_command_and_a_relative_command_are_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bad_name = text(
        dir.path(),
        "[[server]]\nname = \"Bad Name\"\nkind = \"resident\"\ncommand = \"/bin/sh\"\n",
    );
    let error = Config::parse(&bad_name).expect_err("bad name").to_string();
    assert!(
        error.contains("must match [a-z0-9][a-z0-9-]{0,62}"),
        "{error}"
    );

    let missing = text(
        dir.path(),
        "[[server]]\nname = \"a\"\nkind = \"resident\"\n",
    );
    let error = Config::parse(&missing).expect_err("no command").to_string();
    assert!(error.contains("command"), "{error}");

    let relative = text(
        dir.path(),
        "[[server]]\nname = \"a\"\nkind = \"resident\"\ncommand = \"sh\"\n",
    );
    assert!(Config::parse(&relative)
        .expect_err("relative")
        .to_string()
        .contains("absolute"));
}

#[test]
fn a_world_readable_env_file_is_refused_with_a_clear_message() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("x.env");
    std::fs::write(&file, "TOKEN=secret-value\n").expect("write");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    let server = format!("{GOOD}env_file = {:?}\n", file.display().to_string());
    let error = Config::parse(&text(dir.path(), &server))
        .expect_err("0644")
        .to_string();
    assert!(error.contains("readable by group or others"), "{error}");
    assert!(error.contains("x.env"), "names the file: {error}");
    assert!(!error.contains("secret-value"), "never the value: {error}");

    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    assert!(
        Config::parse(&text(dir.path(), &server)).is_ok(),
        "0600 is accepted"
    );
}

#[test]
fn a_symlinked_socket_dir_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let real = dir.path().join("real");
    std::fs::create_dir(&real).expect("mkdir");
    let link = dir.path().join("link");
    symlink(&real, &link).expect("symlink");
    let error = Config::parse(&text(&link, GOOD))
        .expect_err("symlink")
        .to_string();
    assert!(error.contains("symlink"), "{error}");
}

#[tokio::test]
async fn start_refuses_a_socket_dir_that_others_can_write() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o777)).expect("chmod");
    let config = Config::parse(&text(dir.path(), GOOD)).expect("valid text");
    let error = Hub::start(&config).expect_err("unsafe directory");
    assert!(matches!(error, StartError::SocketDir { .. }), "{error}");
}

#[tokio::test]
async fn start_replaces_a_stale_socket_but_not_a_file_or_a_live_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("stratum-hub-9720.sock");

    // A socket nothing listens on, left by a crashed run.
    drop(std::os::unix::net::UnixListener::bind(&socket).expect("bind"));
    let hub = Hub::start(&Config::parse(&text(dir.path(), GOOD)).expect("config"))
        .expect("a stale socket is replaced");

    // A second hub on the same path must not steal it, nor unlink it.
    let inode = std::os::unix::fs::MetadataExt::ino(&std::fs::symlink_metadata(&socket).unwrap());
    let second = Hub::start(&Config::parse(&text(dir.path(), GOOD)).expect("config"));
    assert!(
        matches!(second, Err(StartError::AlreadyServing(_))),
        "{second:?}"
    );
    let after = std::fs::symlink_metadata(&socket).expect("still there");
    assert_eq!(std::os::unix::fs::MetadataExt::ino(&after), inode);
    hub.shutdown().await;

    // A regular file is never replaced.
    std::fs::write(&socket, "not a socket").expect("write");
    let third = Hub::start(&Config::parse(&text(dir.path(), GOOD)).expect("config"));
    assert!(matches!(third, Err(StartError::NotASocket(_))), "{third:?}");
    assert_eq!(
        std::fs::read_to_string(&socket).expect("read"),
        "not a socket"
    );
}

#[tokio::test]
async fn a_failed_start_leaves_no_sockets_behind() {
    let dir = tempfile::tempdir().expect("tempdir");
    // The second server's socket path is taken by a regular file.
    std::fs::write(dir.path().join("two.sock"), "x").expect("write");
    let server = format!(
        "{GOOD}[[server]]\nname = \"one\"\nkind = \"per_connection\"\ncommand = \"/bin/sh\"\n\
         [[server]]\nname = \"two\"\nkind = \"per_connection\"\ncommand = \"/bin/sh\"\n"
    );
    let result = Hub::start(&Config::parse(&text(dir.path(), &server)).expect("config"));
    assert!(result.is_err());
    assert!(!dir.path().join("stratum-hub-9720.sock").exists());
    assert!(!dir.path().join("one.sock").exists());
    assert!(!dir.path().join(".hub-staging").exists());
}

#[test]
fn the_shipped_example_parses() {
    let path = format!(
        "{}/../../deploy/examples/hub.example.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    let example = std::fs::read_to_string(&path).expect("the example file");
    // Its env file lives on the operator's host, not here.
    let kept: Vec<&str> = example
        .lines()
        .filter(|line| !line.starts_with("env_file"))
        .collect();
    let without_env_file = kept.join(
        "
",
    );
    let config = Config::parse(&without_env_file).unwrap_or_else(|e| panic!("{e}"));
    let names: Vec<&str> = config.servers().iter().map(Server::name).collect();
    assert_eq!(names, ["web-researcher"]);
    assert_eq!(config.socket_paths().len(), 1);
    let owner = include_str!("../../../deploy/examples/owner-memory.hub.inc.toml");
    let config = Config::parse(&format!("{without_env_file}\n{owner}")).expect("owner hub");
    assert!(config
        .socket_paths()
        .contains(&config.socket_dir().join("shared-memory.sock")));
    assert_eq!(config.socket_paths().len(), 2);
}

/// The shipped unit is root without `CAP_DAC_OVERRIDE`, which cannot connect
/// to a socket given to another user. The lock, not a connect, tells a live
/// hub from a dead one: a socket that cannot be connected to is not stale
/// while the lock is held. (Skipped as root, which connects regardless.)
#[tokio::test]
async fn a_socket_that_cannot_be_connected_to_is_not_taken_while_the_lock_is_held() {
    if rustix::process::getuid().is_root() {
        eprintln!("skipped: root connects to a mode 000 socket");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("stratum-hub-9720.sock");
    let hub = Hub::start(&Config::parse(&text(dir.path(), GOOD)).expect("config")).expect("start");
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    assert!(std::os::unix::net::UnixStream::connect(&socket).is_err());
    let inode = std::os::unix::fs::MetadataExt::ino(&std::fs::symlink_metadata(&socket).unwrap());
    let second = Hub::start(&Config::parse(&text(dir.path(), GOOD)).expect("config"));
    assert!(
        matches!(second, Err(StartError::AlreadyServing(_))),
        "{second:?}"
    );
    let after = std::fs::symlink_metadata(&socket).expect("not unlinked");
    assert_eq!(std::os::unix::fs::MetadataExt::ino(&after), inode);
    hub.shutdown().await;
}

/// A lock file open to group or others is refused, so an account that can
/// traverse the directory cannot hold it shared and block every restart.
#[tokio::test]
async fn a_lock_file_open_to_others_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let lock = dir.path().join(".hub.lock");
    std::fs::write(&lock, b"").expect("lock file");
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    let refused = Hub::start(&Config::parse(&text(dir.path(), GOOD)).expect("config"));
    assert!(matches!(refused, Err(StartError::Io { .. })), "{refused:?}");
    assert!(!dir.path().join("stratum-hub-9720.sock").exists());
}
