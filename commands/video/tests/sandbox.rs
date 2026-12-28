//! The box around ffmpeg, ffprobe and tesseract, probed with the checks of this program
//! out of the way: each test calls the one function that builds a confined
//! command, hands FFmpeg something the tools would have refused, and shows
//! that the kernel refuses it. Each also runs the same thing with the limit
//! lifted, so that a failure is the box's and not a mistake in the test.
use std::{
    fs,
    io::ErrorKind,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};
use stratum_video::jail::{self, Program};

const VIDEO: &str = env!("CARGO_BIN_EXE_stratum-video");

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// A scratch directory, as its real path.
fn scratch() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().canonicalize().unwrap();
    (dir, real)
}

/// A one-second clip made outside the box.
fn clip(path: &Path) {
    let status = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i"])
        .arg("testsrc2=size=64x64:rate=25:duration=1")
        .args(["-c:v", "ffv1"])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
}

/// ffmpeg in the box, allowed to read `reads` and to write into `write_dir`.
fn boxed(reads: &[&Path], write_dir: Option<&Path>) -> Command {
    jail::confined(Path::new(VIDEO), Program::Ffmpeg, reads, write_dir).unwrap()
}

/// Run to the end, or fail if the program is still going after ten seconds.
fn finish(command: &mut Command) -> Output {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            panic!("the program did not end");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    child.wait_with_output().unwrap()
}

/// The internal entry, called directly, with standard input closed.
fn entry(args: &[&str]) -> Output {
    Command::new(VIDEO)
        .arg("__jail")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn refused(out: &Output, wants: &str, what: &str) {
    assert_eq!(out.status.code(), Some(126), "{what}: {}", stderr(out));
    assert!(stderr(out).contains(wants), "{what}: {}", stderr(out));
    assert!(out.stdout.is_empty(), "{what}");
}

/// The internal entry is not a way to start a program of the caller's choice:
/// the program is named `ffmpeg`, `ffprobe` or `tesseract` and found by the
/// entry, never given as a path.
#[test]
fn the_sandbox_entry_starts_nothing_but_the_three_programs() {
    let (_keep, dir) = scratch();
    let started = dir.join("started");
    let script = format!("echo started > {}", started.display());
    let real = jail::Program::Ffmpeg
        .path()
        .ok()
        .map(|p| p.display().to_string());
    let mut programs = vec![
        "/bin/sh",
        "sh",
        "./ffmpeg",
        "/bin/../bin/sh",
        "/usr/bin/ffmpeg",
        "",
    ];
    programs.extend(real.as_deref());
    for program in programs {
        let out = entry(&[program, "--", "-c", &script]);
        refused(
            &out,
            "only ffmpeg, ffprobe and tesseract, as found on PATH, are started here",
            program,
        );
        assert!(!started.exists());
    }
    refused(
        &entry(&[]),
        "only ffmpeg, ffprobe and tesseract",
        "no arguments",
    );
}

/// The box is not described on the command line. Every option of the
/// sandbox library's own format is refused, so a caller of the entry cannot
/// widen what the program reads or writes, or give it a variable.
#[test]
fn the_sandbox_entry_takes_no_limit_and_no_variable() {
    let (_keep, dir) = scratch();
    let here = dir.to_str().unwrap();
    for option in [
        vec!["--ro", "/"],
        vec!["--data", "/"],
        vec!["--rofile", "/etc/passwd"],
        vec!["--rw", here],
        vec!["--cwd", here],
        vec!["--fsize", "1"],
        vec!["--env", "LD_PRELOAD", "/nonexistent/pre.so"],
        vec!["--open", "--ro"],
        vec!["--read-dir", "/"],
        vec!["-i", "/etc/passwd"],
    ] {
        for program in ["ffmpeg", "ffprobe"] {
            let mut args = vec![program];
            args.extend(&option);
            args.extend(["--", "-version"]);
            refused(&entry(&args), "is not accepted here", option[0]);
        }
    }
    // The first reproduction of the fourth reading, as it was run: limits and
    // variables first, then the path of a program.
    let preload = format!("{here}/pre.so");
    let proof = format!("{here}/proof");
    let real = jail::Program::Ffmpeg
        .path()
        .ok()
        .map(|p| p.display().to_string());
    for program in ["/usr/bin/ffmpeg"].into_iter().chain(real.as_deref()) {
        let out = entry(&[
            "--ro",
            "/",
            "--rw",
            here,
            "--cwd",
            here,
            "--env",
            "LD_PRELOAD",
            &preload,
            "--env",
            "PROOF",
            &proof,
            "--",
            program,
            "-version",
        ]);
        refused(
            &out,
            "only ffmpeg, ffprobe and tesseract",
            "limits before a program",
        );
    }
    if !cfg!(feature = "open-jail") {
        let out = entry(&["--open", "--ro", "/", "--", "/bin/sh", "-c", "echo started"]);
        refused(
            &out,
            "only ffmpeg, ffprobe and tesseract",
            "--open without the test feature",
        );
    }
    // What is accepted has one shape, and ffprobe has no output directory.
    refused(
        &entry(&["ffmpeg", "--write", here, "--write", here, "--"]),
        "one output directory",
        "two",
    );
    refused(
        &entry(&["ffprobe", "--write", here, "--"]),
        "ffprobe writes nothing",
        "ffprobe --write",
    );
    refused(
        &entry(&["ffmpeg", "--read"]),
        "expected ffmpeg, ffprobe or tesseract",
        "no value",
    );
    refused(
        &entry(&["ffmpeg", "--read", "/etc/passwd"]),
        "expected ffmpeg, ffprobe or tesseract",
        "no --",
    );
    assert!(fs::read_dir(&dir).unwrap().next().is_none());
}

/// A copy of `sh` under the name `ffmpeg`, called through the entry with a
/// PATH of the caller's making.
fn impostor(dir: &Path, script: &str, extra: &[&str]) -> Output {
    let mut args = vec!["ffmpeg"];
    args.extend(extra);
    args.extend(["--", "-c", script]);
    Command::new(VIDEO)
        .arg("__jail")
        .args(args)
        .env("PATH", dir)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Whoever sets PATH chooses the program, but not from a place that any
/// user can write to: a directory or a file open to everyone is refused.
#[cfg(unix)]
#[test]
fn a_program_anyone_could_have_replaced_is_not_started() {
    use std::os::unix::fs::PermissionsExt;
    let (_keep, dir) = scratch();
    let bin = dir.join("bin");
    fs::create_dir(&bin).unwrap();
    let shell = Path::new("/bin/sh").canonicalize().unwrap();
    fs::copy(&shell, bin.join("ffmpeg")).unwrap();
    let mode =
        |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    let script = format!("echo started > {}/started", dir.display());

    mode(&bin, 0o777);
    refused(
        &impostor(&bin, &script, &[]),
        "the directory can be written by every user",
        "directory",
    );
    mode(&bin, 0o755);
    mode(&bin.join("ffmpeg"), 0o757);
    refused(
        &impostor(&bin, &script, &[]),
        "the file can be written by every user",
        "file",
    );
    // A link in a private directory to a program in an open one.
    mode(&bin.join("ffmpeg"), 0o755);
    let open = dir.join("open");
    fs::create_dir(&open).unwrap();
    fs::rename(bin.join("ffmpeg"), open.join("ffmpeg")).unwrap();
    std::os::unix::fs::symlink(open.join("ffmpeg"), bin.join("ffmpeg")).unwrap();
    mode(&open, 0o777);
    refused(
        &impostor(&bin, &script, &[]),
        "the directory can be written by every user",
        "real directory",
    );
    // A relative directory of PATH is not searched at all.
    let out = Command::new(VIDEO)
        .args(["__jail", "ffmpeg", "--", "-c", &script])
        .env("PATH", "open")
        .current_dir(&dir)
        .output()
        .unwrap();
    refused(
        &out,
        "not in any absolute directory of PATH",
        "relative PATH",
    );
    assert!(!dir.join("started").exists());
}

/// The second reproduction of the fourth reading. A `sh` that its owner has
/// named `ffmpeg` (a copy, or a link named `ffprobe`) in a private directory
/// of PATH is started: nothing here can tell that it is not FFmpeg. It is
/// started in the box that the entry made, and that is all it gets.
#[cfg(unix)]
#[test]
#[ignore = "requires Linux 6.12 or newer with Landlock"]
fn a_program_passed_off_as_ffmpeg_is_still_in_the_box() {
    let (_keep, dir) = scratch();
    let (_keep_outside, outside) = scratch();
    fs::write(outside.join("secret"), "secret\n").unwrap();
    let bin = dir.join("bin");
    let out_dir = dir.join("out");
    fs::create_dir(&bin).unwrap();
    fs::create_dir(&out_dir).unwrap();
    let shell = Path::new("/bin/sh").canonicalize().unwrap();
    fs::copy(&shell, bin.join("ffmpeg")).unwrap();
    std::os::unix::fs::symlink(&shell, bin.join("ffprobe")).unwrap();
    std::os::unix::fs::symlink(&shell, bin.join("tesseract")).unwrap();
    let script = format!(
        "echo in; read a < {0}/secret; read b < /etc/passwd; echo x > {0}/new; echo x > {1}/beside; \
         echo \"read=$a$b preload=$LD_PRELOAD proof=$PROOF\"; echo kept > kept",
        outside.display(),
        dir.display()
    );
    let run = |program: &str, extra: &[&str]| {
        let mut args = vec![program];
        args.extend(extra);
        args.extend(["--", "-c", script.as_str()]);
        Command::new(VIDEO)
            .arg("__jail")
            .args(args)
            .env("PATH", &bin)
            .env("PROOF", "leaked")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    for (program, extra) in [
        ("ffmpeg", vec!["--write", out_dir.to_str().unwrap()]),
        ("ffmpeg", vec![]),
        ("ffprobe", vec![]),
        ("tesseract", vec![]),
    ] {
        let out = run(program, &extra);
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(
            said,
            "in\nread= preload= proof=\n",
            "{program}: {}",
            stderr(&out)
        );
        assert!(
            stderr(&out).matches("ermission denied").count() >= 4,
            "{program}: {}",
            stderr(&out)
        );
        assert!(!outside.join("new").exists() && !dir.join("beside").exists());
        // Only the call with an output directory could write, and only there.
        assert_eq!(
            out_dir.join("kept").is_file(),
            !extra.is_empty(),
            "{program}"
        );
        let _ = fs::remove_file(out_dir.join("kept"));
    }
    // Only ffmpeg is ever given a directory to write to.
    for program in ["ffprobe", "tesseract"] {
        let out = run(program, &["--write", out_dir.to_str().unwrap()]);
        refused(
            &out,
            "writes nothing and is given no output directory",
            program,
        );
        assert!(!out_dir.join("kept").exists());
    }
}

/// What a call may read is a regular file and what it may write to is a
/// directory: a directory named to be read would open everything in it.
#[test]
#[ignore = "requires ffmpeg and ffprobe on PATH"]
fn a_directory_is_not_accepted_where_a_file_is_read() {
    let (_keep, dir) = scratch();
    let here = dir.to_str().unwrap();
    fs::write(dir.join("file"), "x").unwrap();
    let file = dir.join("file");
    for path in ["/", "/etc", here] {
        let out = entry(&["ffmpeg", "--read", path, "--", "-version"]);
        refused(&out, "is not a regular file", path);
    }
    let out = entry(&[
        "ffmpeg",
        "--write",
        file.to_str().unwrap(),
        "--",
        "-version",
    ]);
    refused(&out, "is not a directory", "a file to write into");
    let out = entry(&["ffmpeg", "--read", "file", "--", "-version"]);
    refused(&out, "No such file", "a relative path");
}

/// A tripwire, not a proof: outside its tests, this crate builds a command
/// in one place, `src/jail.rs`, and there only the call of its own entry.
/// It reads the source as text, so an import under another name, or a
/// program started by some other means, would pass it; it is here to catch
/// the ordinary slip of a new `Command::new("ffmpeg")`.
#[test]
fn no_program_is_started_outside_the_choke_point() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut seen = 0;
    let mut built = Vec::new();
    // Every source file, in `src` and in the directories below it.
    let mut files = Vec::new();
    let mut pending = vec![src.clone()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    for path in files {
        let text = fs::read_to_string(&path).unwrap();
        let name = path
            .strip_prefix(&src)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        // What follows the first `#[cfg(test)]` of a file is its tests.
        let shipped = text.split("#[cfg(test)]").next().unwrap();
        for (n, line) in shipped.lines().enumerate() {
            let code = line.split("//").next().unwrap();
            for start in [
                "Command::new",
                "process::Command",
                "Command}",
                "Command,",
                ".exec(",
            ] {
                assert!(
                    !code.contains(start) || name == "jail.rs",
                    "src/{name}:{}: {start} outside src/jail.rs: {line}",
                    n + 1
                );
            }
            if code.contains("Command::new") {
                built.push(code.trim().to_owned());
            }
        }
        seen += 1;
    }
    assert!(seen >= 28, "only {seen} source files were read");
    assert_eq!(built, ["let mut command = Command::new(launcher);"]);
}

/// A second tripwire, as much a reading of text as the first: the five
/// walkthrough tools wait for a program only through the bounded runner.
/// Their modules name no other way to run a command, and the one function
/// they share with the older tools, `media::require_single_file`, uses it.
#[test]
fn the_walkthrough_tools_wait_for_a_program_only_within_bounds() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut seen = 0;
    for entry in fs::read_dir(src.join("explainer")).unwrap() {
        let path = entry.unwrap().path();
        let text = fs::read_to_string(&path).unwrap();
        let shipped = text.split("#[cfg(test)]").next().unwrap();
        for (n, line) in shipped.lines().enumerate() {
            let code = line.split("//").next().unwrap();
            for unbounded in [
                ".output()",
                ".spawn()",
                ".status()",
                "wait_with_output",
                "jail::output(",
                "crate::stitch",
                "decode_frames",
                "media::probe",
            ] {
                assert!(
                    !code.contains(unbounded),
                    "{}:{}: {unbounded}: {line}",
                    path.display(),
                    n + 1
                );
            }
        }
        // What a module takes from `media` is on its `media::{...}` line.
        for line in shipped.lines().filter(|line| line.contains("media::{")) {
            let taken = line.split('{').nth(1).unwrap().split('}').next().unwrap();
            for name in taken.split(',').map(str::trim).filter(|n| !n.is_empty()) {
                assert!(
                    ["SAFE_INPUT", "input_arg", "require_single_file"].contains(&name),
                    "{}: takes {name} from media",
                    path.display()
                );
            }
        }
        seen += 1;
    }
    assert!(seen >= 13, "only {seen} modules were read");
    let media = fs::read_to_string(src.join("media.rs")).unwrap();
    let from = media.find("pub fn require_single_file").unwrap();
    let body = &media[from..from + media[from..].find("\n}\n").unwrap()];
    assert!(body.contains("jail::run_within("), "{body}");
    assert!(body.contains("PROBE_SECONDS") && body.contains("STDOUT_MAX"));
    assert!(!body.contains(".output()") && !body.contains(".spawn()"));
}

/// With no ffmpeg on PATH, the tools that need it say so and stop.
#[test]
fn without_ffmpeg_the_media_tools_fail_plainly() {
    let (_keep, dir) = scratch();
    fs::write(dir.join("clip.mkv"), b"not media").unwrap();
    let empty = dir.join("bin");
    fs::create_dir(&empty).unwrap();
    let out = Command::new(VIDEO)
        .args(["guide-check", "clip.mkv", "45", "50", "25", "out.json"])
        .current_dir(&dir)
        .env("PATH", &empty)
        .env_remove("STRATUM_VIDEO_ROOT")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("ffprobe is not in any absolute directory of PATH"),
        "{}",
        stderr(&out)
    );
    assert!(!dir.join("out.json").exists());
}

#[test]
#[ignore = "requires Linux 6.12 or newer with Landlock, and ffmpeg and ffprobe on PATH"]
fn a_file_that_was_not_named_cannot_be_read() {
    let (_keep, dir) = scratch();
    let (named, other) = (dir.join("named.mkv"), dir.join("other.mkv"));
    clip(&named);
    clip(&other);
    let decode = |reads: &[&Path], input: &Path| {
        let mut command = boxed(reads, None);
        command
            .args(["-nostdin", "-v", "error", "-i"])
            .arg(input)
            .args(["-f", "null", "-"]);
        finish(&mut command)
    };
    // The neighbour of a named file, in the same directory, is out of reach.
    let out = decode(&[&named], &other);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("Permission denied"),
        "{}",
        stderr(&out)
    );
    // So is a directory listing, and so is a system file.
    for elsewhere in ["/etc/passwd", "/proc/self/environ"] {
        let out = decode(&[&named], Path::new(elsewhere));
        assert!(!out.status.success(), "{elsewhere}");
        assert!(
            stderr(&out).contains("Permission denied"),
            "{elsewhere}: {}",
            stderr(&out)
        );
    }
    let out = decode(&[&named], &named);
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
#[ignore = "requires Linux 6.12 or newer with Landlock, and ffmpeg and ffprobe on PATH"]
fn nothing_is_written_outside_the_output_directory() {
    let (_keep, dir) = scratch();
    let input = dir.join("in.mkv");
    clip(&input);
    let (out_dir, other) = (dir.join("out"), dir.join("other"));
    fs::create_dir(&out_dir).unwrap();
    fs::create_dir(&other).unwrap();
    let copy = |write_dir: Option<&Path>, dest: &Path| {
        let mut command = boxed(&[&input], write_dir);
        command
            .args(["-nostdin", "-v", "error", "-i"])
            .arg(&input)
            .args(["-c", "copy"])
            .arg(dest);
        finish(&mut command)
    };
    // Not beside the input, not in another directory, not over the input,
    // and nowhere at all when the call has no output directory.
    for (write_dir, dest) in [
        (Some(out_dir.as_path()), dir.join("beside.mkv")),
        (Some(out_dir.as_path()), other.join("x.mkv")),
        (None, out_dir.join("x.mkv")),
    ] {
        let out = copy(write_dir, &dest);
        assert!(!out.status.success(), "{}", dest.display());
        assert!(
            stderr(&out).contains("Permission denied"),
            "{}: {}",
            dest.display(),
            stderr(&out)
        );
        assert!(!dest.exists());
    }
    let before = fs::read(&input).unwrap();
    let mut over = boxed(&[&input], Some(&out_dir));
    over.args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc2=size=64x64:rate=25:duration=1")
        .args(["-c:v", "ffv1"])
        .arg(&input);
    let out = finish(&mut over);
    assert!(!out.status.success());
    assert_eq!(fs::read(&input).unwrap(), before);
    assert!(fs::read_dir(&other).unwrap().next().is_none());

    let out = copy(Some(&out_dir), &out_dir.join("x.mkv"));
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(out_dir.join("x.mkv").is_file());
}

#[test]
#[ignore = "requires Linux 6.12 or newer with Landlock, and ffmpeg and ffprobe on PATH"]
fn no_connection_is_opened() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!(
        "http://127.0.0.1:{}/x.mkv",
        listener.local_addr().unwrap().port()
    );
    // No protocol whitelist, no format whitelist: only the box is in the way.
    let args = [
        "-nostdin",
        "-v",
        "error",
        "-i",
        url.as_str(),
        "-f",
        "null",
        "-",
    ];
    let mut command = boxed(&[], None);
    command.args(args);
    let out = finish(&mut command);
    assert!(!out.status.success());
    match listener.accept() {
        Err(error) if error.kind() == ErrorKind::WouldBlock => {}
        other => panic!("a connection was opened: {other:?}"),
    }
    // The same call without the box does reach the listener.
    let mut child = Command::new("ffmpeg")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let started = Instant::now();
    let reached = loop {
        if listener.accept().is_ok() {
            break true;
        }
        if started.elapsed() > Duration::from_secs(10) {
            break false;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let _ = child.kill();
    let _ = child.wait();
    assert!(
        reached,
        "the control did not connect, so this test shows nothing"
    );
}

/// Whether some process has `fifo` open for reading, or is waiting to.
#[cfg(target_os = "linux")]
fn has_reader(fifo: &Path) -> bool {
    use std::os::unix::fs::OpenOptionsExt;
    const O_NONBLOCK: i32 = 0o4000;
    fs::OpenOptions::new()
        .write(true)
        .custom_flags(O_NONBLOCK)
        .open(fifo)
        .is_ok()
}

/// Whether FFmpeg, reading `list` as a list of files, opens `fifo`.
#[cfg(target_os = "linux")]
fn opens(mut command: Command, fifo: &Path) -> bool {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let started = Instant::now();
    let opened = loop {
        if has_reader(fifo) {
            break true;
        }
        if child.try_wait().unwrap().is_some() || started.elapsed() > Duration::from_secs(10) {
            break has_reader(fifo);
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let _ = child.kill();
    let _ = child.wait();
    opened
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires Linux 6.12 or newer with Landlock, and ffmpeg, ffprobe and mkfifo on PATH"]
fn a_list_that_names_an_outside_file_does_not_get_it_opened() {
    let (_keep, dir) = scratch();
    let (_keep_outside, outside) = scratch();
    let fifo = outside.join("x.mkv");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let concat = dir.join("list.ffconcat");
    fs::write(
        &concat,
        format!("ffconcat version 1.0\nfile '{}'\n", fifo.display()),
    )
    .unwrap();
    let playlist = dir.join("list.m3u8");
    fs::write(
        &playlist,
        format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\n{}\n#EXT-X-ENDLIST\n",
            fifo.display()
        ),
    )
    .unwrap();
    for list in [&concat, &playlist] {
        // Every option that would make FFmpeg willing to follow the list.
        let mut args = vec!["-nostdin", "-v", "error"];
        if list == &concat {
            args.extend(["-f", "concat", "-safe", "0"]);
        } else {
            args.extend(["-allowed_extensions", "ALL", "-extension_picky", "0"]);
        }
        let run = |command: &mut Command| {
            command
                .args(&args)
                .arg("-i")
                .arg(list)
                .args(["-f", "null", "-"]);
        };
        let mut confined = boxed(&[list], None);
        run(&mut confined);
        assert!(!opens(confined, &fifo), "{} in the box", list.display());
        let mut free = Command::new("ffmpeg");
        run(&mut free);
        assert!(
            opens(free, &fifo),
            "{}: the control did not open the file, so this test shows nothing",
            list.display()
        );
    }
}

#[test]
#[ignore = "requires Linux 6.12 or newer with Landlock, and ffmpeg and ffprobe on PATH"]
fn the_callers_environment_does_not_reach_ffmpeg() {
    let (_keep, dir) = scratch();
    let input = dir.join("in.mkv");
    clip(&input);
    let out_dir = dir.join("out");
    fs::create_dir(&out_dir).unwrap();
    let report = out_dir.join("report.log");
    let setting = format!("file={}:level=32", report.display());
    let args = ["-nostdin", "-v", "error", "-f", "null", "-"];
    // Even where it could write the report, it is never told to.
    let mut command = boxed(&[&input], Some(&out_dir));
    command
        .arg("-i")
        .arg(&input)
        .args(args)
        .env("FFREPORT", &setting);
    let out = finish(&mut command);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!report.exists());
    assert!(fs::read_dir(&out_dir).unwrap().next().is_none());
    // Without the box the same setting writes the report.
    let status = Command::new("ffmpeg")
        .arg("-i")
        .arg(&input)
        .args(args)
        .env("FFREPORT", &setting)
        .status()
        .unwrap();
    assert!(status.success());
    assert!(report.is_file(), "the control wrote no report");

    // And through a tool: a guide check run with FFREPORT in its environment
    // leaves no report, in the production or where the variable points.
    let (_keep_root, root) = scratch();
    let (_keep_outside, outside) = scratch();
    clip(&root.join("guide.mkv"));
    let out = Command::new(VIDEO)
        .args(["guide-check", "guide.mkv", "25", "25", "25", "guide.json"])
        .current_dir(&root)
        .env_remove("STRATUM_VIDEO_ROOT")
        .env("FFREPORT", format!("file={}/report.log", outside.display()))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(fs::read_dir(&outside).unwrap().next().is_none());
    let mut names: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["guide.json", "guide.mkv"]);
}

/// The box is made from the files that were checked: a path that has become
/// a link to another file is refused, and the program is not started.
#[cfg(unix)]
#[test]
#[ignore = "requires Linux 6.12 or newer with Landlock, and ffmpeg and ffprobe on PATH"]
fn a_path_swapped_for_a_link_is_not_put_in_the_box() {
    let (_keep, dir) = scratch();
    let (_keep_outside, outside) = scratch();
    let (input, secret) = (dir.join("in.mkv"), outside.join("secret.mkv"));
    clip(&input);
    clip(&secret);
    // The caller checks the path and builds the command; then the path is
    // swapped; then the command runs.
    let mut command = boxed(&[&input], None);
    command
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(&input)
        .args(["-f", "null", "-"]);
    fs::remove_file(&input).unwrap();
    std::os::unix::fs::symlink(&secret, &input).unwrap();
    let out = finish(&mut command);
    assert_eq!(out.status.code(), Some(126), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("is not the file that was checked"),
        "{}",
        stderr(&out)
    );
    // Built after the swap, the command is refused before anything runs.
    let refused = jail::confined(Path::new(VIDEO), Program::Ffmpeg, &[&input], None).unwrap_err();
    assert!(
        refused.to_string().contains("is not a real path"),
        "{refused}"
    );
}

/// A shell in the box, for what cannot be shown with FFmpeg.
#[cfg(feature = "open-jail")]
fn confined_shell(dir: &Path, script: &str) -> Output {
    let mut command = Command::new(VIDEO);
    command.args(["__jail", "--open"]);
    let mut seen = Vec::new();
    for dir in ["/usr", "/lib", "/lib64", "/bin", "/nix"] {
        if let Ok(real) = Path::new(dir).canonicalize()
            && !seen.contains(&real)
        {
            command.arg("--ro").arg(&real);
            seen.push(real);
        }
    }
    command
        .arg("--rw")
        .arg(dir)
        .arg("--cwd")
        .arg(dir)
        .args(["--", "/bin/sh", "-c", script])
        .env("CALLER_SECRET", "leaked")
        .env("FFREPORT", "file=report.log")
        .output()
        .unwrap()
}

#[cfg(feature = "open-jail")]
#[test]
#[ignore = "requires Linux 6.12 or newer with Landlock"]
fn only_named_variables_reach_the_program() {
    let (_keep, dir) = scratch();
    let out = confined_shell(&dir, "env | sort");
    assert!(out.status.success(), "{}", stderr(&out));
    let listed = String::from_utf8(out.stdout).unwrap();
    let names: Vec<&str> = listed
        .lines()
        .filter_map(|line| line.split('=').next())
        .filter(|name| {
            ![
                "PWD", "OLDPWD", "SHLVL", "_", "IFS", "OPTIND", "PS1", "PS2", "PS4",
            ]
            .contains(name)
        })
        .collect();
    for name in &names {
        assert!(
            ["PATH", "LANG", "TERM", "HOME"].contains(name),
            "{name} reached the program: {listed}"
        );
    }
    assert!(
        !listed.contains("leaked") && !listed.contains("report.log"),
        "{listed}"
    );
    assert!(
        listed.contains(&format!("HOME={}", dir.display())),
        "{listed}"
    );
}

#[cfg(feature = "open-jail")]
#[test]
#[ignore = "requires Linux 6.12 or newer with Landlock"]
fn a_program_in_the_box_reads_and_writes_only_what_it_was_given() {
    let (_keep, dir) = scratch();
    let (_keep_outside, outside) = scratch();
    fs::write(outside.join("secret"), "secret\n").unwrap();
    let script = format!(
        "cat {0}/secret; echo x > {0}/new; ls {0}; cat /etc/passwd; echo kept > kept; cat kept",
        outside.display()
    );
    let out = confined_shell(&dir, &script);
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(said, "kept\n", "{}", stderr(&out));
    assert!(
        stderr(&out).matches("ermission denied").count() >= 4,
        "{}",
        stderr(&out)
    );
    assert!(!outside.join("new").exists());
    assert_eq!(fs::read_to_string(dir.join("kept")).unwrap(), "kept\n");
}
