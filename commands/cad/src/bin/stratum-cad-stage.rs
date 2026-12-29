//! Assemble a fresh immutable prefix on the image builder. Never run in a member workspace.
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{env, fs, io, path::Path, process::Command};
use stratum_cad::{generation, offline, LOCK};

#[derive(Deserialize)]
struct Lock {
    release: String,
    python: String,
    wheels: Vec<Wheel>,
}
#[derive(Deserialize)]
struct Wheel {
    file: String,
    size: u64,
    sha256: String,
    url: String,
}

fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd.status().with_context(|| format!("{cmd:?}"))?;
    ensure!(
        status.success(),
        "{} failed: {status}",
        cmd.get_program().to_string_lossy()
    );
    Ok(())
}

fn verify(path: &Path, wheel: &Wheel) -> Result<()> {
    let mut file = fs::File::open(path)?;
    ensure!(
        file.metadata()?.len() == wheel.size,
        "wrong size for {}",
        wheel.file
    );
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    ensure!(
        format!("{:x}", hash.finalize()) == wheel.sha256,
        "bad digest for {}",
        wheel.file
    );
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    ensure!(
        args.len() == 3,
        "usage: stratum-cad-stage NEW_ABSOLUTE_PREFIX PYTHON3.13 WHEEL_DIRECTORY|--fetch"
    );
    let root = Path::new(&args[0]);
    let py = Path::new(&args[1]).canonicalize()?;
    let lock: Lock = serde_json::from_str(LOCK)?;
    ensure!(
        root.is_absolute(),
        "supply the final absolute installation path"
    );
    let version = Command::new(&py)
        .args(["-I", "-c", "import sys;print('%d.%d'%sys.version_info[:2])"])
        .output()?;
    ensure!(
        version.status.success() && String::from_utf8(version.stdout)?.trim() == lock.python,
        "requires Python {}",
        lock.python
    );
    fs::create_dir(root)?;
    let wheels = root.join("wheels");
    fs::create_dir(&wheels)?;
    for wheel in &lock.wheels {
        ensure!(
            wheel.file.ends_with(".whl")
                && !wheel.file.contains('/')
                && wheel
                    .url
                    .starts_with("https://files.pythonhosted.org/packages/"),
            "invalid wheel record"
        );
        let out = wheels.join(&wheel.file);
        if args[2] == "--fetch" {
            run(Command::new("curl")
                .args([
                    "-q",
                    "--fail",
                    "--silent",
                    "--show-error",
                    "--max-time",
                    "900",
                    "--output",
                ])
                .arg(&out)
                .arg(&wheel.url))?;
        } else {
            stratum_safe_io::open(Path::new(&args[2]).join(&wheel.file))
                .and_then(|mut given| io::copy(&mut given, &mut fs::File::create(&out)?))
                .with_context(|| wheel.file.clone())?;
        }
        verify(&out, wheel)?;
    }
    let venv = root.join("server");
    let uv = |args: &[&str]| {
        let mut cmd = Command::new("uv");
        offline(&mut cmd, &wheels);
        cmd.args(args);
        cmd
    };
    run(uv(&["venv", "--no-project", "--python"]).arg(py).arg(&venv))?;
    run(uv(&["pip", "install", "--link-mode", "copy", "--python"])
        .arg(venv.join("bin/python"))
        .arg(format!("cad-server=={}", lock.release)))?;
    fs::write(root.join("generation"), generation())?;
    fs::create_dir(root.join("bin"))?;
    fs::copy(
        env::current_exe()?.with_file_name("cad"),
        root.join("bin/cad"),
    )?;
    fs::hard_link(root.join("bin/cad"), root.join("bin/stratum-cad"))?;
    Ok(())
}

#[test]
fn rejects_corrupt_wheels_even_at_original_size() {
    let path = env::current_exe().unwrap();
    let fake = Wheel {
        file: "test.whl".into(),
        size: path.metadata().unwrap().len(),
        sha256: "00".repeat(32),
        url: String::new(),
    };
    assert!(verify(&path, &fake)
        .unwrap_err()
        .to_string()
        .contains("bad digest"));
}
