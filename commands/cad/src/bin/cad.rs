//! Launch the local text-to-cad CLI using only the staged release.
use anyhow::{ensure, Result};
use std::{
    env, fs,
    os::unix::{fs::DirBuilderExt, process::CommandExt},
    path::PathBuf,
    process::Command,
};
use stratum_cad::{generation, offline};
use stratum_safe_io::{errln, outln};

fn allowed(args: &[String]) -> bool {
    if args.iter().any(|s| s == "mujoco-studio") {
        return false;
    }
    match args.first().map(String::as_str) {
        Some("doctor") => args.len() == 2 && args[1] == "--check",
        Some(
            "run" | "model" | "step" | "stl" | "xbf" | "dxf" | "urdf" | "srdf" | "mujoco"
            | "kicad_pcb" | "kicad_sch" | "status" | "stop" | "delete" | "--help" | "--version"
            | "help",
        ) => true,
        _ => false,
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let exe = env::current_exe()?;
    let prefix = exe.parent().and_then(|p| p.parent()).unwrap();
    let id = generation();
    ensure!(
        fs::read_to_string(prefix.join("generation"))? == id,
        "inconsistent CAD installation"
    );
    let base = env::var_os("STRATUM_CAD_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/cache/cad"));
    ensure!(base.is_absolute(), "CAD cache must be absolute");
    let cache = base.join(&id[..16]);
    if args == ["stratum-info"] {
        outln!("Offline CAD {id} cache {}", cache.display())?;
        return Ok(());
    }
    ensure!(allowed(&args),"use cad --help for modelling commands or cad doctor --check. Management and updates are disabled");
    let mut cmd = Command::new(prefix.join("server/bin/cad"));
    offline(&mut cmd, &prefix.join("wheels"));
    for (var, leaf) in [
        ("CAD_STATE_DIR", "state"),
        ("CAD_CACHE_DIR", "cache"),
        ("CAD_ENGINE_DIR", "engine"),
        ("UV_CACHE_DIR", "uv"),
    ] {
        let path = cache.join(leaf);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)?;
        cmd.env(var, path);
    }
    cmd.env(
        "UV_PYTHON",
        prefix.join("server/bin/python").canonicalize()?,
    )
    .args(&args);
    // Solves use the request display. Ordinary snapshots have their own engine display.
    if args.get(1).is_some_and(|s| s == "solve")
        && args
            .iter()
            .any(|s| s == "--study" || s.starts_with("--study="))
    {
        match display() {
            Ok((_guard, name)) => {
                let status = cmd.env("DISPLAY", name).status()?;
                ensure!(status.success(), "CAD solver exited with {status}");
                return Ok(());
            }
            Err(err) => {
                errln!("cad: virtual display unavailable ({err}), requesting numerical results")
            }
        }
    }
    Err(cmd.exec().into())
}

struct Display(std::process::Child);
impl Drop for Display {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn display() -> Result<(Display, String)> {
    use std::io::{BufRead, BufReader};
    let mut child = Display(
        Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                "1600x1200x24",
                "-nolisten",
                "tcp",
                "-noreset",
            ])
            .stdout(std::process::Stdio::piped())
            .spawn()?,
    );
    let mut line = String::new();
    BufReader::new(child.0.stdout.take().unwrap()).read_line(&mut line)?;
    let number = line.trim().parse::<u32>()?;
    Ok((child, format!(":{number}")))
}

#[test]
fn management_is_not_exposed() {
    for line in [
        "update",
        "telemetry on",
        "doctor",
        "doctor --check --repair",
        "plugin add",
        "setup",
        "--json setup",
        "uninstall",
        "run mujoco-studio",
    ] {
        assert!(!allowed(
            &line
                .split_whitespace()
                .map(String::from)
                .collect::<Vec<_>>()
        ));
    }
    assert!(allowed(&["doctor".into(), "--check".into()]));
}
