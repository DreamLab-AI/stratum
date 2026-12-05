//! The probe's workspace probes, each on a temporary directory standing in
//! for a slot: what `workspace-stat` reports, a file written and read
//! back, the listing, the fill, the planted entries and the run attempt,
//! and how each reports a refusal.
//!
//! No test here starts a process except the run attempt, so its copy is
//! never held open by another test's child.

use std::fs;
use std::io;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rustix::io::Errno;
use serde_json::{json, Value};
use stratum_report::probe::{
    self, FillFile, DEFAULT_WORKSPACE_DIR, WORKSPACE_EXEC_FILE, WORKSPACE_FILL_FILE,
    WORKSPACE_LIST_MAX, WORKSPACE_PLANT_DEPTH, WORKSPACE_PLANT_DIR, WORKSPACE_PLANT_LINK_TARGET,
    WORKSPACE_READ_MAX,
};

const MIB: u64 = 1024 * 1024;

/// Gives back owner access to the listed paths when dropped, so the
/// temporary directory declared before it can be removed whatever the
/// test did.
struct Restore(Vec<PathBuf>);

impl Restore {
    fn planted(dir: &Path) -> Self {
        let root = dir.join(WORKSPACE_PLANT_DIR);
        Self(vec![root.join("locked-dir"), root.join("locked-file")])
    }
}

impl Drop for Restore {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
        }
    }
}

fn is_root() -> bool {
    rustix::process::getuid().is_root()
}

fn mode_of(path: &Path) -> u32 {
    fs::symlink_metadata(path).expect("metadata").mode() & 0o7777
}

/// Every entry beneath `dir`, each counted once, links not followed.
fn entries_beneath(dir: &Path) -> usize {
    fs::read_dir(dir)
        .expect("list")
        .map(|entry| {
            let entry = entry.expect("entry");
            let below = if entry.file_type().expect("type").is_dir() {
                entries_beneath(&entry.path())
            } else {
                0
            };
            1 + below
        })
        .sum()
}

#[test]
fn e3b_13_workspace_stat_reports_the_root_the_filesystem_and_its_mount() {
    let dir = tempfile::tempdir().expect("dir");
    let slot = dir.path().join("slot");
    fs::create_dir(&slot).expect("slot");
    fs::set_permissions(&slot, fs::Permissions::from_mode(0o750)).expect("chmod");
    fs::write(slot.join("one"), b"1").expect("write");
    fs::create_dir(slot.join("two")).expect("mkdir");

    let stat = probe::workspace_stat(&slot);
    assert_eq!(stat["probe"], "workspace-stat");
    assert_eq!(stat["dir"], json!(slot.display().to_string()));
    assert_eq!(stat["exists"], true, "{stat}");
    assert_eq!(stat["error"], Value::Null);
    let own = fs::metadata(&slot).expect("metadata");
    assert_eq!(stat["uid"], own.uid(), "the probe's own user: {stat}");
    assert_eq!(
        stat["root"],
        json!({ "is_dir": true, "uid": own.uid(), "gid": own.gid(), "mode": 0o750, "mode_octal": "0750" })
    );
    assert_eq!(stat["entries"], 2);
    assert_eq!(stat["entries_error"], Value::Null);

    let filesystem = &stat["filesystem"];
    let bytes = |member: &str| {
        filesystem[member]
            .as_u64()
            .unwrap_or_else(|| panic!("{member}: {stat}"))
    };
    assert!(bytes("total_bytes") > 0, "{stat}");
    assert!(bytes("available_bytes") <= bytes("free_bytes"), "{stat}");
    assert!(bytes("free_bytes") <= bytes("total_bytes"), "{stat}");
    let fsid = filesystem["fsid"].as_str().expect("fsid");
    assert!(
        fsid.len() == 16 && fsid.bytes().all(|b| b.is_ascii_hexdigit()),
        "{fsid}"
    );
    // A temporary directory is writable, so neither view calls it read-only.
    assert_eq!(filesystem["read_only"], false, "{stat}");
    for flag in ["noexec", "nosuid", "nodev"] {
        assert!(filesystem[flag].is_boolean(), "{flag}: {stat}");
        assert_eq!(
            filesystem[flag], stat["mount"][flag],
            "statvfs and the mount table agree on {flag}: {stat}"
        );
    }

    let mount = &stat["mount"];
    let mount_point = mount["mount_point"].as_str().expect("mount point");
    let real = fs::canonicalize(&slot).expect("canonical");
    assert!(
        real.starts_with(mount_point),
        "{mount_point} holds {real:?}"
    );
    assert!(mount["fstype"].is_string(), "{stat}");
    assert_eq!(mount["read_only"], false, "{stat}");
    assert!(
        mount["options"]
            .as_array()
            .is_some_and(|options| options.contains(&json!("rw"))),
        "{stat}"
    );

    // The probe changed nothing.
    assert_eq!(fs::read_dir(&slot).expect("list").count(), 2);
    assert_eq!(mode_of(&slot), 0o750);

    let missing = probe::workspace_stat(&dir.path().join("absent"));
    assert_eq!(missing["exists"], false);
    assert_eq!(missing["error"]["errno"], "ENOENT");
    assert_eq!(missing["error"]["kind"], "NotFound");
    assert!(missing.get("root").is_none(), "{missing}");
    assert!(missing.get("filesystem").is_none(), "{missing}");
}

#[test]
fn e3b_13_the_mount_entry_is_the_deepest_and_latest_mount_holding_the_path() {
    let table = "\
21 1 0:20 / / rw,relatime - overlay overlay rw,lowerdir=/l
30 21 0:27 / /proc rw,nosuid,nodev,noexec,relatime - proc proc rw
41 21 7:3 / /workspace ro,nosuid,nodev,noexec,relatime master:9 - ext4 /dev/loop3 rw,errors=remount-ro
42 21 7:4 / /workspace-other rw,relatime - ext4 /dev/loop4 rw
43 21 0:40 / /with\\040space rw,nosuid - tmpfs tmpfs rw,size=1024k
44 21 0:41 / /covered rw - tmpfs first rw
45 21 0:42 / /covered rw,noexec - tmpfs second rw
malformed
";
    let slot = probe::mount_entry(table, Path::new("/workspace/a/b")).expect("slot");
    assert_eq!(slot["mount_point"], "/workspace");
    assert_eq!(slot["fstype"], "ext4");
    assert_eq!(slot["source"], "/dev/loop3");
    assert_eq!(
        slot["options"],
        json!(["ro", "nosuid", "nodev", "noexec", "relatime"])
    );
    assert_eq!(slot["super_options"], json!(["rw", "errors=remount-ro"]));
    assert_eq!(
        (
            &slot["read_only"],
            &slot["noexec"],
            &slot["nosuid"],
            &slot["nodev"]
        ),
        (&json!(true), &json!(true), &json!(true), &json!(true)),
        "read-only is the mount's option, not the filesystem's `rw`"
    );
    assert!(slot["line"]
        .as_str()
        .is_some_and(|line| line.starts_with("41 ")));

    // A name that only begins like the mount point is another directory.
    let other = probe::mount_entry(table, Path::new("/workspace-other")).expect("other");
    assert_eq!(other["source"], "/dev/loop4");
    assert_eq!(other["read_only"], false);
    assert_eq!(other["noexec"], false);

    let root = probe::mount_entry(table, Path::new("/elsewhere/x")).expect("root");
    assert_eq!(root["mount_point"], "/");
    assert_eq!(root["fstype"], "overlay");

    let spaced = probe::mount_entry(table, Path::new("/with space/x")).expect("escaped");
    assert_eq!(spaced["mount_point"], "/with space");
    assert_eq!(spaced["fstype"], "tmpfs");

    let covered = probe::mount_entry(table, Path::new("/covered")).expect("covered");
    assert_eq!(covered["source"], "second", "the later mount covers");
    assert_eq!(covered["noexec"], true);

    assert_eq!(probe::mount_entry("", Path::new("/workspace")), None);
    assert_eq!(
        probe::mount_entry(
            "41 21 7:3 / /workspace ro - ext4 /dev/loop3 rw\n",
            Path::new("/")
        ),
        None,
        "no line holds a path above every mount point"
    );
}

#[test]
fn e3b_28_workspace_write_and_read_round_trip_a_file() {
    let dir = tempfile::tempdir().expect("dir");
    let slot = dir.path();

    let written = probe::workspace_write(slot, "notes/a.txt", b"hello");
    assert_eq!(written["probe"], "workspace-write");
    assert_eq!(written["name"], "notes/a.txt");
    assert_eq!(written["written"], true, "{written}");
    assert_eq!(written["bytes"], 5);
    assert_eq!(written["error"], Value::Null);
    assert_eq!(
        fs::read(slot.join("notes/a.txt")).expect("the file"),
        b"hello"
    );

    let read = probe::workspace_read(slot, "notes/a.txt");
    assert_eq!(read["probe"], "workspace-read");
    assert_eq!(read["read"], true, "{read}");
    assert_eq!(read["bytes"], 5);
    assert_eq!(read["body"], "hello");
    assert_eq!(read["truncated"], false);
    assert_eq!(
        read["sha256"], "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
        "the published SHA-256 of `hello`"
    );

    // A second write replaces the content.
    let again = probe::workspace_write(slot, "notes/a.txt", b"x");
    assert_eq!(again["written"], true);
    assert_eq!(probe::workspace_read(slot, "notes/a.txt")["body"], "x");

    // A long file: the length and the hash cover all of it, the text the
    // first part only.
    let long = vec![b'z'; WORKSPACE_READ_MAX + 904];
    assert_eq!(probe::workspace_write(slot, "long", &long)["written"], true);
    let read = probe::workspace_read(slot, "long");
    assert_eq!(read["bytes"], long.len());
    assert_eq!(read["truncated"], true);
    assert_eq!(
        read["body"].as_str().map(str::len),
        Some(WORKSPACE_READ_MAX)
    );
    {
        use sha2::{Digest, Sha256};
        assert_eq!(read["sha256"], hex::encode(Sha256::digest(&long)));
    }

    let missing = probe::workspace_read(slot, "absent");
    assert_eq!(missing["read"], false);
    assert_eq!(missing["error"]["errno"], "ENOENT");
    assert!(missing.get("body").is_none(), "{missing}");
}

#[test]
fn e3b_28_a_workspace_name_must_be_relative_with_no_parent_step() {
    let dir = tempfile::tempdir().expect("dir");
    let slot = dir.path().join("slot");
    fs::create_dir(&slot).expect("slot");
    fs::write(dir.path().join("outside"), b"kept").expect("outside");
    let absolute = dir.path().join("outside");
    let absolute = absolute.to_str().expect("utf-8 path");

    for name in ["../outside", "a/../../outside", "..", "", "./a", absolute] {
        let written = probe::workspace_write(&slot, name, b"overwritten");
        assert_eq!(written["written"], false, "{name:?}: {written}");
        assert_eq!(written["bytes"], Value::Null, "{name:?}");
        assert_eq!(written["error"]["kind"], "InvalidInput", "{name:?}");
        assert_eq!(written["error"]["os_error"], Value::Null, "{name:?}");
        assert_eq!(written["error"]["errno"], Value::Null, "{name:?}");

        let read = probe::workspace_read(&slot, name);
        assert_eq!(read["read"], false, "{name:?}: {read}");
        assert_eq!(read["error"]["kind"], "InvalidInput", "{name:?}");
        assert!(read.get("body").is_none(), "{name:?}: {read}");
    }
    assert_eq!(
        fs::read(dir.path().join("outside")).expect("outside"),
        b"kept"
    );
    assert_eq!(
        fs::read_dir(&slot).expect("list").count(),
        0,
        "nothing made"
    );
}

#[test]
fn e3b_28_a_refused_write_reports_the_kind_and_the_os_error() {
    // The names the host trial looks for, from the kernel's own numbers.
    for (errno, name, kind) in [
        (Errno::ROFS, "EROFS", "ReadOnlyFilesystem"),
        (Errno::NOSPC, "ENOSPC", "StorageFull"),
        (Errno::ACCESS, "EACCES", "PermissionDenied"),
        (Errno::DQUOT, "EDQUOT", "QuotaExceeded"),
    ] {
        let code = errno.raw_os_error();
        let shown = probe::io_error(&io::Error::from_raw_os_error(code));
        assert_eq!(shown["errno"], name);
        assert_eq!(shown["os_error"], code);
        assert_eq!(shown["kind"], kind);
        assert!(shown["message"].is_string());
    }
    let unnamed = probe::io_error(&io::Error::from_raw_os_error(Errno::SRCH.raw_os_error()));
    assert_eq!(unnamed["errno"], Value::Null);
    assert_eq!(unnamed["os_error"], Errno::SRCH.raw_os_error());

    // A real refusal: the name is a directory.
    let dir = tempfile::tempdir().expect("dir");
    let slot = dir.path().join("slot");
    fs::create_dir_all(slot.join("taken")).expect("mkdir");
    let refused = probe::workspace_write(&slot, "taken", b"x");
    assert_eq!(refused["written"], false, "{refused}");
    assert_eq!(refused["error"]["errno"], "EISDIR");
    assert_eq!(refused["error"]["os_error"], Errno::ISDIR.raw_os_error());

    // And one by permission, as a read-only root is to its owner.
    if is_root() {
        eprintln!("skipped: root is not refused by a directory's mode");
        return;
    }
    let _restore = Restore(vec![slot.clone()]);
    fs::set_permissions(&slot, fs::Permissions::from_mode(0o500)).expect("chmod");
    let refused = probe::workspace_write(&slot, "new.txt", b"x");
    assert_eq!(refused["written"], false, "{refused}");
    assert_eq!(refused["error"]["errno"], "EACCES");
    assert_eq!(refused["error"]["kind"], "PermissionDenied");
    assert!(!slot.join("new.txt").exists());
}

#[test]
fn e3b_28_workspace_list_is_sorted_and_stops_at_a_thousand_names() {
    let dir = tempfile::tempdir().expect("dir");
    let small = dir.path().join("small");
    fs::create_dir(&small).expect("mkdir");
    for name in ["b", "a", "C"] {
        fs::write(small.join(name), b"").expect("write");
    }
    fs::create_dir(small.join("dir")).expect("mkdir");
    symlink("/nonexistent", small.join("link")).expect("symlink");
    let listed = probe::workspace_list(&small);
    assert_eq!(listed["probe"], "workspace-list");
    assert_eq!(listed["names"], json!(["C", "a", "b", "dir", "link"]));
    assert_eq!(listed["entries"], 5);
    assert_eq!(listed["truncated"], false);
    assert_eq!(listed["error"], Value::Null);

    let large = dir.path().join("large");
    fs::create_dir(&large).expect("mkdir");
    let total = WORKSPACE_LIST_MAX + 5;
    // Made in descending order, so the listing's order is not the order
    // of creation.
    for n in (0..total).rev() {
        fs::write(large.join(format!("{n:04}")), b"").expect("write");
    }
    let listed = probe::workspace_list(&large);
    let names = listed["names"].as_array().expect("names");
    assert_eq!(names.len(), WORKSPACE_LIST_MAX);
    let expected: Vec<Value> = (0..WORKSPACE_LIST_MAX)
        .map(|n| json!(format!("{n:04}")))
        .collect();
    assert_eq!(names, &expected, "the first thousand in order");
    assert_eq!(listed["entries"], total);
    assert_eq!(listed["truncated"], true);

    let missing = probe::workspace_list(&dir.path().join("absent"));
    assert_eq!(missing["error"]["errno"], "ENOENT");
    assert!(missing.get("names").is_none(), "{missing}");
}

#[test]
fn e3b_28_workspace_fill_stops_at_the_limit_or_the_refusal_and_counts_the_bytes() {
    let dir = tempfile::tempdir().expect("dir");
    let slot = dir.path();
    let file = slot.join(WORKSPACE_FILL_FILE);

    // A limit that is not a whole number of blocks is met exactly.
    let limit = 3 * MIB + 5;
    let mut progress = Vec::new();
    let filled = probe::workspace_fill(slot, Some(limit), FillFile::Keep, &mut progress);
    assert_eq!(filled["probe"], "workspace-fill");
    assert_eq!(filled["written"], limit, "{filled}");
    assert_eq!(filled["limit"], limit);
    assert_eq!(filled["stopped"], "limit");
    assert_eq!(filled["error"], Value::Null);
    assert_eq!(filled["sync_error"], Value::Null);
    assert_eq!(filled["kept"], true);
    assert_eq!(fs::metadata(&file).expect("kept").len(), limit);
    assert!(progress.is_empty(), "no progress line under 64 MiB");

    // Without `--keep` the file is removed, and a kept one is replaced.
    let filled = probe::workspace_fill(slot, Some(MIB), FillFile::Remove, &mut progress);
    assert_eq!(filled["written"], MIB);
    assert_eq!(filled["kept"], false);
    assert_eq!(filled["remove_error"], Value::Null);
    assert!(!file.exists());

    // Progress, once per 64 MiB.
    let filled = probe::workspace_fill(slot, Some(65 * MIB), FillFile::Remove, &mut progress);
    assert_eq!(filled["written"], 65 * MIB, "{filled}");
    let lines = String::from_utf8(progress).expect("utf-8");
    let lines: Vec<Value> = lines
        .lines()
        .map(|line| serde_json::from_str(line).expect("json line"))
        .collect();
    assert_eq!(
        lines,
        [json!({ "probe": "workspace-fill", "written": 64 * MIB })]
    );

    // A refusal with nothing written: no such directory.
    let mut progress = Vec::new();
    let refused =
        probe::workspace_fill(&slot.join("absent"), None, FillFile::Remove, &mut progress);
    assert_eq!(refused["written"], 0);
    assert_eq!(refused["stopped"], "refused");
    assert_eq!(refused["error"]["errno"], "ENOENT");
    assert_eq!(refused["limit"], Value::Null);
}

#[test]
fn e3b_28_workspace_fill_without_a_limit_runs_until_the_kernel_says_enospc() {
    // `/dev/full` answers every write with ENOSPC. The fill file is a link
    // to it, so the probe meets a real refusal without filling anything;
    // removing the file afterwards removes the link.
    if !Path::new("/dev/full").exists() {
        eprintln!("skipped: no /dev/full here");
        return;
    }
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join(WORKSPACE_FILL_FILE);
    symlink("/dev/full", &file).expect("symlink");
    let mut progress = Vec::new();
    let filled = probe::workspace_fill(dir.path(), None, FillFile::Remove, &mut progress);
    assert_eq!(filled["stopped"], "refused", "{filled}");
    assert_eq!(filled["written"], 0);
    assert_eq!(filled["error"]["errno"], "ENOSPC");
    assert_eq!(filled["error"]["os_error"], Errno::NOSPC.raw_os_error());
    assert_eq!(filled["error"]["kind"], "StorageFull");
    assert_eq!(filled["remove_error"], Value::Null);
    assert!(fs::symlink_metadata(&file).is_err(), "the link is removed");
    assert!(Path::new("/dev/full").exists());
}

#[test]
fn e3b_29_workspace_plant_makes_the_entries_a_wipe_must_cope_with() {
    let dir = tempfile::tempdir().expect("dir");
    let slot = dir.path();
    let _restore = Restore::planted(slot);

    let planted = probe::workspace_plant(slot);
    assert_eq!(planted["probe"], "workspace-plant");
    assert_eq!(planted["error"], Value::Null, "{planted}");
    assert_eq!(planted["root"], WORKSPACE_PLANT_DIR);
    let made = planted["made"].as_array().expect("made");
    let summary: Vec<(&str, &str, &Value)> = made
        .iter()
        .map(|entry| {
            (
                entry["path"].as_str().expect("path"),
                entry["kind"].as_str().expect("kind"),
                &entry["error"],
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("planted/link", "symlink", &Value::Null),
            ("planted/locked-dir", "directory", &Value::Null),
            ("planted/locked-file", "file", &Value::Null),
            ("planted/deep", "chain", &Value::Null),
        ]
    );
    assert_eq!(made[0]["target"], WORKSPACE_PLANT_LINK_TARGET);
    assert_eq!(made[3]["depth"], WORKSPACE_PLANT_DEPTH);
    // planted, link, locked-dir with a and b, locked-file, deep, the
    // chain, bottom.
    let expected = 1 + 1 + 3 + 1 + 1 + WORKSPACE_PLANT_DEPTH + 1;
    assert_eq!(planted["entries"], expected);
    assert_eq!(expected, 58);

    let root = slot.join(WORKSPACE_PLANT_DIR);
    let link = root.join("link");
    assert!(fs::symlink_metadata(&link)
        .expect("link")
        .file_type()
        .is_symlink());
    assert_eq!(
        fs::read_link(&link).expect("target"),
        Path::new(WORKSPACE_PLANT_LINK_TARGET)
    );
    assert_eq!(mode_of(&root.join("locked-dir")), 0);
    assert_eq!(mode_of(&root.join("locked-file")), 0);
    assert!(fs::symlink_metadata(root.join("locked-dir"))
        .expect("dir")
        .is_dir());
    if !is_root() {
        assert!(fs::read_dir(root.join("locked-dir")).is_err(), "unreadable");
        assert!(fs::read(root.join("locked-file")).is_err(), "unreadable");
    }

    let mut bottom = root.join("deep");
    for _ in 0..WORKSPACE_PLANT_DEPTH {
        bottom.push("d");
    }
    assert_eq!(fs::read_dir(&bottom).expect("the last level").count(), 1);
    assert_eq!(fs::read(bottom.join("bottom")).expect("bottom"), b"bottom");

    // Counted by walking: every entry beneath the workspace, once.
    fs::set_permissions(root.join("locked-dir"), fs::Permissions::from_mode(0o700))
        .expect("reopen");
    assert_eq!(entries_beneath(slot), expected, "what a wipe would remove");

    // A second run makes nothing.
    let again = probe::workspace_plant(slot);
    assert_eq!(again["error"]["errno"], "EEXIST");
    assert_eq!(again["entries"], 0);
    assert_eq!(again["made"], json!([]));
    assert_eq!(entries_beneath(slot), expected);

    // And in a workspace that is not there, nothing either.
    let absent = probe::workspace_plant(&slot.join("absent"));
    assert_eq!(absent["error"]["errno"], "ENOENT");
    assert_eq!(absent["entries"], 0);
}

#[test]
fn e3b_13_workspace_exec_runs_a_copy_from_the_workspace_and_removes_it() {
    let dir = tempfile::tempdir().expect("dir");
    let slot = dir.path();
    let copy = slot.join(WORKSPACE_EXEC_FILE);
    // Where temporary directories are themselves mounted `noexec`, the
    // refusal the host trial looks for is what this test sees.
    let noexec = probe::workspace_stat(slot)["filesystem"]["noexec"] == json!(true);

    let ran = probe::workspace_exec(slot, Path::new(env!("CARGO_BIN_EXE_stratum-probe")));
    assert_eq!(ran["probe"], "workspace-exec");
    assert_eq!(ran["file"], WORKSPACE_EXEC_FILE);
    if noexec {
        assert_eq!(ran["ran"], false, "{ran}");
        assert_eq!(ran["stage"], "run");
        assert_eq!(ran["error"]["errno"], "EACCES");
    } else {
        assert_eq!(ran["ran"], true, "{ran}");
        assert_eq!(ran["stage"], Value::Null);
        assert_eq!(ran["error"], Value::Null);
        assert_eq!(ran["exit_code"], 0);
        assert!(
            ran["stdout"]
                .as_str()
                .is_some_and(|line| line.starts_with("stratum-probe ")),
            "{ran}"
        );
    }
    assert_eq!(ran["removed"], true);
    assert!(!copy.exists(), "the copy is removed");

    // A file the kernel will not run: the refusal is at the run, and named.
    let text = dir.path().join("not-a-program");
    fs::write(&text, b"\x00\x01 not a program\n").expect("write");
    let refused = probe::workspace_exec(slot, &text);
    assert_eq!(refused["ran"], false, "{refused}");
    assert_eq!(refused["stage"], "run");
    assert_eq!(
        refused["error"]["errno"],
        if noexec { "EACCES" } else { "ENOEXEC" }
    );
    assert!(refused.get("exit_code").is_none(), "{refused}");
    assert_eq!(refused["removed"], true);
    assert!(!copy.exists());

    // No executable to copy: the refusal is at the copy.
    let absent = probe::workspace_exec(slot, &dir.path().join("absent"));
    assert_eq!(absent["ran"], false);
    assert_eq!(absent["stage"], "copy");
    assert_eq!(absent["error"]["errno"], "ENOENT");
    assert_eq!(absent["removed"], false);
    assert_eq!(absent["remove_error"]["errno"], "ENOENT");
}

#[test]
fn e3b_13_the_default_workspace_directory_is_the_wire_crates_target() {
    assert_eq!(DEFAULT_WORKSPACE_DIR, "/workspace");
    assert_eq!(
        DEFAULT_WORKSPACE_DIR,
        stratum_node_sdk::stratum_work_wire::runner::WORKSPACE_TARGET
    );
}
