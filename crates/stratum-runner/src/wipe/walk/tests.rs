//! The wipe walk and the two subcommands, on temporary directories.
//!
//! Every walk, change of mode and deletion here happens inside a directory
//! the test made; [`Slot`] restores permissions when it is dropped, so a
//! failed test leaves a directory that can be removed. The one test that
//! looks outside is read-only: it examines `/proc` and never walks `/`.

use std::io::Write as _;
use std::ops::ControlFlow;
use std::os::fd::AsFd as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use rustix::fs::{AtFlags, Mode, OFlags};

use super::super::{
    check_main, reasons, run_wipe, wipe_main, Report, ReportError, SlotArgs, WipeReport,
    EXIT_NO_REPORT, EXIT_STOPPED, STOP_AFTER_ENV,
};
use super::{
    meta_at, render, seam, wipe, Blocked, Meta, MountCheck, Place, Stage, Walk, WalkEnd, Walked,
    BATCH, PATH_SHOWN_MAX,
};

/// A slot in a temporary directory, with a report file and a directory
/// outside the slot for link targets.
#[derive(Debug)]
struct Slot {
    /// The slot's root.
    path: PathBuf,
    report: PathBuf,
    outside: PathBuf,
    // Last, so permissions are restored before it is removed.
    dir: tempfile::TempDir,
}

impl Slot {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("slot");
        let outside = dir.path().join("outside");
        std::fs::create_dir(&path).expect("slot");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).expect("mode");
        std::fs::create_dir(&outside).expect("outside");
        let report = dir.path().join("report.json");
        std::fs::write(&report, b"").expect("the report file the runner makes");
        Self {
            path,
            report,
            outside,
            dir,
        }
    }

    fn args(&self) -> SlotArgs {
        SlotArgs {
            workspace_dir: self.path.clone(),
            report: self.report.clone(),
        }
    }

    /// The names in the slot's root, sorted.
    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.path)
            .expect("list the slot")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    fn read_report(&self) -> Result<Report, ReportError> {
        Report::parse(&std::fs::read(&self.report).expect("read the report file"))
    }

    fn mode(&self, relative: &str) -> u32 {
        std::fs::symlink_metadata(self.path.join(relative))
            .expect("metadata")
            .mode()
            & 0o7777
    }
}

/// Gives the owner back every directory below `path`, so it can be listed
/// and removed.
fn restore(path: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
        restore(&entry.path());
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        restore(self.dir.path());
    }
}

fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

fn id_of(path: &Path) -> (u64, u64) {
    let meta = std::fs::symlink_metadata(path).expect("metadata");
    (meta.dev(), meta.ino())
}

/// The whole walk, never stopped.
fn run(slot: &Slot) -> Walked {
    wipe(&slot.path, &mut |_| ControlFlow::Continue(()))
}

fn blocked_at(path: &str, reason: &'static str) -> WalkEnd {
    WalkEnd::Blocked(Blocked {
        path: path.to_owned(),
        reason,
    })
}

/// An exit code as text: `ExitCode` compares no other way.
fn code(code: ExitCode) -> String {
    format!("{code:?}")
}

fn is_root() -> bool {
    rustix::process::getuid().is_root()
}

/// Says why a test proves nothing as root, and returns `true` then.
fn skipped_as_root(what: &str) -> bool {
    if is_root() {
        let _ = writeln!(
            std::io::stderr(),
            "skipped: {what} cannot be shown as root, which no permission stops"
        );
    }
    is_root()
}

/// Plants files, nested directories and links in `slot`; the number of
/// entries planted.
fn plant(slot: &Slot) -> u64 {
    let root = &slot.path;
    std::fs::write(slot.outside.join("target"), b"outside").expect("target");
    std::fs::create_dir_all(root.join("a/b/c")).expect("a/b/c");
    std::fs::create_dir(root.join("empty")).expect("empty");
    std::fs::write(root.join("top"), b"1").expect("top");
    std::fs::write(root.join("a/one"), b"1").expect("a/one");
    std::fs::write(root.join("a/b/two"), b"2").expect("a/b/two");
    std::fs::write(root.join("a/b/c/three"), b"3").expect("a/b/c/three");
    std::os::unix::fs::symlink(slot.outside.join("target"), root.join("a/link")).expect("link");
    // a, a/b, a/b/c, empty; top, a/one, a/b/two, a/b/c/three; a/link.
    9
}

#[test]
fn e3b_29_a_symbolic_link_is_removed_and_its_target_kept() {
    let slot = Slot::new();
    let file = slot.outside.join("file");
    let dir = slot.outside.join("dir");
    std::fs::write(&file, b"kept").expect("outside file");
    std::fs::create_dir(&dir).expect("outside dir");
    std::fs::write(dir.join("inside"), b"kept too").expect("outside dir's file");
    std::os::unix::fs::symlink(&file, slot.path.join("to-file")).expect("link to a file");
    std::os::unix::fs::symlink(&dir, slot.path.join("to-dir")).expect("link to a directory");
    std::os::unix::fs::symlink("/nowhere/at/all", slot.path.join("dangling")).expect("dangling");
    std::fs::create_dir(slot.path.join("sub")).expect("sub");
    std::os::unix::fs::symlink(&dir, slot.path.join("sub/nested")).expect("nested link");
    std::os::unix::fs::symlink("..", slot.path.join("sub/up")).expect("link upwards");
    let _socket =
        std::os::unix::net::UnixListener::bind(slot.path.join("socket")).expect("a socket");

    assert_eq!(
        code(wipe_main(&slot.args())),
        code(ExitCode::SUCCESS),
        "a report was written"
    );
    assert_eq!(
        slot.read_report(),
        // Three links, the socket, two links in sub/, and sub/.
        Ok(Report::Wipe(WipeReport::emptied(7))),
        "emptied, every link counted as one entry"
    );
    assert!(slot.names().is_empty(), "the slot is empty");
    assert_eq!(
        std::fs::read(&file).expect("still there"),
        b"kept",
        "a linked file is untouched"
    );
    assert_eq!(
        std::fs::read(dir.join("inside")).expect("still there"),
        b"kept too",
        "a linked directory's content is untouched"
    );
    assert_eq!(slot.mode(""), 0o700, "the root is left the owner's alone");
}

#[test]
fn e3b_29_a_directory_made_unreadable_by_its_owner_is_repaired_and_removed() {
    if skipped_as_root("permission repair") {
        return;
    }
    let slot = Slot::new();
    let root = &slot.path;
    std::fs::create_dir_all(root.join("locked/sub")).expect("locked/sub");
    std::fs::write(root.join("locked/file"), b"1").expect("locked/file");
    std::fs::write(root.join("locked/sub/deep"), b"2").expect("locked/sub/deep");
    std::fs::create_dir(root.join("search-only")).expect("search-only");
    std::fs::write(root.join("search-only/file"), b"3").expect("search-only/file");
    std::fs::create_dir_all(root.join("outer/inner")).expect("outer/inner");
    std::fs::write(root.join("outer/inner/file"), b"4").expect("outer/inner/file");
    std::fs::write(root.join("secret"), b"5").expect("secret");
    chmod(&root.join("locked/sub"), 0o000);
    chmod(&root.join("locked"), 0o000);
    chmod(&root.join("search-only"), 0o100);
    chmod(&root.join("outer/inner"), 0o000);
    chmod(&root.join("outer"), 0o300);
    chmod(&root.join("secret"), 0o000);
    // The root itself, read and search only.
    chmod(root, 0o500);

    let walked = run(&slot);
    assert_eq!(walked.end, WalkEnd::Emptied, "emptied");
    // locked, locked/sub, locked/file, locked/sub/deep, search-only and its
    // file, outer, outer/inner and its file, secret.
    assert_eq!(walked.removed, 10, "every entry removed");
    assert!(slot.names().is_empty(), "the slot is empty");
    assert_eq!(slot.mode(""), 0o700, "the root is left the owner's alone");
}

#[test]
fn e3b_29_without_proc_self_fd_an_unreadable_directory_is_not_repaired_by_name() {
    if skipped_as_root("permission repair") {
        return;
    }
    let slot = Slot::new();
    std::fs::create_dir(slot.path.join("locked")).expect("locked");
    std::fs::write(slot.path.join("locked/file"), b"1").expect("locked/file");
    chmod(&slot.path.join("locked"), 0o000);
    seam::hide_proc_fd();

    assert_eq!(
        code(wipe_main(&slot.args())),
        code(ExitCode::SUCCESS),
        "a report was written"
    );
    match slot.read_report() {
        Ok(Report::Wipe(report)) => {
            assert_eq!(report.blocked.len(), 1, "one entry named");
            assert_eq!(report.blocked[0].path, "locked", "the directory");
            assert_eq!(
                report.blocked[0].reason,
                reasons::REPAIR_UNAVAILABLE,
                "no repair by name"
            );
        }
        other => panic!("expected a wipe report, got {other:?}"),
    }
    assert_eq!(slot.mode("locked"), 0o000, "its mode was not changed");
    chmod(&slot.path.join("locked"), 0o700);
    assert!(
        slot.path.join("locked/file").is_file(),
        "nothing inside was removed"
    );
}

#[test]
fn e3b_29_an_unreadable_root_is_repaired_only_through_its_descriptor() {
    if skipped_as_root("permission repair") {
        return;
    }
    let slot = Slot::new();
    std::fs::write(slot.path.join("file"), b"1").expect("file");
    chmod(&slot.path, 0o000);
    seam::hide_proc_fd();
    let walked = run(&slot);
    assert_eq!(
        walked.end,
        blocked_at(".", reasons::REPAIR_UNAVAILABLE),
        "the root is not repaired by name"
    );
    assert_eq!(slot.mode(""), 0o000, "the root's mode was not changed");
    chmod(&slot.path, 0o700);
    assert!(slot.path.join("file").is_file(), "nothing was removed");
}

/// The nested mount is simulated: the seam gives one planted directory a
/// mount ID of its own, which is how `statx` shows a mount point. A real
/// mount is `e3b_29_a_real_nested_mount_is_not_crossed`.
#[test]
fn e3b_29_a_nested_mount_is_not_crossed_and_is_named() {
    let slot = Slot::new();
    let mounted = slot.path.join("a/b/mounted");
    std::fs::create_dir_all(mounted.join("below")).expect("a/b/mounted/below");
    std::fs::write(mounted.join("keep"), b"kept").expect("keep");
    std::fs::write(mounted.join("below/keep"), b"kept").expect("below/keep");
    seam::own_mount(id_of(&mounted));

    assert_eq!(
        code(wipe_main(&slot.args())),
        code(ExitCode::SUCCESS),
        "a report was written"
    );
    match slot.read_report() {
        Ok(Report::Wipe(report)) => {
            assert_eq!(
                report.entries_removed, 0,
                "nothing else was there to remove"
            );
            assert_eq!(report.blocked.len(), 1, "one entry named");
            assert_eq!(report.blocked[0].path, "a/b/mounted", "the mount point");
            assert_eq!(report.blocked[0].reason, reasons::MOUNT_POINT, "why");
        }
        other => panic!("expected a wipe report, got {other:?}"),
    }
    assert_eq!(
        std::fs::read(mounted.join("keep")).expect("still there"),
        b"kept",
        "nothing in the mount was touched"
    );
    assert!(
        mounted.join("below/keep").is_file(),
        "nor anything beneath it"
    );
    assert!(slot.path.join("a/b").is_dir(), "its ancestors stay");
}

#[test]
fn e3b_29_a_mount_seen_only_once_the_directory_is_open_is_not_crossed() {
    for fallback in [false, true] {
        // The seams are per thread: each case gets its own.
        std::thread::spawn(move || {
            let slot = Slot::new();
            let mounted = slot.path.join("a/mounted");
            std::fs::create_dir_all(&mounted).expect("a/mounted");
            std::fs::write(mounted.join("keep"), b"kept").expect("keep");
            // By name it looks like any directory of the slot; the opened
            // descriptor shows another mount, as a bind mount of the same
            // filesystem would.
            seam::own_mount_when_opened(id_of(&mounted));
            if fallback {
                seam::hide_openat2();
            }
            let walked = run(&slot);
            assert_eq!(
                walked.end,
                blocked_at("a/mounted", reasons::MOUNT_POINT),
                "refused once opened (openat2 hidden: {fallback})"
            );
            assert!(mounted.join("keep").is_file(), "nothing in it was touched");
        })
        .join()
        .expect("the case passes");
    }
}

fn can_unshare() -> bool {
    Command::new("unshare")
        .args(["-rm", "true"])
        .output()
        .is_ok_and(|out| out.status.success())
}

/// E3b.29 on a real mount: the walk runs in a private user and mount
/// namespace with a tmpfs mounted inside the slot. Ignored by default
/// because many hosts and containers forbid unprivileged namespaces (the
/// build container does); run it with `--ignored` where they are allowed,
/// and it fails rather than passing where they are not.
#[test]
#[ignore = "needs `unshare -rm` (an unprivileged user and mount namespace), which the build container refuses with `unshare: unshare failed: Operation not permitted`; run on a host that allows it with --ignored. The refusal itself is covered on any host by e3b_29_a_nested_mount_is_not_crossed_and_is_named, e3b_29_a_mount_seen_only_once_the_directory_is_open_is_not_crossed and e3b_29_proc_is_refused_as_a_mount_point"]
fn e3b_29_a_real_nested_mount_is_not_crossed() {
    const CHILD: &str = "STRATUM_E3B29_MOUNT_CHILD";
    if let Some(slot) = std::env::var_os(CHILD) {
        // Inside the namespace: wipe the slot the parent planted.
        let walked = wipe(Path::new(&slot), &mut |_| ControlFlow::Continue(()));
        assert_eq!(
            walked.end,
            blocked_at("a/mounted", reasons::MOUNT_POINT),
            "stopped at the mount"
        );
        return;
    }
    assert!(
        can_unshare(),
        "this host does not allow `unshare -rm`, so no mount can be made in a test"
    );
    let slot = Slot::new();
    let mounted = slot.path.join("a/mounted");
    std::fs::create_dir_all(&mounted).expect("a/mounted");
    let script = format!(
        "mount -t tmpfs tmpfs '{m}' && echo kept > '{m}/keep' && '{exe}' --exact \
         wipe::walk::tests::e3b_29_a_real_nested_mount_is_not_crossed --ignored --test-threads=1; \
         status=$?; test -f '{m}/keep' && echo MOUNT-UNTOUCHED; exit $status",
        m = mounted.display(),
        exe = std::env::current_exe().expect("test binary").display(),
    );
    let output = Command::new("unshare")
        .args(["-rm", "sh", "-c", &script])
        .env(CHILD, &slot.path)
        .output()
        .expect("unshare");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the walk in the namespace stopped at the mount: {stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("MOUNT-UNTOUCHED"),
        "the mounted file survived: {stdout}"
    );
    // Outside the namespace the mount is gone: a second run finishes.
    assert_eq!(
        run(&slot).end,
        WalkEnd::Emptied,
        "emptied without the mount"
    );
}

/// `/proc` is always its own mount, and nothing in it could be removed
/// even if the check failed, so it is a safe real mount to examine. `/` is
/// never walked.
#[test]
fn e3b_29_proc_is_refused_as_a_mount_point() {
    let root = rustix::fs::open(
        "/",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .expect("open /");
    let root_meta = meta_at(root.as_fd(), c"").expect("stat /");
    let proc_meta = meta_at(root.as_fd(), c"proc").expect("stat /proc");
    assert_eq!(
        root_meta.mount_check(&proc_meta),
        MountCheck::Other,
        "/proc is another mount"
    );
    let walk = Walk {
        root: root_meta,
        uid: rustix::process::getuid().as_raw(),
    };
    let refused = walk.examine(root.as_fd(), c"proc", Place::Root, &|| "proc".to_owned());
    match refused {
        Err(super::Stop::Blocked(entry)) => {
            assert_eq!(entry.path, "proc", "the mount point is named");
            assert_eq!(entry.reason, reasons::MOUNT_POINT, "why");
        }
        other => panic!("expected a refusal at the mount, got {other:?}"),
    }
    // The open itself, had the examination been passed: `openat2` refuses
    // the mount, and where it is not available the descriptor's own mount
    // ID shows it. Both with the fallback forced and without.
    for fallback in [false, true] {
        if fallback {
            seam::hide_openat2();
        }
        match super::open_beneath(root.as_fd(), c"proc") {
            Err(rustix::io::Errno::XDEV) => assert!(!fallback, "openat2 refused the mount"),
            Ok(opened) => {
                let opened = meta_at(opened.as_fd(), c"").expect("stat the opened /proc");
                assert_eq!(
                    root_meta.mount_check(&opened),
                    MountCheck::Other,
                    "the opened descriptor shows another mount (fallback: {fallback})"
                );
            }
            Err(err) => panic!("opening /proc: {err}"),
        }
    }
}

#[test]
fn e3b_29_an_unknown_mount_id_is_not_the_same_mount() {
    let known = Meta {
        kind: rustix::fs::FileType::Directory,
        mount: Some(7),
        dev: 1,
        ino: 2,
        uid: 1000,
        mode: 0o700,
    };
    let unknown = Meta {
        mount: None,
        ino: 3,
        ..known
    };
    let elsewhere = Meta {
        mount: Some(8),
        ino: 4,
        ..known
    };
    let other_device = Meta { dev: 9, ..known };
    assert_eq!(known.mount_check(&known), MountCheck::Same, "same mount ID");
    assert_eq!(
        known.mount_check(&unknown),
        MountCheck::Unknown,
        "one unknown"
    );
    assert_eq!(
        unknown.mount_check(&unknown),
        MountCheck::Unknown,
        "both unknown"
    );
    assert_eq!(
        known.mount_check(&elsewhere),
        MountCheck::Other,
        "a bind mount of the same filesystem"
    );
    assert_eq!(
        known.mount_check(&other_device),
        MountCheck::Other,
        "another device"
    );
}

#[test]
fn e3b_29_without_mount_ids_nothing_is_deleted() {
    let slot = Slot::new();
    plant(&slot);
    let before = slot.names();
    seam::hide_mount_ids();

    assert_eq!(
        code(wipe_main(&slot.args())),
        code(ExitCode::SUCCESS),
        "a report was written"
    );
    match slot.read_report() {
        Ok(Report::Wipe(report)) => {
            assert_eq!(report.entries_removed, 0, "nothing removed");
            assert_eq!(report.blocked.len(), 1, "one entry named");
            assert_eq!(report.blocked[0].path, ".", "the slot's root");
            assert_eq!(
                report.blocked[0].reason,
                reasons::MOUNT_ID_UNAVAILABLE,
                "why"
            );
        }
        other => panic!("expected a wipe report, got {other:?}"),
    }
    assert_eq!(slot.names(), before, "the root's entries are all there");
    assert!(
        slot.path.join("a/b/c/three").is_file(),
        "nested data is kept"
    );
    assert!(slot.path.join("a/link").is_symlink(), "the link is kept");
}

#[test]
fn e3b_29_another_owners_lost_and_found_is_kept_and_not_counted() {
    let slot = Slot::new();
    let lost = slot.path.join("lost+found");
    std::fs::create_dir(&lost).expect("lost+found");
    std::fs::write(lost.join("#12"), b"recovered").expect("a recovered file");
    std::fs::write(slot.path.join("data"), b"1").expect("data");
    std::fs::create_dir(slot.path.join("sub")).expect("sub");
    // The same name deeper down is an ordinary directory.
    std::fs::create_dir(slot.path.join("sub/lost+found")).expect("sub/lost+found");
    std::fs::write(slot.path.join("sub/lost+found/file"), b"2").expect("its file");
    seam::foreign_owner(id_of(&lost));

    let walked = run(&slot);
    assert_eq!(walked.end, WalkEnd::Emptied, "emptied");
    // data, sub, sub/lost+found and its file.
    assert_eq!(walked.removed, 4, "lost+found is not counted");
    assert_eq!(slot.names(), ["lost+found"], "only lost+found is left");
    assert!(lost.join("#12").is_file(), "and nothing in it was touched");

    // The check agrees that the slot is empty.
    assert_eq!(
        code(check_main(&slot.args())),
        code(ExitCode::SUCCESS),
        "a check report"
    );
    match slot.read_report() {
        Ok(Report::Check(report)) => assert_eq!(report.entries, Some(0), "counted as empty"),
        other => panic!("expected a check report, got {other:?}"),
    }

    // A lost+found of the slot's own user is an entry like any other.
    std::thread::spawn(|| {
        let slot = Slot::new();
        std::fs::create_dir(slot.path.join("lost+found")).expect("lost+found");
        std::fs::write(slot.path.join("lost+found/file"), b"1").expect("its file");
        std::fs::write(slot.report.clone(), b"").expect("report file");
        assert_eq!(
            code(check_main(&slot.args())),
            code(ExitCode::SUCCESS),
            "a check report"
        );
        match slot.read_report() {
            Ok(Report::Check(report)) => assert_eq!(report.entries, Some(1), "counted"),
            other => panic!("expected a check report, got {other:?}"),
        }
        let walked = run(&slot);
        assert_eq!(walked.end, WalkEnd::Emptied, "emptied");
        assert_eq!(walked.removed, 2, "the directory and its file");
        assert!(slot.names().is_empty(), "an owned lost+found is removed");
    })
    .join()
    .expect("the owned case passes");
}

#[test]
fn e3b_29_a_directory_of_another_owner_blocks_the_wipe_unless_it_is_empty() {
    let slot = Slot::new();
    let theirs = slot.path.join("sub/theirs");
    std::fs::create_dir_all(&theirs).expect("sub/theirs");
    seam::foreign_owner(id_of(&theirs));
    // Empty: removing it needs nothing of its owner.
    let walked = run(&slot);
    assert_eq!(walked.end, WalkEnd::Emptied, "an empty one is removed");
    assert_eq!(walked.removed, 2, "sub/theirs and sub");

    std::fs::create_dir_all(&theirs).expect("sub/theirs again");
    std::fs::write(theirs.join("file"), b"1").expect("its file");
    seam::foreign_owner(id_of(&theirs));
    let walked = run(&slot);
    assert_eq!(
        walked.end,
        blocked_at("sub/theirs", reasons::NOT_OWNED),
        "one holding entries is named"
    );
    assert!(theirs.join("file").is_file(), "nothing in it was touched");
}

#[test]
fn e3b_29_the_wipe_can_be_run_again_after_a_stop_at_each_stage() {
    let total = plant(&Slot::new());
    let mut stages = vec![Stage::Opened, Stage::Emptied];
    stages.extend((1..=total).map(Stage::Removed));
    for stop in stages {
        let slot = Slot::new();
        plant(&slot);
        let first = wipe(&slot.path, &mut |stage| {
            if stage == stop {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        assert_eq!(first.end, WalkEnd::Stopped, "stopped at {stop:?}");
        let expected = match stop {
            Stage::Opened => 0,
            Stage::Removed(removed) => removed,
            Stage::Emptied => total,
        };
        assert_eq!(first.removed, expected, "removed before {stop:?}");
        let second = run(&slot);
        assert_eq!(second.end, WalkEnd::Emptied, "the rerun after {stop:?}");
        assert_eq!(
            first.removed + second.removed,
            total,
            "the two runs removed every entry between them ({stop:?})"
        );
        assert!(slot.names().is_empty(), "empty after {stop:?}");
        assert!(
            slot.outside.join("target").is_file(),
            "the link's target survives ({stop:?})"
        );
    }
}

#[test]
fn e3b_29_a_stopped_wipe_writes_no_report_and_the_rerun_reports_emptied() {
    let total = plant(&Slot::new());
    for stop_after in 0..=total + 1 {
        let slot = Slot::new();
        plant(&slot);
        let first = run_wipe(&slot.args(), Some(stop_after));
        if stop_after > total {
            // Never reached: the wipe finishes.
            assert_eq!(code(first), code(ExitCode::SUCCESS), "finished");
            assert_eq!(
                slot.read_report(),
                Ok(Report::Wipe(WipeReport::emptied(total))),
                "emptied"
            );
            continue;
        }
        assert_eq!(
            code(first),
            code(ExitCode::from(EXIT_STOPPED)),
            "stopped after {stop_after} as a killed container exits"
        );
        assert_eq!(
            slot.read_report(),
            Err(ReportError::Empty),
            "no report after a stop at {stop_after}"
        );
        assert_eq!(
            code(run_wipe(&slot.args(), None)),
            code(ExitCode::SUCCESS),
            "the rerun"
        );
        assert_eq!(
            slot.read_report(),
            Ok(Report::Wipe(WipeReport::emptied(total - stop_after))),
            "the rerun reports what it removed itself (stop at {stop_after})"
        );
        assert!(slot.names().is_empty(), "empty (stop at {stop_after})");
    }
}

/// The variable is read from the environment only in a build with the
/// `fake` feature. The environment cannot be changed inside this process,
/// so the test runs itself again as a child with the variable set.
#[test]
fn e3b_29_the_stop_variable_is_honoured_only_in_a_fake_build() {
    const CHILD: &str = "STRATUM_E3B29_STOP_CHILD";
    if let Some(dir) = std::env::var_os(CHILD) {
        let dir = PathBuf::from(dir);
        let args = SlotArgs {
            workspace_dir: dir.join("slot"),
            report: dir.join("report.json"),
        };
        let expected = if cfg!(feature = "fake") {
            ExitCode::from(EXIT_STOPPED)
        } else {
            ExitCode::SUCCESS
        };
        assert_eq!(code(wipe_main(&args)), code(expected), "the child's exit");
        return;
    }
    let slot = Slot::new();
    let total = plant(&slot);
    let output = Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "wipe::walk::tests::e3b_29_the_stop_variable_is_honoured_only_in_a_fake_build",
            "--test-threads=1",
        ])
        .env(CHILD, slot.dir.path())
        .env(STOP_AFTER_ENV, "2")
        .output()
        .expect("run the child");
    assert!(
        output.status.success(),
        "the child failed: {:?}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if cfg!(feature = "fake") {
        assert_eq!(slot.read_report(), Err(ReportError::Empty), "no report");
        assert!(!slot.names().is_empty(), "stopped part way");
        assert_eq!(
            code(wipe_main(&slot.args())),
            code(ExitCode::SUCCESS),
            "the rerun, without the variable"
        );
        assert_eq!(
            slot.read_report(),
            Ok(Report::Wipe(WipeReport::emptied(total - 2))),
            "the rerun removed the rest"
        );
    } else {
        assert_eq!(
            slot.read_report(),
            Ok(Report::Wipe(WipeReport::emptied(total))),
            "the shipped build ignores the variable"
        );
    }
    assert!(slot.names().is_empty(), "empty in the end");
}

/// Removes the chain of the depth test by descriptor, holding one
/// directory open: the standard library's recursive removal opens one per
/// level.
#[derive(Debug)]
struct Chain(PathBuf);

impl Drop for Chain {
    fn drop(&mut self) {
        let open = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let Ok(mut current) = rustix::fs::open(&self.0, open, Mode::empty()) else {
            return;
        };
        let mut depth: u32 = 0;
        while let Ok(next) = rustix::fs::openat(&current, c"d", open, Mode::empty()) {
            current = next;
            depth += 1;
        }
        loop {
            let _ = rustix::fs::unlinkat(&current, c"f", AtFlags::empty());
            if depth == 0 {
                return;
            }
            let Ok(up) = rustix::fs::openat(&current, c"..", open, Mode::empty()) else {
                return;
            };
            current = up;
            depth -= 1;
            let _ = rustix::fs::unlinkat(&current, c"d", AtFlags::REMOVEDIR);
        }
    }
}

/// The walk runs in a child process (this test, run again) whose
/// descriptor limit is lowered to a few above what it already holds, so
/// the limit does not reach other tests, and counts its open descriptors
/// after every removal.
#[test]
fn e3b_29_a_deep_tree_is_removed_with_a_fixed_number_of_descriptors() {
    const CHILD: &str = "STRATUM_E3B29_DEPTH_CHILD";
    const DEPTH: u64 = 10_000;
    if std::env::var_os(CHILD).is_none() {
        let output = Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "wipe::walk::tests::e3b_29_a_deep_tree_is_removed_with_a_fixed_number_of_descriptors",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .output()
            .expect("run the child");
        assert!(
            output.status.success(),
            "the child failed: {:?}\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let slot = Slot::new();
    let _chain = Chain(slot.path.clone());
    {
        // The path of the deepest directory is longer than any path the
        // kernel takes, so the chain is made by descriptor too.
        let open = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = OFlags::WRONLY | OFlags::CREATE | OFlags::CLOEXEC;
        let mut current = rustix::fs::open(&slot.path, open, Mode::empty()).expect("open the slot");
        for level in 0..DEPTH {
            if level % 2_500 == 0 {
                rustix::fs::openat(&current, c"f", file, Mode::from_raw_mode(0o600))
                    .expect("a file on the way down");
            }
            rustix::fs::mkdirat(&current, c"d", Mode::from_raw_mode(0o700)).expect("mkdir");
            current = rustix::fs::openat(&current, c"d", open, Mode::empty()).expect("descend");
        }
        rustix::fs::openat(&current, c"f", file, Mode::from_raw_mode(0o600))
            .expect("the deepest file");
    }
    let open_now = || {
        std::fs::read_dir("/proc/self/fd")
            .expect("list the open descriptors")
            .count()
    };
    let before = open_now();
    let limit = u64::try_from(before).expect("a small number") + 8;
    rustix::process::setrlimit(
        rustix::process::Resource::Nofile,
        rustix::process::Rlimit {
            current: Some(limit),
            maximum: rustix::process::getrlimit(rustix::process::Resource::Nofile).maximum,
        },
    )
    .expect("lower the descriptor limit");
    let mut peak = 0;
    let walked = wipe(&slot.path, &mut |_| {
        peak = peak.max(open_now());
        ControlFlow::Continue(())
    });
    assert_eq!(walked.end, WalkEnd::Emptied, "emptied to the bottom");
    // The directories, four files on the way down and the deepest one.
    assert_eq!(walked.removed, DEPTH + 5, "every level removed");
    assert!(slot.names().is_empty(), "all gone");
    assert!(
        peak <= before + 2,
        "at most the root and the directory being emptied are held between removals: \
         {peak} open at the most, {before} before the walk"
    );
}

#[test]
fn e3b_29_a_directory_larger_than_a_batch_is_removed_in_batches() {
    let slot = Slot::new();
    let big = slot.path.join("big");
    std::fs::create_dir(&big).expect("big");
    let files = BATCH * 2 + 17;
    for n in 0..files {
        std::fs::write(big.join(format!("file-{n}")), b"").expect("a file");
    }
    // More directories holding something than a batch, so the walk comes
    // back to a listing many times.
    for n in 0..BATCH + 3 {
        let dir = slot.path.join(format!("dir-{n}"));
        std::fs::create_dir(&dir).expect("a directory");
        std::fs::write(dir.join("inside"), b"").expect("its file");
    }
    let walked = run(&slot);
    assert_eq!(walked.end, WalkEnd::Emptied, "emptied");
    let expected = u64::try_from(files + 1 + 2 * (BATCH + 3)).expect("a small number");
    assert_eq!(walked.removed, expected, "every entry removed once");
    assert!(slot.names().is_empty(), "all gone");
}

#[test]
fn e3b_29_a_failed_sync_is_reported_and_the_slot_is_not_called_emptied() {
    let slot = Slot::new();
    plant(&slot);
    seam::fail_sync();
    assert_eq!(
        code(wipe_main(&slot.args())),
        code(ExitCode::SUCCESS),
        "a report was written"
    );
    match slot.read_report() {
        Ok(Report::Wipe(report)) => {
            assert_eq!(report.blocked.len(), 1, "one entry named");
            assert_eq!(report.blocked[0].path, ".", "the slot itself");
            assert_eq!(report.blocked[0].reason, reasons::SYNC_FAILED, "why");
        }
        other => panic!("expected a blocked wipe report, got {other:?}"),
    }
}

#[test]
fn e3b_29_a_path_is_shown_with_escapes_and_cut_at_1024_bytes() {
    assert_eq!(render(b"a/b c/\xc3\xa9"), "a/b c/é", "valid UTF-8 as it is");
    assert_eq!(
        render(b"a/\xff\xfeb"),
        "a/\\xff\\xfeb",
        "other bytes escaped"
    );
    let long = render(&[b'x'; 5000]);
    assert_eq!(long.len(), PATH_SHOWN_MAX, "cut at the limit");
    // An escape or a character is never split by the cut.
    let escapes = render(&[0xff; 5000]);
    assert_eq!(
        escapes.len(),
        PATH_SHOWN_MAX,
        "whole escapes fill the limit"
    );
    assert!(escapes.ends_with("\\xff"), "ends on a whole escape");
    let mut wide = vec![b'x'];
    wide.extend("é".repeat(2000).as_bytes());
    let wide = render(&wide);
    assert_eq!(
        wide.len(),
        PATH_SHOWN_MAX - 1,
        "stops before half a character"
    );

    // Through the walk: a name that is not UTF-8, and a path far longer
    // than the limit, in a report that still parses.
    let slot = Slot::new();
    {
        use std::os::unix::ffi::OsStrExt as _;
        let odd = slot.path.join(std::ffi::OsStr::from_bytes(b"odd-\xff"));
        std::fs::create_dir(&odd).expect("a name that is not UTF-8");
        let mut deep = odd;
        for _ in 0..8 {
            deep.push("n".repeat(200));
        }
        std::fs::create_dir_all(&deep).expect("a long path");
        std::fs::write(deep.join("file"), b"1").expect("its file");
        seam::own_mount(id_of(&deep));
    }
    assert_eq!(
        code(wipe_main(&slot.args())),
        code(ExitCode::SUCCESS),
        "a report was written"
    );
    match slot.read_report() {
        Ok(Report::Wipe(report)) => {
            let path = &report.blocked[0].path;
            assert!(path.starts_with("odd-\\xff/nnn"), "escaped: {path}");
            assert!(path.len() <= PATH_SHOWN_MAX, "cut: {} bytes", path.len());
            assert!(path.len() > PATH_SHOWN_MAX - 8, "and not cut short");
        }
        other => panic!("expected a blocked wipe report, got {other:?}"),
    }
}

#[test]
fn e3b_29_check_reports_emptiness_and_the_filesystem() {
    let slot = Slot::new();
    let uid = rustix::process::getuid().as_raw();
    let checked = |slot: &Slot| {
        std::fs::write(&slot.report, b"").expect("a fresh report file");
        assert_eq!(
            code(check_main(&slot.args())),
            code(ExitCode::SUCCESS),
            "a report was written"
        );
        match slot.read_report() {
            Ok(Report::Check(report)) => report,
            other => panic!("expected a check report, got {other:?}"),
        }
    };

    let empty = checked(&slot);
    assert_eq!(empty.entries, Some(0), "an empty slot");
    assert_eq!(empty.root_uid, uid, "the root's owner");
    assert_eq!(empty.root_mode, 0o700, "the root's mode");
    let statfs = rustix::fs::statfs(&slot.path).expect("statfs");
    let unit = u64::try_from(statfs.f_frsize).expect("a fragment size");
    assert_eq!(
        empty.f_type,
        u64::try_from(statfs.f_type).expect("a filesystem type"),
        "the filesystem's type"
    );
    assert_eq!(empty.total_bytes, statfs.f_blocks * unit, "the size");
    assert!(empty.total_bytes > 0, "a real size");
    assert!(
        empty.avail_bytes <= empty.total_bytes,
        "available within the size"
    );
    let fsid = empty.fsid.expect("the filesystem's identity");
    assert_eq!(fsid.len(), 16, "16 hex digits: {fsid}");
    assert!(
        fsid.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "lower-case hex: {fsid}"
    );
    assert_eq!(
        Some(fsid),
        super::super::filesystem_id(std::fs::File::open(&slot.outside).expect("open")),
        "the same identity read from another directory of that filesystem"
    );

    // Entries are counted, and nothing is modified.
    plant(&slot);
    chmod(&slot.path.join("empty"), 0o000);
    let before = slot.names();
    let planted = checked(&slot);
    assert_eq!(planted.entries, Some(3), "a, empty and top");
    assert_eq!(slot.names(), before, "nothing was removed");
    assert_eq!(slot.mode("empty"), 0o000, "no permission was repaired");
    assert!(
        slot.path.join("a/b/c/three").is_file(),
        "nested data is there"
    );

    // A root that is not a directory gives no report.
    let stray = slot.dir.path().join("stray");
    std::fs::write(&stray, b"").expect("a file");
    std::fs::write(&slot.report, b"").expect("a fresh report file");
    let not_a_slot = SlotArgs {
        workspace_dir: stray,
        report: slot.report.clone(),
    };
    assert_eq!(
        code(check_main(&not_a_slot)),
        code(ExitCode::from(EXIT_NO_REPORT)),
        "no report for a file"
    );
    assert_eq!(
        slot.read_report(),
        Err(ReportError::Empty),
        "nothing written"
    );

    // A root its owner made unreadable is reported as not known to be
    // empty, and is not repaired.
    if !skipped_as_root("an unreadable root") {
        chmod(&slot.path, 0o000);
        let unreadable = checked(&slot);
        assert_eq!(unreadable.entries, None, "not listed");
        assert_eq!(unreadable.root_mode, 0o000, "its mode as found");
        assert_eq!(unreadable.root_uid, uid, "its owner");
        assert_eq!(slot.mode(""), 0o000, "the root was not repaired");
        chmod(&slot.path, 0o700);
    }
}

#[test]
fn e3b_29_without_a_report_file_the_subcommands_touch_nothing() {
    let slot = Slot::new();
    plant(&slot);
    let before = slot.names();
    let no_report = code(ExitCode::from(EXIT_NO_REPORT));

    // The file is never created here: the runner makes it and mounts it.
    std::fs::remove_file(&slot.report).expect("remove the report file");
    assert_eq!(code(wipe_main(&slot.args())), no_report, "wipe: no report");
    assert_eq!(
        code(check_main(&slot.args())),
        no_report,
        "check: no report"
    );
    assert!(!slot.report.exists(), "the report file was not created");

    // A symbolic link at its name is refused, and its target not written.
    let elsewhere = slot.outside.join("elsewhere.json");
    std::fs::write(&elsewhere, b"untouched").expect("a file elsewhere");
    std::os::unix::fs::symlink(&elsewhere, &slot.report).expect("a link at the report's name");
    assert_eq!(code(wipe_main(&slot.args())), no_report, "wipe: a link");
    assert_eq!(code(check_main(&slot.args())), no_report, "check: a link");
    assert_eq!(
        std::fs::read(&elsewhere).expect("still there"),
        b"untouched",
        "the link's target was not written"
    );

    assert_eq!(slot.names(), before, "nothing in the slot was touched");
    assert!(
        slot.path.join("a/b/c/three").is_file(),
        "nested data is there"
    );
}

#[test]
fn e3b_29_a_slot_that_is_not_this_users_directory_is_refused_whole() {
    // Not a directory.
    let slot = Slot::new();
    let stray = slot.dir.path().join("stray");
    std::fs::write(&stray, b"kept").expect("a file");
    let walked = wipe(&stray, &mut |_| ControlFlow::Continue(()));
    assert_eq!(walked.end, blocked_at(".", reasons::CHANGED), "a file");
    assert_eq!(std::fs::read(&stray).expect("there"), b"kept", "untouched");

    // A symbolic link to a directory is not followed.
    let link = slot.dir.path().join("link");
    plant(&slot);
    std::os::unix::fs::symlink(&slot.path, &link).expect("a link to the slot");
    let walked = wipe(&link, &mut |_| ControlFlow::Continue(()));
    assert_eq!(walked.end, blocked_at(".", reasons::CHANGED), "a link");
    assert!(slot.path.join("top").is_file(), "nothing behind it removed");

    // Another user's root.
    seam::foreign_owner(id_of(&slot.path));
    let walked = run(&slot);
    assert_eq!(walked.end, blocked_at(".", reasons::NOT_OWNED), "not ours");
    assert_eq!(walked.removed, 0, "nothing removed");
    assert!(slot.path.join("top").is_file(), "nothing removed");

    // Missing altogether.
    let walked = wipe(&slot.dir.path().join("absent"), &mut |_| {
        ControlFlow::Continue(())
    });
    assert_eq!(walked.end, blocked_at(".", reasons::IO_ERROR), "absent");
}
