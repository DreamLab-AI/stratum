//! Shared helpers for the integration tests.
#![allow(dead_code)]

use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
};

/// The request used throughout: its key is pinned in `compat.rs`.
pub const REQUEST: [&str; 6] = ["--provider", "pocket", "--model", "m", "--text", "hi"];
/// The key of [`REQUEST`], as printed by generation-cache 0.1.0.
pub const KEY: &str = "4904c336ff1f57fc863c82a66db1b852783857656257c5c8d76e4e87c1319b42";

/// A fresh directory holding `root/` (with `out.wav`) and `outside/`, removed on drop.
pub struct Scratch {
    base: PathBuf,
    pub root: PathBuf,
    pub outside: PathBuf,
}

impl Scratch {
    pub fn new(tag: &str) -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "gc-it-{tag}-{}-{nonce}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let base_made = {
            fs::create_dir_all(&base).unwrap();
            fs::canonicalize(&base).unwrap()
        };
        let (root, outside) = (base_made.join("root"), base_made.join("outside"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(root.join("out.wav"), b"RIFF").unwrap();
        Self {
            base: base_made,
            root,
            outside,
        }
    }

    /// Run the binary with `--root <root>` and `args`.
    pub fn run<S: AsRef<OsStr>>(&self, args: &[S]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_generation-cache"))
            .arg("--root")
            .arg(&self.root)
            .args(args)
            .env_remove("GENERATION_ROOT")
            .output()
            .unwrap()
    }

    /// Run `verb` for [`REQUEST`] with `extra` arguments.
    pub fn verb(&self, verb: &str, extra: &[&str]) -> Output {
        let mut args = vec![verb];
        args.extend(REQUEST);
        args.extend(extra);
        self.run(&args)
    }

    /// The bucket directory of [`KEY`].
    pub fn bucket(&self) -> PathBuf {
        self.root.join("cache/generation").join(&KEY[..2])
    }

    /// The entry directory of [`KEY`].
    pub fn entry(&self) -> PathBuf {
        self.bucket().join(KEY)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

pub fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

pub fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Every path below `dir`, relative to it, sorted.
pub fn listing(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            out.push(
                path.strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
            if path.symlink_metadata().unwrap().is_dir() {
                walk(base, &path, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// Copy the directory tree `from` to `to`.
pub fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// A well-formed receipt line, as generation-cache 0.1.0 wrote it.
pub const LEDGER_LINE: &str = r#"{"request_sha256":"abababababababababababababababababababababababababababababababab","provider":"fal","model":"m","tier":"cloud","cache":"miss","cost_usd":0.5,"gpu_seconds":null,"output_sha256":null,"data_classes":[]}"#;
