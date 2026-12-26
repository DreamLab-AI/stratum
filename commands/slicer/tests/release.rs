//! Golden path and refusal checks using an installed OrcaSlicer and matching release profiles.
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn read(path: impl AsRef<Path>) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
#[ignore = "requires OrcaSlicer 2.5.4 and ORCA_PROFILES pointing to its complete source profile tree"]
fn native_parity_and_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let profiles = PathBuf::from(std::env::var_os("ORCA_PROFILES").unwrap())
        .canonicalize()
        .unwrap();
    let path = profiles.join("Prusa");
    let plate = Path::new("tests/plate.stl").canonicalize().unwrap();
    let native = root.join("reference");
    fs::create_dir_all(native.join("data/system")).unwrap();
    let status = Command::new("orca-slicer")
        .current_dir(&native)
        .env("HOME", &native)
        .env("XDG_RUNTIME_DIR", root)
        .env_remove("DISPLAY")
        .arg(&plate)
        .arg("--datadir")
        .arg(native.join("data"))
        .arg("--load-settings")
        .arg(format!(
            "{0}/process/0.20mm SPEED @MK4S 0.4.json;{0}/machine/Prusa MK4S 0.4 nozzle.json",
            path.display()
        ))
        .arg("--load-filaments")
        .arg(path.join("filament/Generic PLA @Prusa MK4S.json"))
        .arg("--outputdir")
        .arg(&native)
        .args(["--export-settings", "settings.json"])
        .status()
        .unwrap();
    assert!(status.success());
    let invoke = |process: &str, out: &str, model: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-slice"));
        command
            .current_dir(root)
            .env("ORCA_PROFILES", &profiles)
            .args([
                "--printer",
                "Prusa MK4S 0.4 nozzle",
                "--process",
                process,
                "--filament",
                "Generic PLA @Prusa MK4S",
                "--out",
                out,
            ]);
        if model {
            command.arg("--model").arg(&plate);
        }
        command.output().unwrap()
    };
    let process = "0.20mm SPEED @MK4S 0.4";
    let job = invoke(process, "job", true);
    assert!(
        job.status.success(),
        "{}",
        String::from_utf8_lossy(&job.stderr)
    );
    let settings = read(root.join("job/settings.json"));
    assert_eq!(settings, read(native.join("settings.json")));
    let code = fs::read_to_string(root.join("job/plate_1.gcode")).unwrap();
    assert!(code.contains("total layer number: 30"));
    assert!(!invoke(process, "job", false).status.success());
    assert_eq!(
        fs::read_to_string(root.join("job/plate_1.gcode")).unwrap(),
        code
    );
    let bad = invoke("0.15mm STRUCTURAL @MK4S 0.6", "invalid", true);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("compatible"));
    assert!(!root.join("invalid").exists());
    fs::write(root.join("private.json"),json!({"name":"Private test","type":"process","version":"02.04.00.24","from":"User","inherits":process,"wall_loops":"3"}).to_string()).unwrap();
    let custom = invoke("private.json", "custom", false);
    assert!(
        custom.status.success(),
        "{}",
        String::from_utf8_lossy(&custom.stderr)
    );
    assert_eq!(read(root.join("custom/settings.json"))["wall_loops"], "3");
    assert!(!root.join("custom/model.gcode.3mf").exists());
}
