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

use rustix::fs::{AtFlags, IFlags, Mode, OFlags, XattrFlags};

use super::super::{
    check_main, reasons, run_wipe, wipe_main, DirectoryCheck, DirectoryWipe, Filesystem, MemberDir,
    MemberDirArgs, Report, ReportError, SlotArgs, WipeOutcome, WipeReport, EXIT_NO_REPORT,
    EXIT_STOPPED, STOP_AFTER_ENV,
};
use super::{
    meta_at, printable, render, seam, wipe, Blocked, Level, Meta, MountCheck, Place, Stage, Walk,
    WalkEnd, Walked, HOISTED_PREFIX, MAX_DEPTH, PATH_SHOWN_MAX,
};

/// More entries than one buffer of a directory stream holds, so a
/// directory of a few of these is read in several goes.
const BATCH: usize = 1024;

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
            member: MemberDirArgs::default(),
        }
    }

    /// A member directory beside the slot, mode 0700 as the operator makes
    /// it, holding nothing.
    fn member_dir(&self, name: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::create_dir(&path).expect("a member directory");
        chmod(&path, 0o700);
        path
    }

    /// This slot's arguments with the three member directories at `auth`,
    /// `cache` and `skills` beside it, of which `named` are acted on.
    fn args_with(&self, named: &[MemberDir]) -> SlotArgs {
        SlotArgs {
            workspace_dir: self.path.clone(),
            report: self.report.clone(),
            member: MemberDirArgs {
                member_dirs: named.to_vec(),
                auth_dir: self.dir.path().join("auth"),
                cache_dir: self.dir.path().join("cache"),
                member_skills_dir: self.dir.path().join("skills"),
            },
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

    /// The report of a wipe that emptied this slot of `removed` entries:
    /// it names the filesystem the slot is on.
    fn emptied(&self, removed: u64) -> Report {
        let root = std::fs::File::open(&self.path).expect("open the slot");
        Report::Wipe(
            WipeReport::emptied(removed).on(Filesystem::of(&root).expect("the slot's filesystem")),
        )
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
        Ok(slot.emptied(7)),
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
        max_depth: MAX_DEPTH,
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
            Stage::Hoisted(_) => unreachable!("nothing here is deep enough to be moved"),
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
            assert_eq!(slot.read_report(), Ok(slot.emptied(total)), "emptied");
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
            Ok(slot.emptied(total - stop_after)),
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
            member: MemberDirArgs::default(),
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
            Ok(slot.emptied(total - 2)),
            "the rerun removed the rest"
        );
    } else {
        assert_eq!(
            slot.read_report(),
            Ok(slot.emptied(total)),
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
        member: MemberDirArgs::default(),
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

/// Whether the directory at `path` takes a user extended attribute. Says
/// why the test proves nothing where it does not.
fn takes_user_xattrs(path: &Path) -> bool {
    let probe = rustix::fs::setxattr(path, "user.stratum-probe", b"1", XattrFlags::empty())
        .and_then(|()| rustix::fs::removexattr(path, "user.stratum-probe"));
    if let Err(err) = probe {
        let _ = writeln!(
            std::io::stderr(),
            "skipped: this filesystem takes no user extended attributes ({err})"
        );
    }
    probe.is_ok()
}

/// The names of the extended attributes of `path`.
fn xattr_names(path: &Path) -> Vec<String> {
    let mut buffer = vec![0_u8; 65_536];
    let len = rustix::fs::listxattr(path, &mut buffer[..]).expect("list the attributes");
    buffer[..len]
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect()
}

/// A default ACL in the kernel's form: version 2, then the owner, the
/// owning group and others, each with no named ID.
fn default_acl() -> Vec<u8> {
    let mut acl = 2_u32.to_le_bytes().to_vec();
    for (tag, perm) in [(0x01_u16, 7_u16), (0x04, 5), (0x20, 5)] {
        acl.extend(tag.to_le_bytes());
        acl.extend(perm.to_le_bytes());
        acl.extend(u32::MAX.to_le_bytes());
    }
    acl
}

/// L1: what the previous owner hung on the slot's root itself does not
/// outlive a wipe that says `emptied`.
#[test]
fn e3b_29_l1_an_emptied_slots_root_carries_no_attributes_acl_or_odd_mode() {
    let slot = Slot::new();
    if !takes_user_xattrs(&slot.path) {
        return;
    }
    plant(&slot);
    rustix::fs::setxattr(
        &slot.path,
        "user.secret",
        b"left behind",
        XattrFlags::empty(),
    )
    .expect("a user attribute on the root");
    rustix::fs::setxattr(&slot.path, "user.second", &[7_u8; 512], XattrFlags::empty())
        .expect("a second one");
    let acl = rustix::fs::setxattr(
        &slot.path,
        "system.posix_acl_default",
        &default_acl(),
        XattrFlags::empty(),
    )
    .is_ok();
    // Set-group-ID and sticky, and open to everyone.
    chmod(&slot.path, 0o3777);

    assert_eq!(
        code(wipe_main(&slot.args())),
        code(ExitCode::SUCCESS),
        "a report was written"
    );
    match slot.read_report() {
        Ok(Report::Wipe(report)) => {
            assert_eq!(report.outcome, WipeOutcome::Emptied, "emptied: {report:?}");
        }
        other => panic!("expected a wipe report, got {other:?}"),
    }
    assert_eq!(
        xattr_names(&slot.path),
        Vec::<String>::new(),
        "no attribute is left on the root (a default ACL was set: {acl})"
    );
    assert_eq!(slot.mode(""), 0o700, "the mode of a fresh slot, exactly");
}

/// I1: a name is a tenant's text. Nothing in it reaches a terminal or a
/// page as a control.
#[test]
fn e3b_29_i1_control_characters_in_a_name_are_escaped() {
    assert_eq!(render(b"a\x1b[31mb"), "a\\x1b[31mb", "ESC");
    assert_eq!(
        render(b"a\nb\tc\rd\0e\x7f"),
        "a\\x0ab\\x09c\\x0dd\\x00e\\x7f",
        "C0 and DEL"
    );
    assert_eq!(
        render("a\u{85}b\u{9b}".as_bytes()),
        "a\\xc2\\x85b\\xc2\\x9b",
        "C1"
    );
    assert_eq!(
        render("x\u{202e}gpj.exe\u{2066}".as_bytes()),
        "x\\xe2\\x80\\xaegpj.exe\\xe2\\x81\\xa6",
        "bidirectional overrides and isolates"
    );
    assert_eq!(
        render("a\u{200b}b\u{2028}c\u{feff}".as_bytes()),
        "a\\xe2\\x80\\x8bb\\xe2\\x80\\xa8c\\xef\\xbb\\xbf",
        "invisible and line-breaking characters"
    );
    // A backslash is escaped too, so an escape in a shown path is always
    // one the walk wrote.
    assert_eq!(render(b"a\\x1bb"), "a\\x5cx1bb", "a backslash in a name");
    assert_eq!(
        render("né/日本 ok".as_bytes()),
        "né/日本 ok",
        "text is kept"
    );
    for raw in [&b"\x1b\x1b\x1b"[..], "\u{202e}".repeat(600).as_bytes()] {
        let shown = render(raw);
        assert!(shown.len() <= PATH_SHOWN_MAX, "cut: {}", shown.len());
        assert_eq!(shown.len() % 4, 0, "never cut inside an escape: {shown}");
    }

    // Through the walk, into the report.
    let slot = Slot::new();
    {
        use std::os::unix::ffi::OsStrExt as _;
        let odd = slot
            .path
            .join(std::ffi::OsStr::from_bytes(b"up\x1b[2J\n\xe2\x80\xaedown"));
        std::fs::create_dir(&odd).expect("a name with controls");
        std::fs::write(odd.join("file"), b"1").expect("its file");
        seam::own_mount(id_of(&odd));
    }
    assert_eq!(
        code(wipe_main(&slot.args())),
        code(ExitCode::SUCCESS),
        "a report was written"
    );
    match slot.read_report() {
        Ok(Report::Wipe(report)) => {
            let path = &report.blocked[0].path;
            assert_eq!(path, "up\\x1b[2J\\x0a\\xe2\\x80\\xaedown", "escaped");
            assert!(
                path.chars().all(|ch| ch == ' ' || ch.is_ascii_graphic()),
                "nothing but printable ASCII here: {path:?}"
            );
        }
        other => panic!("expected a blocked wipe report, got {other:?}"),
    }
}

#[test]
fn e3b_29_i1_what_the_runner_passes_on_is_printable_whatever_wrote_it() {
    // What the walk wrote is left exactly as it is.
    for raw in [
        &b"plain/path"[..],
        b"a\x1b[31mb\\c",
        b"odd-\xff/\xe2\x80\xae",
    ] {
        let shown = render(raw);
        assert_eq!(printable(&shown), shown, "unchanged: {shown}");
    }
    // Text that did not come from the walk is made printable.
    assert_eq!(printable("a\u{1b}[2J\nb"), "a\\x1b[2J\\x0ab", "controls");
    assert_eq!(
        printable("x\u{202e}y"),
        "x\\xe2\\x80\\xaey",
        "direction changes"
    );
    assert_eq!(printable("mount_point"), "mount_point", "a reason");
    let long = printable(&"\u{7}".repeat(5000));
    assert!(long.len() <= PATH_SHOWN_MAX, "cut: {}", long.len());
    assert_eq!(long.len() % 4, 0, "on a whole escape");
}

/// A chain of `depth` directories named `d` below `root`, made by
/// descriptor, with a file `f` in every `every`th and in the deepest.
/// Returns how many entries that is.
fn plant_chain(root: &Path, depth: u64, every: u64) -> u64 {
    let open = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = OFlags::WRONLY | OFlags::CREATE | OFlags::CLOEXEC;
    let mut current = rustix::fs::open(root, open, Mode::empty()).expect("open the slot");
    let mut entries = 0;
    for level in 0..depth {
        if level % every == 0 {
            rustix::fs::openat(&current, c"f", file, Mode::from_raw_mode(0o600))
                .expect("a file on the way down");
            entries += 1;
        }
        rustix::fs::mkdirat(&current, c"d", Mode::from_raw_mode(0o700)).expect("mkdir");
        current = rustix::fs::openat(&current, c"d", open, Mode::empty()).expect("descend");
        entries += 1;
    }
    rustix::fs::openat(&current, c"f", file, Mode::from_raw_mode(0o600)).expect("the deepest file");
    entries + 1
}

/// M1: the review's case, at the limit the wipe ships with. A chain ten
/// times as deep as the walk will go is emptied, and what the walk keeps
/// per level never grows past the limit: the count is of the bytes of
/// per-level state held, not of descriptors.
#[test]
fn e3b_29_m1_a_chain_deeper_than_the_limit_is_wiped_with_bounded_per_level_state() {
    let depth = u64::try_from(10 * MAX_DEPTH + 123).expect("a small number");
    let slot = Slot::new();
    let _chain = Chain(slot.path.clone());
    let planted = plant_chain(&slot.path, depth, 10_000);

    let mut moves = 0;
    let walked = wipe(&slot.path, &mut |stage| {
        if let Stage::Hoisted(count) = stage {
            moves = count;
        }
        ControlFlow::Continue(())
    });
    assert_eq!(walked.end, WalkEnd::Emptied, "emptied to the bottom");
    assert_eq!(walked.removed, planted, "every entry removed, once");
    assert!(slot.names().is_empty(), "nothing is left, moved or not");
    assert_eq!(moves, 10, "the chain was cut ten times, each at the limit");

    let level = size_of::<Level>();
    assert_eq!(level, 32, "what one level costs");
    assert_eq!(
        walked.level_bytes_peak,
        MAX_DEPTH * level,
        "the walk went as deep as the limit and held room for no level more"
    );
    assert!(
        walked.level_bytes_peak <= 128 * 1024,
        "128 KiB of the container's 256 MiB at the most: {} bytes",
        walked.level_bytes_peak
    );
    // Without the limit this chain would have cost one level each.
    assert!(
        usize::try_from(depth).expect("fits") * level > 10 * walked.level_bytes_peak,
        "the chain is ten times past what was held"
    );
}

/// A tree that is deep, and wide at the depth limit of 3: several
/// directories holding entries sit one level too deep, and names of the
/// walk's own form are already in the root. Returns the entries planted.
fn plant_past_the_limit(slot: &Slot) -> u64 {
    let root = &slot.path;
    std::fs::write(slot.outside.join("target"), b"outside").expect("target");
    std::fs::create_dir(slot.outside.join("dir")).expect("an outside directory");
    std::fs::write(slot.outside.join("dir/kept"), b"kept").expect("its file");
    // Depth 1 to 3, then four directories at depth 4, two of them deeper.
    std::fs::create_dir_all(root.join("a/b/c/d1/e/f/g")).expect("the long branch");
    std::fs::create_dir_all(root.join("a/b/c/d2/e")).expect("a second branch");
    std::fs::create_dir(root.join("a/b/c/d3")).expect("a third");
    std::fs::create_dir(root.join("a/b/c/empty")).expect("an empty one");
    for file in [
        "a/top",
        "a/b/c/here",
        "a/b/c/d1/one",
        "a/b/c/d1/e/f/g/deepest",
        "a/b/c/d2/e/two",
        "a/b/c/d3/three",
    ] {
        std::fs::write(root.join(file), b"1").expect("a file");
    }
    // Names of the form the walk gives a moved directory, left by the
    // previous owner: a file, a directory holding a file, and a link to a
    // directory outside the slot.
    std::fs::write(root.join(format!("{HOISTED_PREFIX}0")), b"theirs").expect("a file");
    std::fs::create_dir(root.join(format!("{HOISTED_PREFIX}1"))).expect("a directory");
    std::fs::write(root.join(format!("{HOISTED_PREFIX}1/inside")), b"theirs").expect("its file");
    std::os::unix::fs::symlink(
        slot.outside.join("dir"),
        root.join(format!("{HOISTED_PREFIX}2")),
    )
    .expect("a link");
    // a, b, c, d1, e, f, g, d2, e, d3, empty: 11 directories; 6 files;
    // the three planted names and the file inside one.
    11 + 6 + 4
}

/// M1: a directory one level too deep is moved to the root under a name
/// of the walk's own, never onto a name that exists and never through a
/// link, and a walk killed after any move or removal is finished by the
/// next one. With `renameat2`, and with the fallback for a kernel or
/// filesystem without it.
#[test]
fn e3b_29_m1_a_walk_killed_at_any_move_or_removal_is_finished_by_the_rerun() {
    for fallback in [false, true] {
        // The seams are per thread: each case gets its own.
        std::thread::spawn(move || {
            // The same tree with no limit in the way: what a wipe counts.
            let unlimited = {
                let slot = Slot::new();
                let planted = plant_past_the_limit(&slot);
                let walked = run(&slot);
                assert_eq!(walked.end, WalkEnd::Emptied, "emptied without a limit");
                assert_eq!(walked.removed, planted, "every entry counted once");
                planted
            };

            seam::limit_depth(3);
            if fallback {
                seam::hide_renameat2();
            }
            // Every point the limited walk passes.
            let mut stages = Vec::new();
            {
                let slot = Slot::new();
                plant_past_the_limit(&slot);
                let walked = wipe(&slot.path, &mut |stage| {
                    stages.push(stage);
                    ControlFlow::Continue(())
                });
                assert_eq!(walked.end, WalkEnd::Emptied, "emptied under the limit");
                assert_eq!(
                    walked.removed, unlimited,
                    "moving a directory changes no count (fallback: {fallback})"
                );
                assert!(slot.names().is_empty(), "no moved directory is left");
                assert!(
                    walked.level_bytes_peak <= 4 * size_of::<Level>(),
                    "room for the three levels of the limit, and the fourth a vector \
                     starts with: {} bytes",
                    walked.level_bytes_peak
                );
                let moves = stages
                    .iter()
                    .filter(|stage| matches!(stage, Stage::Hoisted(_)))
                    .count();
                // d1, d2 and d3 from depth 4; then g of the long branch,
                // which is at depth 4 once d1 is in the root.
                assert_eq!(moves, 4, "directories were moved");
                assert_eq!(
                    std::fs::read(slot.outside.join("dir/kept")).expect("still there"),
                    b"kept",
                    "a link with the walk's own form of name was removed, not followed"
                );
            }

            for stop in stages {
                let slot = Slot::new();
                plant_past_the_limit(&slot);
                let first = wipe(&slot.path, &mut |stage| {
                    if stage == stop {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                });
                assert_eq!(first.end, WalkEnd::Stopped, "stopped at {stop:?}");
                let second = run(&slot);
                assert_eq!(second.end, WalkEnd::Emptied, "the rerun after {stop:?}");
                assert_eq!(
                    first.removed + second.removed,
                    unlimited,
                    "the two runs removed every entry once between them ({stop:?})"
                );
                assert!(slot.names().is_empty(), "empty after {stop:?}");
                assert!(
                    slot.outside.join("target").is_file()
                        && slot.outside.join("dir/kept").is_file(),
                    "nothing outside the slot was touched ({stop:?})"
                );
            }
        })
        .join()
        .expect("the case passes");
    }
}

/// L4: a directory is read on from where the walk left it, not from its
/// beginning again. ext4 never gives back the blocks of removed entries,
/// so every reading from the beginning passes over all of them: a wide
/// root whose every directory holds something used to be read from its
/// beginning once per directory, which is the square of its width.
///
/// What is counted is readings begun at a directory's beginning. Entries
/// handed to the walk would not show the difference: a reading from the
/// beginning hands over only live entries, and the cost is in what the
/// kernel passes over to reach them.
#[test]
fn e3b_29_l4_a_directory_is_read_on_from_where_the_walk_left_it() {
    fn work(directories: u64, files: u64) -> (u64, seam::ListingWork) {
        std::thread::spawn(move || {
            let slot = Slot::new();
            for n in 0..directories {
                let dir = slot.path.join(format!("dir-{n:05}"));
                std::fs::create_dir(&dir).expect("a directory");
                std::fs::write(dir.join("inside"), b"").expect("its file");
            }
            for n in 0..files {
                std::fs::write(slot.path.join(format!("file-{n:05}")), b"").expect("a file");
            }
            let walked = run(&slot);
            assert_eq!(walked.end, WalkEnd::Emptied, "emptied");
            assert!(slot.names().is_empty(), "all gone");
            (walked.removed, seam::listing_work())
        })
        .join()
        .expect("the walk passes")
    }

    for (directories, files) in [(500, 500), (4_000, 4_000)] {
        let (removed, work) = work(directories, files);
        assert_eq!(removed, 2 * directories + files, "every entry, once");
        // A stream for the root, one into each directory, one back out.
        assert_eq!(work.streams, 1 + 2 * directories, "streams opened");
        // Each directory entered is read from its beginning twice: when
        // it is entered, and once more to prove it empty. The root is
        // too. Coming back to the root does not start it again.
        assert_eq!(
            work.from_start,
            2 * (directories + 1),
            "readings from a beginning: two for each directory, whatever the root's width \
             ({directories} directories; reading the root again for each would be {})",
            3 * directories + 2
        );
        // And no entry is handed to the walk more than a fixed number of
        // times (`.` and `..` are read with each pass).
        assert!(
            work.reads <= 8 * removed,
            "{} entries read to remove {removed}",
            work.reads
        );
    }

    // One wide directory of files only: read once, and once more to
    // prove it empty, however many buffers it fills.
    let (removed, work) = work(0, 5_000);
    assert_eq!(removed, 5_000, "every file");
    assert_eq!(work.streams, 1, "one stream");
    assert_eq!(work.from_start, 2, "begun twice, not once for each buffer");
}

/// L1: what `check-slot` says about the root's own inode, before and
/// after a wipe; and a real inode flag, where the filesystem has them.
#[test]
fn e3b_29_l1_check_reports_what_the_root_carries_and_a_wipe_removes_it() {
    let slot = Slot::new();
    if !takes_user_xattrs(&slot.path) {
        return;
    }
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
    let fresh = checked(&slot);
    assert_eq!(fresh.root_attributes, Some(0), "a fresh root has none");
    assert_eq!(fresh.root_flags, Some(0), "nor a flag");
    assert!(fresh.root_is_clean(), "a fresh slot is clean: {fresh:?}");

    rustix::fs::setxattr(&slot.path, "user.one", b"1", XattrFlags::empty()).expect("one");
    rustix::fs::setxattr(&slot.path, "user.two", b"2", XattrFlags::empty()).expect("two");
    let acl = rustix::fs::setxattr(
        &slot.path,
        "system.posix_acl_default",
        &default_acl(),
        XattrFlags::empty(),
    )
    .is_ok();
    // An inode flag its owner may set, where the filesystem has flags.
    let root = std::fs::File::open(&slot.path).expect("open the root");
    let flagged = rustix::fs::ioctl_getflags(&root)
        .and_then(|flags| rustix::fs::ioctl_setflags(&root, flags | IFlags::NOATIME))
        .is_ok();
    let carrying = checked(&slot);
    assert_eq!(
        carrying.root_attributes,
        Some(2 + u64::from(acl)),
        "the user attributes and the ACL are counted"
    );
    assert_eq!(
        carrying.root_flags,
        Some(if flagged { IFlags::NOATIME.bits() } else { 0 }),
        "the flag its owner set is reported"
    );
    assert_eq!(carrying.entries, Some(0), "though the slot holds no entry");
    assert!(!carrying.root_is_clean(), "not clean: {carrying:?}");
    assert_eq!(
        xattr_names(&slot.path).len(),
        2 + usize::from(acl),
        "the check removed nothing"
    );

    // A mode other than a fresh slot's is not clean either.
    let other_mode = Slot::new();
    chmod(&other_mode.path, 0o750);
    let report = checked(&other_mode);
    assert_eq!(report.root_mode, 0o750, "the mode as found");
    assert!(!report.root_is_clean(), "another mode: {report:?}");

    let walked = run(&slot);
    assert_eq!(walked.end, WalkEnd::Emptied, "emptied");
    assert_eq!(walked.removed, 0, "there was no entry to remove");
    let wiped = checked(&slot);
    assert!(wiped.root_is_clean(), "clean after the wipe: {wiped:?}");
    if flagged {
        let flags = rustix::fs::ioctl_getflags(&root).expect("read the flags");
        assert!(
            !flags.contains(IFlags::NOATIME),
            "the flag is gone: {flags:?}"
        );
    } else {
        let _ = writeln!(
            std::io::stderr(),
            "note: this filesystem has no inode flags; a real flag was not exercised"
        );
    }
}

/// L1: a root that keeps what its previous owner left on it is never
/// called emptied, even with every entry gone.
#[test]
fn e3b_29_l1_a_root_that_keeps_its_metadata_is_never_called_emptied() {
    // An attribute that will not go.
    std::thread::spawn(|| {
        let slot = Slot::new();
        if !takes_user_xattrs(&slot.path) {
            return;
        }
        let total = plant(&slot);
        rustix::fs::setxattr(&slot.path, "user.stays", b"1", XattrFlags::empty()).expect("set");
        seam::keep_root_metadata();
        assert_eq!(
            code(wipe_main(&slot.args())),
            code(ExitCode::SUCCESS),
            "a report was written"
        );
        match slot.read_report() {
            Ok(Report::Wipe(report)) => {
                assert_eq!(report.outcome, WipeOutcome::Blocked, "not emptied");
                assert_eq!(report.entries_removed, total, "every entry is gone");
                assert_eq!(report.blocked.len(), 1, "one entry named");
                assert_eq!(report.blocked[0].path, ".", "the root itself");
                assert_eq!(report.blocked[0].reason, reasons::ROOT_METADATA, "why");
                assert!(
                    report.fsid.is_some(),
                    "a blocked report names its filesystem too"
                );
            }
            other => panic!("expected a blocked wipe report, got {other:?}"),
        }
        assert_eq!(xattr_names(&slot.path), ["user.stays"], "it is still there");
    })
    .join()
    .expect("the attribute case passes");

    // An inode flag that will not go: the filesystem keeps reporting it.
    std::thread::spawn(|| {
        let slot = Slot::new();
        plant(&slot);
        seam::report_inode_flags(IFlags::DIRSYNC.bits());
        let walked = run(&slot);
        assert_eq!(
            walked.end,
            blocked_at(".", reasons::ROOT_METADATA),
            "a flag left on the root"
        );
        // A flag the filesystem sets itself is not the previous owner's.
        let slot = Slot::new();
        plant(&slot);
        seam::report_inode_flags(0x0008_1000);
        assert_eq!(run(&slot).end, WalkEnd::Emptied, "indexed, with extents");
    })
    .join()
    .expect("the flag case passes");
}

/// L3: a wipe report names the filesystem whose root the walk opened.
#[test]
fn e3b_29_l3_a_wipe_report_names_the_filesystem_it_worked_on() {
    let slot = Slot::new();
    let total = plant(&slot);
    let here = Filesystem::of(std::fs::File::open(&slot.outside).expect("open"))
        .expect("the filesystem of the temporary directory");
    assert!(here.fsid.is_some(), "this platform gives an identity");
    assert_eq!(
        code(wipe_main(&slot.args())),
        code(ExitCode::SUCCESS),
        "a report was written"
    );
    match slot.read_report() {
        Ok(Report::Wipe(report)) => {
            assert_eq!(report.outcome, WipeOutcome::Emptied, "emptied");
            assert_eq!(report.entries_removed, total, "the count is as before");
            assert_eq!(report.f_type, Some(here.f_type), "the type");
            assert_eq!(report.fsid, here.fsid, "the identity");
        }
        other => panic!("expected a wipe report, got {other:?}"),
    }
    // A slot that could not be opened names none: nothing was worked on.
    std::fs::write(&slot.report, b"").expect("a fresh report file");
    let absent = SlotArgs {
        workspace_dir: slot.dir.path().join("absent"),
        report: slot.report.clone(),
        member: MemberDirArgs::default(),
    };
    assert_eq!(
        code(wipe_main(&absent)),
        code(ExitCode::SUCCESS),
        "a report was written"
    );
    match slot.read_report() {
        Ok(Report::Wipe(report)) => {
            assert_eq!(report.outcome, WipeOutcome::Blocked, "blocked");
            assert_eq!((report.f_type, report.fsid), (None, None), "no filesystem");
        }
        other => panic!("expected a wipe report, got {other:?}"),
    }
    // The shape without the two members still reads, as naming none.
    assert_eq!(
        Report::parse(
            br#"{"version":1,"mode":"wipe","outcome":"emptied","entries_removed":3,"blocked":[]}"#
        ),
        Ok(Report::Wipe(WipeReport::emptied(3))),
        "the earlier shape"
    );
}

/// M1: the name a moved directory gets is the walk's own, and is never
/// one that exists: whatever the previous owner left under such a name
/// stays where it is, and a link there is not followed.
#[test]
fn e3b_29_m1_a_moved_directory_never_takes_a_name_that_exists() {
    for fallback in [false, true] {
        std::thread::spawn(move || {
            if fallback {
                seam::hide_renameat2();
            }
            let slot = Slot::new();
            let root = &slot.path;
            std::fs::create_dir(slot.outside.join("dir")).expect("an outside directory");
            std::fs::create_dir_all(root.join("parent/deep")).expect("the directory to move");
            std::fs::write(root.join("parent/deep/inside"), b"moved with it").expect("its file");
            let name = |n: u64| root.join(format!("{HOISTED_PREFIX}{n}"));
            std::fs::write(name(0), b"theirs").expect("a file");
            std::fs::create_dir(name(1)).expect("an empty directory");
            std::fs::create_dir(name(2)).expect("a directory");
            std::fs::write(name(2).join("inside"), b"theirs").expect("its file");
            std::os::unix::fs::symlink(slot.outside.join("dir"), name(3)).expect("a link");

            let open = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
            let root_fd = rustix::fs::open(root, open, Mode::empty()).expect("open the root");
            let parent = rustix::fs::open(root.join("parent"), open, Mode::empty()).expect("open");
            let mut tally = super::Tally::default();
            Walk::hoist(
                parent.as_fd(),
                c"deep",
                root_fd.as_fd(),
                &mut tally,
                &|| "parent/deep".to_owned(),
            )
            .expect("moved");

            assert_eq!(
                tally.next_name, 5,
                "four names were taken; the fifth was free"
            );
            assert_eq!(tally.hoisted, 1, "one directory was moved");
            assert_eq!(
                std::fs::read(name(4).join("inside")).expect("the moved directory"),
                b"moved with it",
                "moved to the first free name (fallback: {fallback})"
            );
            assert!(
                !root.join("parent/deep").exists(),
                "and gone from its parent"
            );
            assert_eq!(std::fs::read(name(0)).expect("the file"), b"theirs", "kept");
            assert!(name(1).is_dir(), "an empty directory is not replaced");
            assert_eq!(
                std::fs::read(name(2).join("inside")).expect("the directory's file"),
                b"theirs",
                "kept"
            );
            assert!(name(3).is_symlink(), "the link is still a link");
            assert_eq!(
                std::fs::read_dir(slot.outside.join("dir"))
                    .expect("list")
                    .count(),
                0,
                "nothing was moved through the link"
            );

            // The names the walk takes never go back, so a second move
            // does not try the taken ones again.
            std::fs::create_dir(root.join("parent/next")).expect("another");
            Walk::hoist(
                parent.as_fd(),
                c"next",
                root_fd.as_fd(),
                &mut tally,
                &|| "parent/next".to_owned(),
            )
            .expect("moved");
            assert_eq!(tally.next_name, 6, "one name, tried once");
            assert_eq!(tally.hoisted, 2, "two directories moved");
            assert!(name(5).is_dir(), "the next number");

            // Everything here is then an entry like any other.
            let walked = run(&slot);
            assert_eq!(walked.end, WalkEnd::Emptied, "emptied");
            assert!(slot.names().is_empty(), "all gone");
        })
        .join()
        .expect("the case passes");
    }
}

// ---------------------------------------------------------------------
// Member directories: the slot's member's directories outside the slot
// ---------------------------------------------------------------------

/// The names in `dir`, sorted.
fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("list the directory")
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

fn mode_of(path: &Path) -> u32 {
    std::fs::symlink_metadata(path).expect("metadata").mode() & 0o7777
}

/// Fills `dir` with what a member leaves: a file, a nested tree, a
/// directory made unreadable, and a link to `outside`. Returns how many
/// entries that is.
fn fill(dir: &Path, outside: &Path) -> u64 {
    std::fs::write(dir.join("token"), b"secret").expect("a file");
    std::fs::create_dir_all(dir.join("a/b/c")).expect("a/b/c");
    std::fs::write(dir.join("a/b/c/deep"), b"deep").expect("a/b/c/deep");
    std::fs::write(dir.join("a/side"), b"side").expect("a/side");
    std::fs::create_dir(dir.join("locked")).expect("locked");
    std::fs::write(dir.join("locked/inside"), b"inside").expect("locked/inside");
    chmod(&dir.join("locked"), 0o000);
    std::os::unix::fs::symlink(outside, dir.join("out")).expect("a link out");
    // token, a, a/b, a/b/c, a/b/c/deep, a/side, locked, locked/inside, out
    9
}

fn wipe_report(slot: &Slot) -> WipeReport {
    match slot.read_report() {
        Ok(Report::Wipe(report)) => report,
        other => panic!("expected a wipe report, got {other:?}"),
    }
}

#[test]
fn a_wipe_empties_each_member_directory_named_and_keeps_the_directory() {
    let slot = Slot::new();
    std::fs::write(slot.path.join("in-slot"), b"x").expect("a file in the slot");
    let kept = slot.outside.join("kept");
    std::fs::write(&kept, b"outside").expect("a file outside");
    let (auth, cache, skills) = (
        slot.member_dir("auth"),
        slot.member_dir("cache"),
        slot.member_dir("skills"),
    );
    let mut expected = Vec::new();
    for (name, dir) in [
        (MemberDir::Auth, &auth),
        (MemberDir::Cache, &cache),
        (MemberDir::MemberSkills, &skills),
    ] {
        // A link to a file outside, and one to the directory outside.
        let entries = fill(dir, &kept);
        std::os::unix::fs::symlink(&slot.outside, dir.join("out-dir")).expect("a link to a dir");
        expected.push(DirectoryWipe::emptied(name, entries + 1));
        // Its member widened it; a wipe gives the next member 0700.
        chmod(dir, 0o777);
    }

    // Named out of order and one twice: each is emptied once, in the
    // report's fixed order.
    let args = slot.args_with(&[
        MemberDir::MemberSkills,
        MemberDir::Auth,
        MemberDir::Cache,
        MemberDir::Auth,
    ]);
    assert_eq!(
        code(wipe_main(&args)),
        code(ExitCode::SUCCESS),
        "a report was written"
    );
    let report = wipe_report(&slot);
    assert_eq!(report.outcome, WipeOutcome::Emptied, "the slot: {report:?}");
    assert_eq!(report.entries_removed, 1, "the slot's own entry alone");
    assert_eq!(report.directories, expected, "each directory, once");
    assert!(slot.names().is_empty(), "the slot is empty");
    for dir in [&auth, &cache, &skills] {
        assert!(dir.is_dir(), "the directory itself stays: {dir:?}");
        assert!(names_in(dir).is_empty(), "and holds nothing: {dir:?}");
        assert_eq!(mode_of(dir), 0o700, "with the mode it is made with");
        assert_eq!(
            std::fs::metadata(dir).expect("metadata").uid(),
            rustix::process::getuid().as_raw(),
            "and its owner"
        );
    }
    assert_eq!(
        std::fs::read(&kept).expect("still there"),
        b"outside",
        "a link was removed, never what it points to"
    );
    assert_eq!(
        names_in(&slot.outside),
        ["kept"],
        "nothing outside was touched"
    );

    // A second run finds them empty and says so.
    std::fs::write(&slot.report, b"").expect("a fresh report file");
    assert_eq!(code(wipe_main(&args)), code(ExitCode::SUCCESS), "again");
    let again = wipe_report(&slot);
    assert_eq!(
        again.directories,
        MemberDir::ALL.map(|name| DirectoryWipe::emptied(name, 0)),
        "emptying an empty directory is success"
    );
}

#[test]
fn a_member_directory_that_is_not_named_is_never_opened() {
    let slot = Slot::new();
    let (auth, cache) = (slot.member_dir("auth"), slot.member_dir("cache"));
    std::fs::write(auth.join("token"), b"secret").expect("a file");
    std::fs::write(cache.join("blob"), b"cached").expect("a file");

    // Nothing named: the report of before, and both directories as they were.
    assert_eq!(
        code(wipe_main(&slot.args_with(&[]))),
        code(ExitCode::SUCCESS),
        "a report"
    );
    assert_eq!(
        slot.read_report(),
        Ok(slot.emptied(0)),
        "no directory in it"
    );
    assert_eq!(names_in(&auth), ["token"], "not named, not touched");
    assert_eq!(names_in(&cache), ["blob"], "not named, not touched");

    // One named: that one alone.
    std::fs::write(&slot.report, b"").expect("a fresh report file");
    assert_eq!(
        code(wipe_main(&slot.args_with(&[MemberDir::Cache]))),
        code(ExitCode::SUCCESS),
        "a report"
    );
    assert_eq!(
        wipe_report(&slot).directories,
        [DirectoryWipe::emptied(MemberDir::Cache, 1)],
        "the one named"
    );
    assert_eq!(names_in(&auth), ["token"], "the other is still not touched");
    assert!(names_in(&cache).is_empty(), "the one named is empty");
}

#[test]
fn an_entry_that_cannot_be_removed_blocks_its_own_directory_and_the_rest_still_go() {
    let slot = Slot::new();
    std::fs::write(slot.path.join("in-slot"), b"x").expect("a file in the slot");
    let (auth, cache, skills) = (
        slot.member_dir("auth"),
        slot.member_dir("cache"),
        slot.member_dir("skills"),
    );
    std::fs::write(auth.join("token"), b"secret").expect("a file");
    std::fs::write(skills.join("skill"), b"skill").expect("a file");
    // A mount inside the cache (the seam gives the directory a mount ID of
    // its own, as `statx` shows a mount point): never crossed.
    let mounted = cache.join("pkg/mounted");
    std::fs::create_dir_all(&mounted).expect("pkg/mounted");
    std::fs::write(mounted.join("keep"), b"kept").expect("keep");
    seam::own_mount(id_of(&mounted));

    assert_eq!(
        code(wipe_main(&slot.args_with(&MemberDir::ALL))),
        code(ExitCode::SUCCESS),
        "a report was written"
    );
    let report = wipe_report(&slot);
    assert_eq!(report.outcome, WipeOutcome::Emptied, "the slot itself");
    assert_eq!(report.blocked, [], "nothing blocked in the slot");
    assert_eq!(
        report.directories,
        [
            DirectoryWipe::emptied(MemberDir::Auth, 1),
            DirectoryWipe::blocked(
                MemberDir::Cache,
                0,
                Blocked {
                    path: "pkg/mounted".to_owned(),
                    reason: reasons::MOUNT_POINT,
                }
                .into()
            ),
            DirectoryWipe::emptied(MemberDir::MemberSkills, 1),
        ],
        "the cache is blocked at its mount, named relative to the cache"
    );
    assert_eq!(
        std::fs::read(mounted.join("keep")).expect("still there"),
        b"kept",
        "nothing in the mount was touched"
    );
    assert!(names_in(&auth).is_empty() && names_in(&skills).is_empty());
}

#[test]
fn a_member_directory_that_is_missing_a_link_or_another_users_is_blocked_at_its_root() {
    let slot = Slot::new();
    let kept = slot.outside.join("kept");
    std::fs::write(&kept, b"outside").expect("a file outside");
    // auth: not there at all. cache: a link to a directory outside.
    // skills: another user's.
    std::os::unix::fs::symlink(&slot.outside, slot.dir.path().join("cache")).expect("a link");
    let skills = slot.member_dir("skills");
    std::fs::write(skills.join("skill"), b"skill").expect("a file");
    seam::foreign_owner(id_of(&skills));

    assert_eq!(
        code(wipe_main(&slot.args_with(&MemberDir::ALL))),
        code(ExitCode::SUCCESS),
        "a report was written"
    );
    let report = wipe_report(&slot);
    assert_eq!(
        report.outcome,
        WipeOutcome::Emptied,
        "the slot itself was emptied"
    );
    let found: Vec<(MemberDir, WipeOutcome, &str, &str)> = report
        .directories
        .iter()
        .map(|done| {
            (
                done.name,
                done.outcome,
                done.blocked[0].path.as_str(),
                done.blocked[0].reason.as_str(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (
                MemberDir::Auth,
                WipeOutcome::Blocked,
                ".",
                reasons::IO_ERROR
            ),
            (
                MemberDir::Cache,
                WipeOutcome::Blocked,
                ".",
                reasons::CHANGED
            ),
            (
                MemberDir::MemberSkills,
                WipeOutcome::Blocked,
                ".",
                reasons::NOT_OWNED
            ),
        ],
        "none is reported emptied"
    );
    assert_eq!(
        names_in(&slot.outside),
        ["kept"],
        "the link at the directory's name was not followed"
    );
    assert_eq!(names_in(&skills), ["skill"], "another user's is left alone");
}

#[test]
fn a_wipe_stopped_in_the_slot_touches_no_member_directory_and_reports_nothing() {
    let slot = Slot::new();
    std::fs::write(slot.path.join("in-slot"), b"x").expect("a file in the slot");
    let auth = slot.member_dir("auth");
    std::fs::write(auth.join("token"), b"secret").expect("a file");
    assert_eq!(
        code(run_wipe(&slot.args_with(&[MemberDir::Auth]), Some(0))),
        code(ExitCode::from(EXIT_STOPPED)),
        "stopped, as a killed container"
    );
    assert_eq!(slot.read_report(), Err(ReportError::Empty), "no report");
    assert_eq!(names_in(&auth), ["token"], "the walk never reached it");
}

#[test]
fn a_check_counts_each_member_directory_named_and_changes_nothing() {
    let slot = Slot::new();
    let (auth, cache) = (slot.member_dir("auth"), slot.member_dir("cache"));
    std::fs::write(cache.join("blob"), b"cached").expect("a file");
    std::fs::create_dir(cache.join("dir")).expect("a directory");
    chmod(&cache, 0o755);

    assert_eq!(
        code(check_main(
            &slot.args_with(&[MemberDir::Cache, MemberDir::Auth])
        )),
        code(ExitCode::SUCCESS),
        "a report was written"
    );
    let Ok(Report::Check(report)) = slot.read_report() else {
        panic!("expected a check report");
    };
    assert_eq!(report.entries, Some(0), "the slot itself");
    assert_eq!(
        report.directories,
        [
            DirectoryCheck {
                name: MemberDir::Auth,
                entries: Some(0),
                root_mode: 0o700,
                root_attributes: Some(0),
                root_flags: Some(0),
            },
            DirectoryCheck {
                name: MemberDir::Cache,
                entries: Some(2),
                root_mode: 0o755,
                root_attributes: Some(0),
                root_flags: Some(0),
            },
        ],
        "each, in the fixed order"
    );
    assert!(report.directories[0].carries_nothing(), "empty and clean");
    assert!(!report.directories[1].carries_nothing(), "two entries");
    assert_eq!(names_in(&cache), ["blob", "dir"], "nothing was removed");
    assert_eq!(mode_of(&cache), 0o755, "and no mode was changed");
    assert_eq!(names_in(&auth), Vec::<String>::new(), "still empty");

    // A directory that cannot be examined says nothing: no report at all,
    // which the runner reads as a failed check, never as empty.
    std::fs::write(&slot.report, b"").expect("a fresh report file");
    assert_eq!(
        code(check_main(&slot.args_with(&[MemberDir::MemberSkills]))),
        code(ExitCode::from(EXIT_NO_REPORT)),
        "the skill store is not there"
    );
    assert_eq!(slot.read_report(), Err(ReportError::Empty), "no report");
}

/// The command line the runner gives a one-off container: the subcommand
/// alone, or with the names of the member directories it mounted.
#[test]
fn the_container_command_names_member_directories_and_their_paths_default_to_the_mounts() {
    use clap::Parser as _;

    #[derive(Debug, clap::Parser)]
    struct Cli {
        #[command(flatten)]
        args: SlotArgs,
    }
    let parse = |args: &[&str]| {
        Cli::try_parse_from(std::iter::once("wipe-slot").chain(args.iter().copied()))
            .map(|cli| cli.args)
    };

    let alone = parse(&[]).expect("the subcommand alone");
    assert_eq!(
        alone.member,
        MemberDirArgs::default(),
        "no directory, default paths"
    );
    assert_eq!(alone.workspace_dir, Path::new("/workspace"));

    let named = parse(&["--member-dirs", "auth,member-skills"]).expect("two names");
    assert_eq!(
        named.member.member_dirs,
        [MemberDir::Auth, MemberDir::MemberSkills]
    );
    assert_eq!(
        (
            named.member.auth_dir.as_path(),
            named.member.cache_dir.as_path(),
            named.member.member_skills_dir.as_path()
        ),
        (
            Path::new("/run/stratum-wipe/member/auth"),
            Path::new("/run/stratum-wipe/member/cache"),
            Path::new("/run/stratum-wipe/member/member-skills")
        ),
        "where the runner mounts them"
    );
    // The stand-in daemon runs the command as a host process and appends
    // the bind sources: they replace the defaults.
    let host = parse(&["--member-dirs", "cache", "--cache-dir", "/srv/cache/slot0"])
        .expect("a source path");
    assert_eq!(host.member.cache_dir, Path::new("/srv/cache/slot0"));
    assert!(
        parse(&["--member-dirs", "home"]).is_err(),
        "a name that is no member directory is refused, not ignored"
    );
}
