//! Run on an isolated Linux workspace with the staged toolchain.
use std::{env, fs, path::PathBuf, process::Command};

struct Session(PathBuf);
impl Session {
    fn cmd(&self) -> Command {
        let mut cad = Command::new("stratum-cad");
        cad.current_dir(&self.0)
            .env("STRATUM_CAD_CACHE", self.0.join("cache"));
        cad
    }
    fn run(&self, args: &[&str]) {
        let out = self.cmd().args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.cmd().arg("stop").output();
    }
}

#[test]
#[ignore = "requires the offline CAD image, Mesa and Xvfb"]
fn exercise_staged_engine() {
    let dir = PathBuf::from(
        env::var_os("CAD_TEST_OUTPUT")
            .expect("set CAD_TEST_OUTPUT to an unused absolute directory"),
    );
    assert!(dir.is_absolute());
    fs::create_dir(&dir).unwrap();
    for entry in fs::read_dir("tests/fixtures").unwrap() {
        let file = entry.unwrap();
        fs::copy(file.path(), dir.join(file.file_name())).unwrap();
    }
    let session = Session(dir.clone());
    session.run(&["stratum-info"]);
    session.run(&["run", "plate.py"]);
    session.run(&["step", "snapshot", "plate.step", "preview.png"]);
    session.run(&["run", "drawing.py"]);
    session.run(&[
        "step",
        "solve",
        "plate.step",
        "--study",
        "study.json",
        "--out",
        "solution",
        "--json",
    ]);
    let data: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("solution/result.json")).unwrap()).unwrap();
    assert_eq!(data["ok"], true);
    assert!(
        data["measurements"]["max_displacement_mm"]
            .as_f64()
            .unwrap()
            > 0.
    );
    session.run(&["kicad_pcb", "drc", "outline.kicad_pcb"]);
    session.run(&["mujoco", "check", "scene.xml"]);
    session.run(&["run", "render.py"]);
    for (name, magic) in [
        ("plate.pdf", "%PDF"),
        ("scene.glb", "glTF"),
        ("plate.step", "ISO-10303"),
        ("solution/result.glb", "glTF"),
        ("solution/result.vtu", "<"),
        ("plate.stl", ""),
    ] {
        let bytes = fs::read(dir.join(name)).unwrap();
        assert!(
            bytes.len() > 256 && bytes.starts_with(magic.as_bytes()),
            "{name}"
        );
    }
    for name in [
        "preview.png",
        "hero.png",
        "solution/stress.png",
        "solution/displacement.png",
    ] {
        let bytes = fs::read(dir.join(name)).unwrap();
        assert!(
            bytes.len() > 500 && bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            "{name}"
        );
    }
}
