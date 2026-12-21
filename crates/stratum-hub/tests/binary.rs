//! The real `stratum-hub` binary: what it writes to its own log, and the
//! environment it builds from `STATE_DIRECTORY`.

mod common;

use std::io::Read as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use common::{call, eventually, fixture, rpc, text};
use rustix::process::{kill_process, Pid, Signal};

struct Daemon {
    child: Child,
    dir: tempfile::TempDir,
}

fn config(dir: &Path, extra: &str) -> String {
    format!(
        "socket_dir = {:?}\n[[server]]\nname = \"fake\"\nkind = \"resident\"\n\
         command = \"/bin/sh\"\nargs = [\"{}\"]\n{extra}\n",
        dir.display().to_string(),
        fixture("fake_mcp.sh")
    )
}

async fn launch(extra: &str, state_directory: Option<&Path>) -> Daemon {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket_dir = dir.path().join("sockets");
    let file = dir.path().join("hub.toml");
    std::fs::write(&file, config(&socket_dir, extra)).expect("config");
    let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-hub"));
    command
        .arg("--config")
        .arg(&file)
        .stderr(Stdio::piped())
        .stdout(Stdio::null());
    if let Some(state) = state_directory {
        command.args(["--expect-servers", "resident:fake"]);
        command.env("STATE_DIRECTORY", state);
    }
    let child = command.spawn().expect("the binary starts");
    let socket = socket_dir.join("stratum-hub-9720.sock");
    assert!(
        eventually(Duration::from_secs(10), || socket.exists()).await,
        "the hub binds its socket"
    );
    Daemon { child, dir }
}

impl Daemon {
    fn socket(&self) -> std::path::PathBuf {
        self.dir.path().join("sockets/stratum-hub-9720.sock")
    }

    /// Stops it with SIGTERM and returns everything it wrote to stderr.
    fn stop(mut self) -> String {
        let pid = Pid::from_raw(i32::try_from(self.child.id()).expect("pid")).expect("pid");
        kill_process(pid, Signal::TERM).expect("SIGTERM");
        let mut log = String::new();
        self.child
            .stderr
            .take()
            .expect("piped")
            .read_to_string(&mut log)
            .expect("read the log");
        self.child.wait().expect("exit");
        log
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn child_stderr_is_counted_not_copied_into_the_hub_log() {
    let daemon = launch("", None).await;
    let answer = rpc(&daemon.socket(), "fake", &call(1, "noise")).await;
    assert_eq!(text(&answer), "noisy");
    let log = daemon.stop();
    assert!(
        !log.contains("STDERR-SENTINEL"),
        "content reached the log: {log}"
    );
    assert!(
        log.contains("lines=1"),
        "a line count is logged instead: {log}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn stderr_journal_opts_in_to_the_content() {
    let daemon = launch("stderr = \"journal\"", None).await;
    let answer = rpc(&daemon.socket(), "fake", &call(1, "noise")).await;
    assert_eq!(text(&answer), "noisy");
    let log = daemon.stop();
    assert!(log.contains("STDERR-SENTINEL-7f3a"), "{log}");
}

#[tokio::test(flavor = "multi_thread")]
async fn home_defaults_to_a_private_directory_under_the_state_directory() {
    use std::os::unix::fs::PermissionsExt as _;
    let state = tempfile::tempdir().expect("state");
    // systemd lists every StateDirectory= entry; the first is the socket
    // directory the workspace can see and must not be chosen.
    let listed = format!(
        "{}:{}",
        state.path().join("stratum-sidecars").display(),
        state.path().join("stratum-hub").display()
    );
    std::fs::create_dir_all(state.path().join("stratum-hub")).expect("mkdir");
    let daemon = launch("", Some(Path::new(&listed))).await;
    let answer = rpc(&daemon.socket(), "fake", &call(1, "home")).await;
    let home = state.path().join("stratum-hub/fake");
    assert_eq!(text(&answer), home.display().to_string());
    let mode = std::fs::metadata(&home)
        .expect("created")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);
    drop(daemon.stop());
}

#[tokio::test(flavor = "multi_thread")]
async fn home_is_the_root_without_a_state_directory_or_working_dir() {
    let daemon = launch("", None).await;
    let answer = rpc(&daemon.socket(), "fake", &call(1, "home")).await;
    assert_eq!(text(&answer), "/");
    drop(daemon.stop());
}

#[test]
fn reviewed_routes_are_checked_before_binding_in_both_modes() {
    let dir = tempfile::tempdir().unwrap();
    let sockets = dir.path().join("sockets");
    let file = dir.path().join("hub.toml");
    let mut settings = config(&sockets, "");
    settings.push_str("\n[[server]]\nname='second'\nkind='per_connection'\ncommand='/bin/true'\nargs=['PRIVATE-ARG']\n");
    std::fs::write(&file, settings).unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_stratum-hub"))
            .arg("--config")
            .arg(&file)
            .args(args)
            .output()
            .unwrap()
    };
    let list = invoke(&["--list-servers"]);
    assert!(list.status.success(), "{:?}", list.stderr);
    assert_eq!(list.stdout, b"per_connection:second,resident:fake\n");
    assert_eq!(list.stderr, b"");
    let check = invoke(&[
        "--check",
        "--expect-servers",
        "resident:fake,per_connection:second",
    ]);
    assert!(check.status.success());
    let paths = String::from_utf8(check.stdout).unwrap();
    assert!(paths.contains("stratum-hub-9720.sock") && paths.contains("second.sock"));
    for bad in [
        "none",
        "resident:fake",
        "resident:fake,resident:second",
        "resident:fake,per_connection:second,resident:fake",
        "per_connection:second,resident:fake,resident:extra",
    ] {
        let result = invoke(&["--check", "--expect-servers", bad]);
        assert!(!result.status.success() && result.stdout.is_empty());
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(error.contains("approved set") && !error.contains("PRIVATE-ARG"));
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_stratum-hub"))
        .arg("--config")
        .arg(&file)
        .args(["--expect-servers", "resident:fake"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("hub unexpectedly started");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let failed = child.wait_with_output().unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8(failed.stderr)
        .unwrap()
        .contains("approved set"));
    assert!(!sockets.exists());
    std::fs::write(
        &file,
        format!("socket_dir = {:?}\n", sockets.display().to_string()),
    )
    .unwrap();
    let empty = invoke(&["--list-servers", "--expect-servers", "none"]);
    assert!(empty.status.success(), "{:?}", empty.stderr);
    assert_eq!(empty.stdout, b"none\n");
}

/// D22: `--check --max-tenants N` refuses a node-shared server holding a
/// credential file when N is above 1, and names a missing scope.
#[test]
fn check_applies_d22_with_max_tenants() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    let env_file = dir.path().join("consultant.env");
    std::fs::write(&env_file, "API_KEY=never-printed\n").unwrap();
    std::fs::set_permissions(&env_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let file = dir.path().join("hub.toml");
    let write = |scope: &str| {
        std::fs::write(
            &file,
            format!(
                "socket_dir = {:?}\n[[server]]\nname = \"consultant\"\nkind = \"resident\"\n\
                 command = \"/bin/true\"\n{scope}env_file = {:?}\n",
                dir.path().join("sockets").display().to_string(),
                env_file.display().to_string()
            ),
        )
        .unwrap();
    };
    let check = |max_tenants: &str| {
        Command::new(env!("CARGO_BIN_EXE_stratum-hub"))
            .arg("--config")
            .arg(&file)
            .args(["--check", "--max-tenants", max_tenants])
            .output()
            .unwrap()
    };

    write("");
    let one = check("1");
    assert!(one.status.success(), "{:?}", one.stderr);
    let warning = String::from_utf8(one.stderr).unwrap();
    assert!(
        warning.contains("consultant") && warning.contains("declares no scope"),
        "{warning}"
    );
    let two = check("2");
    assert!(!two.status.success() && two.stdout.is_empty());
    let error = String::from_utf8(two.stderr).unwrap();
    assert!(
        error.contains("D22")
            && error.contains("membership.max_tenants")
            && error.contains("consultant"),
        "{error}"
    );
    assert!(!error.contains("never-printed"), "{error}");

    write("scope = \"member\"\n");
    let member = check("2");
    assert!(member.status.success(), "{:?}", member.stderr);
    assert!(member.stderr.is_empty(), "declared: no warning");

    let zero = check("0");
    assert!(!zero.status.success(), "max_tenants is at least 1");
}

/// D22: `--check --max-tenants N` refuses a node-shared server given a
/// credential-shaped argument, and warns (without refusing) about plain ones.
#[test]
fn check_refuses_credential_arguments_and_warns_about_plain_ones() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hub.toml");
    let write = |scope: &str, args: &str| {
        std::fs::write(
            &file,
            format!(
                "socket_dir = {:?}\n[[server]]\nname = \"files\"\nkind = \"resident\"\n\
                 command = \"/bin/true\"\n{scope}args = {args}\n",
                dir.path().join("sockets").display().to_string(),
            ),
        )
        .unwrap();
    };
    let check = |max_tenants: &str| {
        Command::new(env!("CARGO_BIN_EXE_stratum-hub"))
            .arg("--config")
            .arg(&file)
            .args(["--check", "--max-tenants", max_tenants])
            .output()
            .unwrap()
    };

    write("scope = \"node\"\n", "[\"--api-key=sk-never-printed\"]");
    assert!(check("1").status.success(), "one tenant is unchanged");
    let refused = check("2");
    assert!(!refused.status.success() && refused.stdout.is_empty());
    let error = String::from_utf8(refused.stderr).unwrap();
    assert!(
        error.contains("D22") && error.contains("files") && error.contains("args"),
        "{error}"
    );
    assert!(!error.contains("never-printed"), "{error}");

    write("scope = \"node\"\n", "[\"-y\", \"/data-never-printed\"]");
    let one = check("1");
    assert!(
        one.status.success() && one.stderr.is_empty(),
        "{:?}",
        one.stderr
    );
    let two = check("2");
    assert!(two.status.success(), "{:?}", two.stderr);
    let warning = String::from_utf8(two.stderr).unwrap();
    assert!(
        warning.contains("warning:")
            && warning.contains("files")
            && warning.contains("every member"),
        "{warning}"
    );
    assert!(!warning.contains("never-printed"), "{warning}");

    write("scope = \"member\"\n", "[\"-y\"]");
    let member = check("2");
    assert!(member.status.success() && member.stderr.is_empty());
}
