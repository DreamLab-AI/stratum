//! Tests that drive the real engines are ignored by default: run them with
//! `cargo test --locked -- --include-ignored` on Linux 6.12 or newer with the
//! pinned `sculta` on PATH and `STRATUM_BOB` naming the pinned Bob. Bob is
//! never looked for on PATH.
//!
//! Tests that probe the sandbox with a shell need the `open-jail` feature,
//! because an installed build starts nothing but the pinned Bob:
//! `cargo test --locked --features open-jail -- --include-ignored`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const RENDER: &str = env!("CARGO_BIN_EXE_stratum-shape-render");

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../skills/shapes/sculta/examples")
        .join(name)
}

fn render(args: &[&str], dir: &Path) -> Output {
    Command::new(RENDER)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn the_skill_examples_are_present() {
    for name in ["bracket.sculta", "bracket.scene"] {
        assert!(example(name).is_file(), "{name} is missing");
    }
}

#[test]
fn a_missing_script_and_a_bad_output_name_are_refused_before_any_engine_runs() {
    let dir = tempfile::tempdir().unwrap();
    let missing = render(&["absent.sculta", "out.png"], dir.path());
    assert_eq!(missing.status.code(), Some(1));
    assert!(text(&missing.stderr).contains("no such script"));
    let script = example("bracket.sculta");
    let bad = render(&[script.to_str().unwrap(), "out.jpg"], dir.path());
    assert_eq!(bad.status.code(), Some(1));
    assert!(text(&bad.stderr).contains(".png, .gif or .y4m"));
}

#[test]
fn a_binary_with_another_digest_is_not_run() {
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("bob");
    std::fs::write(&fake, "#!/bin/sh\ntouch ran\n").unwrap();
    let script = example("bracket.sculta");
    let out = Command::new(RENDER)
        .args([script.to_str().unwrap(), "out.png"])
        .env("STRATUM_BOB", &fake)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("Refusing to run it"));
    assert!(!dir.path().join("ran").exists());
}

#[test]
fn the_sandbox_entry_starts_nothing_but_the_pinned_binary() {
    if cfg!(feature = "open-jail") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(RENDER)
        .args(["__jail", "--rw", dir.path().to_str().unwrap(), "--"])
        .args(["/bin/sh", "-c", "touch ran"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(126));
    assert!(text(&out.stderr).contains("only the pinned Bob binary"));
    assert!(!dir.path().join("ran").exists());
}

#[cfg(feature = "open-jail")]
fn confined_shell(dir: &Path, script: &str) -> Output {
    let mut command = Command::new(RENDER);
    command.arg("__jail");
    for dir in ["/usr", "/lib", "/lib64", "/bin", "/nix"] {
        if Path::new(dir).is_dir() {
            command.args(["--ro", dir]);
        }
    }
    command
        .args(["--rw", dir.to_str().unwrap()])
        .args(["--cwd", dir.to_str().unwrap()])
        .args(["--", "/bin/sh", "-c", script])
        .output()
        .unwrap()
}

#[cfg(feature = "open-jail")]
#[test]
#[ignore = "requires Linux 6.12 or newer with Landlock"]
fn the_sandbox_refuses_other_files_and_signals() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret"), "secret").unwrap();
    let script = format!(
        "echo inside; cat {0}/secret; echo x > {0}/escape; echo y > kept; kill -0 $PPID",
        outside.path().display()
    );
    let out = confined_shell(dir.path(), &script);
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert_eq!(stdout, "inside\n", "{stderr}");
    assert!(stderr.matches("ermi").count() >= 3, "{stderr}");
    assert!(dir.path().join("kept").is_file());
    assert!(!outside.path().join("escape").exists());
}

#[cfg(feature = "open-jail")]
#[test]
#[ignore = "requires Linux 6.12 or newer with Landlock"]
fn the_sandbox_refuses_changes_to_mode_and_times_everywhere() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("private");
    std::fs::write(&target, "x").unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
    let before = std::fs::metadata(&target).unwrap().modified().unwrap();
    let script = format!(
        "chmod 644 {0}; touch -d '2001-01-01' {0}; echo y > own; chmod 600 own",
        target.display()
    );
    let out = confined_shell(dir.path(), &script);
    let after = std::fs::metadata(&target).unwrap();
    assert_eq!(
        after.permissions().mode() & 0o777,
        0o600,
        "{}",
        text(&out.stderr)
    );
    assert_eq!(after.modified().unwrap(), before);
    assert!(text(&out.stderr).matches("not permitted").count() >= 2);
}

#[cfg(feature = "open-jail")]
#[test]
#[ignore = "requires Linux 6.12 or newer with Landlock"]
fn the_sandbox_starts_nothing_when_a_path_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(RENDER)
        .args([
            "__jail",
            "--ro",
            "/definitely/absent",
            "--",
            "/bin/sh",
            "-c",
        ])
        .arg("touch ran")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(126));
    assert!(!dir.path().join("ran").exists());
}

#[test]
#[ignore = "requires sculta on PATH, STRATUM_BOB naming the pinned Bob, and Linux 6.12 or newer"]
fn the_example_renders_with_its_scene_file() {
    let dir = tempfile::tempdir().unwrap();
    let out = render(
        &[
            example("bracket.sculta").to_str().unwrap(),
            "shot.png",
            "--scene-file",
            example("bracket.scene").to_str().unwrap(),
            "--size",
            "320x180",
            "--spp",
            "8",
        ],
        dir.path(),
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let png = std::fs::read(dir.path().join("shot.png")).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(
        left,
        ["shot.png"],
        "only the picture is written beside the caller's files"
    );
}

#[test]
#[ignore = "requires sculta on PATH, STRATUM_BOB naming the pinned Bob, and Linux 6.12 or newer"]
fn a_scene_file_that_changes_the_shape_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let scene = dir.path().join("grow.scene");
    std::fs::write(&scene, "bracket = bracket | scale(1.5, 1, 1)\n").unwrap();
    let out = render(
        &[
            example("bracket.sculta").to_str().unwrap(),
            "shot.png",
            "--scene-file",
            scene.to_str().unwrap(),
        ],
        dir.path(),
    );
    assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
    assert!(!dir.path().join("shot.png").exists());
}

#[test]
#[ignore = "requires sculta on PATH, STRATUM_BOB naming the pinned Bob, and Linux 6.12 or newer"]
fn a_script_bob_cannot_build_exits_two() {
    let dir = tempfile::tempdir().unwrap();
    let scene = dir.path().join("broken.scene");
    std::fs::write(&scene, "camera(\n").unwrap();
    let out = render(
        &[
            example("bracket.sculta").to_str().unwrap(),
            "shot.png",
            "--scene-file",
            scene.to_str().unwrap(),
        ],
        dir.path(),
    );
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert!(text(&out.stderr).contains("sculta render"));
}

#[test]
#[ignore = "requires sculta on PATH, STRATUM_BOB naming the pinned Bob, and Linux 6.12 or newer"]
fn a_scene_file_that_adds_a_part_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let scene = dir.path().join("extra.scene");
    std::fs::write(&scene, "extra = box(200, 200, 200)\n").unwrap();
    let out = render(
        &[
            example("bracket.sculta").to_str().unwrap(),
            "shot.png",
            "--scene-file",
            scene.to_str().unwrap(),
        ],
        dir.path(),
    );
    assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
    assert!(text(&out.stderr).contains("extra: Bob built this part and Sculta did not"));
    assert!(!dir.path().join("shot.png").exists());
}

#[test]
#[ignore = "requires sculta on PATH, STRATUM_BOB naming the pinned Bob, and Linux 6.12 or newer"]
fn a_symlink_at_the_output_path_is_replaced_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let victim = dir.path().join("victim.txt");
    std::fs::write(&victim, "keep me").unwrap();
    std::os::unix::fs::symlink(&victim, dir.path().join("shot.png")).unwrap();
    let out = render(
        &[
            example("bracket.sculta").to_str().unwrap(),
            "shot.png",
            "--size",
            "320x180",
            "--spp",
            "8",
        ],
        dir.path(),
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me");
    let meta = std::fs::symlink_metadata(dir.path().join("shot.png")).unwrap();
    assert!(meta.file_type().is_file());
}

#[test]
fn bob_on_path_alone_is_not_used() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("bob");
    std::fs::write(&fake, "#!/bin/sh\ntouch ran\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = Command::new(RENDER)
        .args([
            example("bracket.sculta").to_str().unwrap(),
            "shot.png",
            "--no-compare",
        ])
        .env_remove("STRATUM_BOB")
        .env("PATH", dir.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("Bob is not installed"),
        "{}",
        text(&out.stderr)
    );
    assert!(!dir.path().join("ran").exists());
}

#[test]
fn frames_need_an_animated_output() {
    let dir = tempfile::tempdir().unwrap();
    let out = render(
        &[
            example("bracket.sculta").to_str().unwrap(),
            "shot.png",
            "--frames",
            "3",
        ],
        dir.path(),
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("--frames and --fps need a .gif or .y4m output"));
}

#[test]
#[ignore = "requires sculta on PATH, STRATUM_BOB naming the pinned Bob, and Linux 6.12 or newer"]
fn the_reference_is_read_from_bob_inside_the_sandbox() {
    let dir = tempfile::tempdir().unwrap();
    let out = render(&["--bob-reference"], dir.path());
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("camera"));
    let topic = render(&["--bob-reference", "scene"], dir.path());
    assert!(topic.status.success(), "{}", text(&topic.stderr));
    assert!(!text(&topic.stdout).is_empty());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn a_usage_error_exits_one_not_two() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &[][..],
        &["only-one-argument"][..],
        &["--bob-reference", "nonsense"][..],
    ] {
        let out = render(args, dir.path());
        assert_eq!(out.status.code(), Some(1), "{args:?}");
    }
    assert!(render(&["--help"], dir.path()).status.success());
}
