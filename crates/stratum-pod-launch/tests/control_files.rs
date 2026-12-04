//! File checks on the two control files (E2.17): type, symlink and mode
//! refusals, the empty-file grace and waiting for absent files.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{symlink, OpenOptionsExt as _, PermissionsExt as _};
use std::path::Path;
use std::time::{Duration, Instant};

use stratum_pod_launch::{
    wait_for_control_files, ControlStatus, ControlWatcher, FileRefusal, LaunchError,
    ADMIN_KEY_FILE, CANONICAL_ORIGIN_FILE, EMPTY_FILE_GRACE,
};

const KEY: &str = "f00dfacef00dfacef00dfacef00dfacef00dfacef00dfacef00dfacef00dface";
const ORIGIN: &str = "https://stratum.visionclaw.pro\n";

fn write(dir: &Path, name: &str, contents: &str, mode: u32) {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(dir.join(name))
        .expect("create control file");
    file.write_all(contents.as_bytes())
        .expect("write control file");
    // The umask may have cleared bits the test asked for.
    fs::set_permissions(dir.join(name), fs::Permissions::from_mode(mode)).expect("chmod");
}

fn both(dir: &Path) {
    write(dir, CANONICAL_ORIGIN_FILE, ORIGIN, 0o644);
    write(dir, ADMIN_KEY_FILE, &format!("{KEY}\n"), 0o600);
}

fn poll(dir: &Path) -> Result<ControlStatus, LaunchError> {
    ControlWatcher::new(dir).poll(Instant::now())
}

fn refusal(result: Result<ControlStatus, LaunchError>) -> (&'static str, FileRefusal) {
    match result {
        Err(LaunchError::Refused { file, reason }) => (file, reason),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn ready_when_both_valid() {
    let dir = tempfile::tempdir().expect("tempdir");
    both(dir.path());
    match poll(dir.path()).expect("poll") {
        ControlStatus::Ready(files) => {
            assert_eq!(files.origin().as_str(), ORIGIN.trim_end(), "origin");
            assert_eq!(files.admin_key().expose(), KEY, "key");
            let debug = format!("{files:?}");
            assert!(
                !debug.contains(KEY),
                "ControlFiles Debug leaked the key: {debug}"
            );
        }
        other => panic!("expected ready, got {other:?}"),
    }
}

#[test]
fn key_owner_read_only_is_accepted() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), CANONICAL_ORIGIN_FILE, ORIGIN, 0o444);
    write(dir.path(), ADMIN_KEY_FILE, KEY, 0o400);
    assert!(
        matches!(poll(dir.path()), Ok(ControlStatus::Ready(_))),
        "0400 key and 0444 origin must be accepted"
    );
}

#[test]
fn not_ready_lists_missing_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = |dir: &Path| match poll(dir).expect("poll") {
        ControlStatus::NotReady { missing } => missing,
        other => panic!("expected not ready, got {other:?}"),
    };
    assert_eq!(
        missing(dir.path()),
        [CANONICAL_ORIGIN_FILE, ADMIN_KEY_FILE],
        "none present"
    );
    write(dir.path(), ADMIN_KEY_FILE, KEY, 0o600);
    assert_eq!(missing(dir.path()), [CANONICAL_ORIGIN_FILE], "key present");

    let other = tempfile::tempdir().expect("tempdir");
    write(other.path(), CANONICAL_ORIGIN_FILE, ORIGIN, 0o644);
    assert_eq!(missing(other.path()), [ADMIN_KEY_FILE], "origin present");

    let absent_dir = dir.path().join("not-mounted-yet");
    assert_eq!(
        missing(&absent_dir),
        [CANONICAL_ORIGIN_FILE, ADMIN_KEY_FILE],
        "no directory"
    );
}

#[test]
fn key_open_to_group_or_other_is_refused() {
    for mode in [
        0o640, 0o604, 0o644, 0o660, 0o606, 0o610, 0o601, 0o620, 0o602,
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        write(dir.path(), CANONICAL_ORIGIN_FILE, ORIGIN, 0o644);
        write(dir.path(), ADMIN_KEY_FILE, KEY, mode);
        let (file, reason) = refusal(poll(dir.path()));
        assert_eq!(file, ADMIN_KEY_FILE, "mode {mode:o}");
        assert_eq!(
            reason,
            FileRefusal::GroupOrOtherAccess { mode },
            "mode {mode:o}"
        );
    }
}

#[test]
fn key_refused_even_when_origin_absent() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), ADMIN_KEY_FILE, &KEY.to_uppercase(), 0o600);
    let (file, reason) = refusal(poll(dir.path()));
    assert_eq!(file, ADMIN_KEY_FILE, "file");
    assert!(
        matches!(reason, FileRefusal::AdminKey(_)),
        "reason {reason:?}"
    );
}

#[test]
fn invalid_origin_is_refused_not_waited_for() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(
        dir.path(),
        CANONICAL_ORIGIN_FILE,
        "https://pod.example/\n",
        0o644,
    );
    let (file, reason) = refusal(poll(dir.path()));
    assert_eq!(file, CANONICAL_ORIGIN_FILE, "file");
    assert!(
        matches!(reason, FileRefusal::Origin(_)),
        "reason {reason:?}"
    );
}

#[test]
fn symlinks_are_refused() {
    for name in [ADMIN_KEY_FILE, CANONICAL_ORIGIN_FILE] {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = tempfile::tempdir().expect("tempdir");
        both(real.path());
        for other in [ADMIN_KEY_FILE, CANONICAL_ORIGIN_FILE] {
            if other == name {
                symlink(real.path().join(other), dir.path().join(other)).expect("symlink");
            } else {
                fs::copy(real.path().join(other), dir.path().join(other)).expect("copy");
            }
        }
        let (file, reason) = refusal(poll(dir.path()));
        assert_eq!(file, name, "symlinked {name}");
        assert_eq!(reason, FileRefusal::Symlink, "symlinked {name}");
    }
}

#[test]
fn dangling_symlink_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), CANONICAL_ORIGIN_FILE, ORIGIN, 0o644);
    symlink("/nonexistent/admin-key", dir.path().join(ADMIN_KEY_FILE)).expect("symlink");
    let (file, reason) = refusal(poll(dir.path()));
    assert_eq!(
        (file, reason),
        (ADMIN_KEY_FILE, FileRefusal::Symlink),
        "dangling link"
    );
}

#[test]
fn directories_and_fifos_are_refused() {
    for name in [ADMIN_KEY_FILE, CANONICAL_ORIGIN_FILE] {
        let dir = tempfile::tempdir().expect("tempdir");
        both(dir.path());
        fs::remove_file(dir.path().join(name)).expect("remove");
        fs::create_dir(dir.path().join(name)).expect("mkdir");
        let (file, reason) = refusal(poll(dir.path()));
        assert_eq!(
            (file, reason),
            (name, FileRefusal::NotRegularFile),
            "directory {name}"
        );

        let dir = tempfile::tempdir().expect("tempdir");
        both(dir.path());
        fs::remove_file(dir.path().join(name)).expect("remove");
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            dir.path().join(name),
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        )
        .expect("mkfifo");
        // Opening a FIFO without a writer would block; the launcher must not.
        let (file, reason) = refusal(poll(dir.path()));
        assert_eq!(
            (file, reason),
            (name, FileRefusal::NotRegularFile),
            "fifo {name}"
        );
    }
}

#[test]
fn oversized_file_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), CANONICAL_ORIGIN_FILE, &"a".repeat(5000), 0o644);
    write(dir.path(), ADMIN_KEY_FILE, KEY, 0o600);
    let (file, reason) = refusal(poll(dir.path()));
    assert_eq!(file, CANONICAL_ORIGIN_FILE, "file");
    assert!(
        matches!(reason, FileRefusal::TooLarge { .. }),
        "reason {reason:?}"
    );
}

#[test]
fn empty_file_is_retried_then_refused() {
    for name in [ADMIN_KEY_FILE, CANONICAL_ORIGIN_FILE] {
        let dir = tempfile::tempdir().expect("tempdir");
        both(dir.path());
        fs::write(dir.path().join(name), "").expect("truncate");
        let mut watcher = ControlWatcher::new(dir.path());
        let start = Instant::now();
        for offset in [0, 1, 4] {
            match watcher.poll(start + Duration::from_secs(offset)) {
                Ok(ControlStatus::NotReady { missing }) => {
                    assert_eq!(missing, [name], "{name} empty at +{offset} s");
                }
                other => panic!("{name} empty at +{offset} s: expected not ready, got {other:?}"),
            }
        }
        let (file, reason) = refusal(watcher.poll(start + EMPTY_FILE_GRACE));
        assert_eq!(file, name, "{name} after the grace");
        assert!(
            matches!(reason, FileRefusal::StayedEmpty { .. }),
            "reason {reason:?}"
        );
    }
}

#[test]
fn empty_file_filled_within_grace_is_accepted() {
    let dir = tempfile::tempdir().expect("tempdir");
    both(dir.path());
    fs::write(dir.path().join(ADMIN_KEY_FILE), "").expect("truncate");
    let mut watcher = ControlWatcher::new(dir.path());
    let start = Instant::now();
    assert!(
        matches!(watcher.poll(start), Ok(ControlStatus::NotReady { .. })),
        "empty key is not ready"
    );
    fs::write(dir.path().join(ADMIN_KEY_FILE), KEY).expect("fill");
    assert!(
        matches!(
            watcher.poll(start + Duration::from_secs(3)),
            Ok(ControlStatus::Ready(_))
        ),
        "a key written within the grace is accepted"
    );
}

#[test]
fn refusal_messages_never_contain_contents() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), CANONICAL_ORIGIN_FILE, ORIGIN, 0o644);
    write(dir.path(), ADMIN_KEY_FILE, KEY, 0o644);
    let err = poll(dir.path()).expect_err("0644 key");
    let text = format!("{err} {err:?}");
    assert!(!text.contains(&KEY[..16]), "refusal leaked the key: {text}");
    assert!(text.contains("admin-key"), "refusal names the file: {text}");
    assert!(text.contains("0644"), "refusal names the mode: {text}");
}

#[test]
fn wait_gives_up_after_limit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut announced = Vec::new();
    let start = Instant::now();
    let err = wait_for_control_files(dir.path(), Some(Duration::from_millis(1500)), |missing| {
        announced.push(missing.to_vec());
    })
    .expect_err("nothing appears");
    let elapsed = start.elapsed();
    assert!(
        matches!(err, LaunchError::TimedOut { ref missing, .. } if missing.len() == 2),
        "error {err:?}"
    );
    assert!(
        elapsed >= Duration::from_millis(1500),
        "gave up early: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "gave up late: {elapsed:?}"
    );
    assert_eq!(
        announced,
        [vec![CANONICAL_ORIGIN_FILE, ADMIN_KEY_FILE]],
        "announced once"
    );
}

#[test]
fn wait_returns_at_once_without_announcing_when_ready() {
    let dir = tempfile::tempdir().expect("tempdir");
    both(dir.path());
    let mut calls = 0;
    let files = wait_for_control_files(dir.path(), None, |_| calls += 1).expect("ready");
    assert_eq!(files.admin_key().expose(), KEY, "key");
    assert_eq!(calls, 0, "no waiting line when nothing is missing");
}
