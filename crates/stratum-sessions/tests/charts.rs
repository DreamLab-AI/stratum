//! Run the real tab declarations against both supported image layouts.
#[test]
fn charts_launch_on_both_image_layouts_even_when_the_first_binary_is_broken() {
    use std::os::unix::fs::PermissionsExt;
    let document: toml::Value =
        toml::from_str(include_str!("../../../deploy/workspace/sessions.toml")).expect("valid");
    let tabs = document["sessions"]["tabs"].as_array().expect("tabs");
    let dir = tempfile::tempdir().expect("directory");
    let install = |name: &str, body: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("stub");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).expect("mode");
    };
    install("workhorse", "echo workhorse \"$@\"");
    for (layout, expected) in [("exit 1", "workhorse"), ("echo harness \"$@\"", "harness")] {
        install("harness", layout);
        for (slug, args) in [
            ("system", ""),
            ("activity", " --activity"),
            ("federation", " --federation ."),
        ] {
            let tab = tabs
                .iter()
                .find(|t| t["slug"].as_str() == Some(slug))
                .expect("monitoring tab");
            let script = tab["command"][2]
                .as_str()
                .expect("command")
                .replace("/usr/local/bin/systemscape", "./harness")
                .replace("/opt/stratum/bin/systemscape", "./workhorse")
                .replace("/run/telemetry", ".");
            if slug == "federation" {
                assert!(
                    script.contains("export SYSTEMSCAPE_FEDERATION_VIEW=3d"),
                    "request the 3D chart"
                );
            }
            let out = std::process::Command::new("timeout")
                .args(["5", "bash", "-c", &script])
                .current_dir(dir.path())
                .output()
                .expect("run chart launcher");
            assert!(out.status.success(), "{slug} failed");
            assert_eq!(
                String::from_utf8_lossy(&out.stdout).trim(),
                format!("{expected}{args}"),
                "wrong {slug} launch"
            );
        }
    }
}
