//! Render a Sculta model with Bob, sandboxed, and only when both engines build
//! the same shape.
//!
//! Sculta is the modelling engine. Bob reads the same script language and adds
//! a path tracer. Bob is distributed as a binary that this project cannot
//! rebuild from source, so it is never run directly: [`jail`] removes its
//! network and limits its files, and [`differences`] compares what it built
//! with what Sculta built before a picture is written.

/// The sandbox Bob runs in: the shared `stratum-sandbox` package.
pub use stratum_sandbox as jail;

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use wait_timeout::ChildExt;

/// The upstream versions this package was checked against.
pub const PINS: &str = include_str!("../pins.toml");

/// Largest relative difference in volume, and in any bounding-box coordinate
/// as a fraction of the model's largest side, that still counts as the same
/// shape.
pub const TOLERANCE: f64 = 0.01;

#[derive(Debug, Deserialize)]
pub struct Pins {
    pub sculta: Source,
    pub bob: Bob,
}

#[derive(Debug, Deserialize)]
pub struct Source {
    pub repository: String,
    pub version: String,
    pub commit: String,
    pub licence: String,
}

#[derive(Debug, Deserialize)]
pub struct Bob {
    pub repository: String,
    pub version: String,
    pub commit: String,
    pub licence: String,
    pub asset: String,
    pub sha256: String,
}

pub fn pins() -> Pins {
    toml::from_str(PINS).expect("pins.toml is checked by the tests")
}

/// Find `name` on `PATH`, or take the path in the environment variable `var`.
pub fn locate(var: &str, name: &str) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(var).filter(|v| !v.is_empty()) {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file =
        std::fs::File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// What a child process printed and how it ended.
pub struct Output {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Run a command to completion, or kill it after `timeout`.
pub fn run(mut command: Command, timeout: Duration) -> Result<Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("cannot start {:?}", command.get_program()))?;
    let mut out = child.stdout.take().expect("piped");
    let mut err = child.stderr.take().expect("piped");
    let out_reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = out.read_to_end(&mut text);
        text
    });
    let err_reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = err.read_to_end(&mut text);
        text
    });
    let status = match child.wait_timeout(timeout)? {
        Some(status) => status,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            bail!("timed out after {} s", timeout.as_secs());
        }
    };
    let stdout = out_reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    Ok(Output {
        success: status.success(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

/// The `parts` object of an engine's JSON report, or the engine's own message
/// when it did not build the script.
pub fn parts(output: &Output) -> std::result::Result<Map<String, Value>, String> {
    let tail = |text: &str| {
        let text = text.trim();
        let start = text
            .char_indices()
            .rev()
            .nth(499)
            .map(|(i, _)| i)
            .unwrap_or(0);
        text[start..].to_string()
    };
    let report: Value = match serde_json::from_str(&output.stdout) {
        Ok(report) => report,
        Err(_) => {
            let text = if output.stderr.trim().is_empty() {
                &output.stdout
            } else {
                &output.stderr
            };
            return Err(tail(text));
        }
    };
    if report.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(match report.get("error") {
            Some(Value::String(message)) => message.clone(),
            Some(other) => tail(&other.to_string()),
            None => tail(&report.to_string()),
        });
    }
    match report.get("parts") {
        Some(Value::Object(parts)) => Ok(parts.clone()),
        _ => Err("the report has no parts".to_string()),
    }
}

fn number(part: &Value, key: &str) -> Option<f64> {
    part.get(key).and_then(Value::as_f64)
}

fn corner(part: &Value, key: &str) -> Option<[f64; 3]> {
    let values = part.get(key)?.as_array()?;
    if values.len() != 3 {
        return None;
    }
    Some([
        values[0].as_f64()?,
        values[1].as_f64()?,
        values[2].as_f64()?,
    ])
}

/// One line for every part that only one engine built, or that the two built
/// differently. Empty when the two agree on every named part.
///
/// A part agrees when both engines report the same closed state, the same
/// number of holes and pieces, a volume within [`TOLERANCE`] and a bounding
/// box whose corners differ by less than [`TOLERANCE`] of its largest side.
pub fn differences(sculta: &Map<String, Value>, bob: &Map<String, Value>) -> Vec<String> {
    let mut found = Vec::new();
    if sculta.is_empty() {
        found.push("Sculta built no named part, so there is nothing to compare".to_string());
    }
    for name in bob.keys().filter(|name| !sculta.contains_key(*name)) {
        found.push(format!("{name}: Bob built this part and Sculta did not"));
    }
    for (name, ours) in sculta {
        let Some(theirs) = bob.get(name) else {
            found.push(format!("{name}: Bob did not build this part"));
            continue;
        };
        let mut reasons = Vec::new();
        for key in ["watertight", "genus", "components"] {
            match (ours.get(key), theirs.get(key)) {
                (Some(a), Some(b)) if a == b => {}
                (Some(a), Some(b)) => {
                    reasons.push(format!("{key} is {a} in Sculta and {b} in Bob"));
                }
                _ => reasons.push(format!("{key} is not reported by both engines")),
            }
        }
        match (number(ours, "volume"), number(theirs, "volume")) {
            (Some(a), Some(b)) => {
                if (a - b).abs() > TOLERANCE * a.abs().max(1e-12) {
                    reasons.push(format!("volume is {a:.6} in Sculta and {b:.6} in Bob"));
                }
            }
            _ => reasons.push("volume is not reported by both engines".to_string()),
        }
        let boxes = (
            corner(ours, "bbox_min"),
            corner(ours, "bbox_max"),
            corner(theirs, "bbox_min"),
            corner(theirs, "bbox_max"),
        );
        match boxes {
            (Some(a_min), Some(a_max), Some(b_min), Some(b_max)) => {
                let side = (0..3)
                    .map(|i| (a_max[i] - a_min[i]).abs())
                    .fold(0.0_f64, f64::max);
                let limit = TOLERANCE * side.max(1e-12);
                let moved = (0..3).any(|i| {
                    (a_min[i] - b_min[i]).abs() > limit || (a_max[i] - b_max[i]).abs() > limit
                });
                if moved {
                    reasons.push(format!(
                        "bounds are {a_min:?}..{a_max:?} in Sculta and {b_min:?}..{b_max:?} in Bob"
                    ));
                }
            }
            _ => reasons.push("bounds are not reported by both engines".to_string()),
        }
        if !reasons.is_empty() {
            found.push(format!("{name}: {}", reasons.join("; ")));
        }
    }
    found
}

/// Parse `WIDTHxHEIGHT`, each from 16 to 8192 pixels.
pub fn size(text: &str) -> Result<(u32, u32)> {
    let (w, h) = text
        .split_once('x')
        .ok_or_else(|| anyhow!("size must be WIDTHxHEIGHT, for example 1280x720"))?;
    let (w, h): (u32, u32) = (
        w.parse().context("size width is not a number")?,
        h.parse().context("size height is not a number")?,
    );
    if !(16..=8192).contains(&w) || !(16..=8192).contains(&h) {
        bail!("size must be between 16 and 8192 pixels each way");
    }
    Ok((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn part(volume: f64, genus: i64, components: i64) -> Value {
        json!({"watertight": true, "genus": genus, "components": components,
               "volume": volume, "bbox_min": [-30.0, -20.0, 0.0], "bbox_max": [30.0, 20.0, 5.0]})
    }

    fn model(name: &str, part: Value) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert(name.to_string(), part);
        map
    }

    #[test]
    fn pins_parse_and_hold_full_digests() {
        let pins = pins();
        assert_eq!(pins.sculta.commit.len(), 40);
        assert_eq!(pins.bob.commit.len(), 40);
        assert_eq!(pins.bob.sha256.len(), 64);
        assert!(pins.bob.sha256.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(pins.sculta.repository.starts_with("https://github.com/"));
        assert!(pins.bob.repository.starts_with("https://github.com/"));
    }

    #[test]
    fn the_same_shape_within_rounding_agrees() {
        let ours = model("bracket", part(11622.76150597509, 4, 1));
        let theirs = model("bracket", part(11622.731167520926, 4, 1));
        assert!(differences(&ours, &theirs).is_empty());
    }

    #[test]
    fn a_different_volume_hole_count_or_piece_count_is_reported() {
        let ours = model("bracket", part(100.0, 4, 1));
        assert_eq!(
            differences(&ours, &model("bracket", part(108.0, 4, 1))).len(),
            1
        );
        assert_eq!(
            differences(&ours, &model("bracket", part(100.0, 3, 1))).len(),
            1
        );
        assert_eq!(
            differences(&ours, &model("bracket", part(100.0, 4, 2))).len(),
            1
        );
    }

    #[test]
    fn a_missing_part_or_a_missing_field_is_a_difference() {
        let ours = model("bracket", part(100.0, 0, 1));
        assert_eq!(
            differences(&ours, &model("other", part(100.0, 0, 1))),
            vec![
                "other: Bob built this part and Sculta did not".to_string(),
                "bracket: Bob did not build this part".to_string()
            ]
        );
        let bare = model(
            "bracket",
            json!({"watertight": true, "genus": 0, "volume": 100.0}),
        );
        let found = differences(&ours, &bare);
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("components is not reported"));
        assert!(found[0].contains("bounds are not reported"));
    }

    #[test]
    fn a_part_only_bob_built_is_a_difference() {
        let ours = model("bracket", part(100.0, 0, 1));
        let mut theirs = model("bracket", part(100.0, 0, 1));
        theirs.insert("extra".to_string(), part(8.0e6, 0, 1));
        assert_eq!(
            differences(&ours, &theirs),
            vec!["extra: Bob built this part and Sculta did not".to_string()]
        );
        let found = differences(&Map::new(), &theirs);
        assert_eq!(found.len(), 3);
        assert!(found[0].contains("no named part"));
    }

    #[test]
    fn a_moved_part_of_equal_volume_is_reported() {
        let ours = model("bracket", part(100.0, 0, 1));
        let mut moved = part(100.0, 0, 1);
        moved["bbox_min"] = json!([-25.0, -20.0, 0.0]);
        moved["bbox_max"] = json!([35.0, 20.0, 5.0]);
        assert_eq!(differences(&ours, &model("bracket", moved)).len(), 1);
    }

    #[test]
    fn a_failed_report_gives_the_engine_message() {
        let failed = Output {
            success: false,
            stdout: r#"{"ok":false,"error":"line 3: unknown op gear"}"#.to_string(),
            stderr: String::new(),
        };
        assert_eq!(parts(&failed).unwrap_err(), "line 3: unknown op gear");
        let noise = Output {
            success: false,
            stdout: String::new(),
            stderr: "bob: cannot open part.pipe\n".to_string(),
        };
        assert_eq!(parts(&noise).unwrap_err(), "bob: cannot open part.pipe");
    }

    #[test]
    fn size_is_checked() {
        assert_eq!(size("1280x720").unwrap(), (1280, 720));
        assert!(size("1280").is_err());
        assert!(size("8x8").is_err());
        assert!(size("99999x720").is_err());
    }
}
