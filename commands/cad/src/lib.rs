//! Offline environment shared by the CAD toolchain builder and the member process.
use sha2::{Digest, Sha256};
use std::{path::Path, process::Command};

pub const LOCK: &str = include_str!("../wheels.lock.json");

pub fn generation() -> String {
    format!("{:x}", Sha256::digest(LOCK))
}

pub fn offline(cmd: &mut Command, wheels: &Path) {
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"UV_") || key.as_encoded_bytes().starts_with(b"CAD_")
        {
            cmd.env_remove(key);
        }
    }
    for key in [
        "DISPLAY",
        "XAUTHORITY",
        "WAYLAND_DISPLAY",
        "BROWSER",
        "PYTHONPATH",
        "PYTHONHOME",
        "VIRTUAL_ENV",
    ] {
        cmd.env_remove(key);
    }
    cmd.envs([
        ("UV_NO_CONFIG", "1"),
        ("UV_OFFLINE", "1"),
        ("UV_NO_INDEX", "1"),
        ("UV_PYTHON_DOWNLOADS", "never"),
        ("PIP_NO_INDEX", "1"),
        ("PYTHONNOUSERSITE", "1"),
        ("DO_NOT_TRACK", "1"),
        ("CAD_TELEMETRY", "0"),
        ("CAD_UPDATE_CHECK", "0"),
        ("CAD_INSTALL_CHANNEL", "stratum"),
        ("CAD_ENGINE_PORT", "0"),
    ])
    .env("UV_FIND_LINKS", wheels)
    .env("CAD_UPDATE_FIND_LINKS", wheels);
}
