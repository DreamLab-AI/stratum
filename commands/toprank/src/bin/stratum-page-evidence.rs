//! `stratum-page-evidence FILE.html`: the page report as JSON.
//!
//! Reads a file, or standard input for `-`. Exit status: 0 with no issues,
//! 1 with issues, 2 for a usage or input error.

#[path = "../page.rs"]
mod page;

use std::io::Read;
use stratum_safe_io::{errln, outln};

fn read(path: &str) -> std::io::Result<String> {
    let mut bytes = Vec::new();
    if path == "-" {
        std::io::stdin().lock().read_to_end(&mut bytes)?;
    } else {
        bytes = stratum_safe_io::read(path)?;
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [path] = args.as_slice() else {
        errln!("Usage: stratum-page-evidence FILE.html");
        return 2.into();
    };
    let html = match read(path) {
        Ok(html) => html,
        Err(error) => {
            errln!("{path}: {error}");
            return 2.into();
        }
    };
    let report = page::check(&html);
    let printed = serde_json::to_string_pretty(&report)
        .map_err(|error| error.to_string())
        .and_then(|json| Ok(outln!("{json}")?));
    if let Err(error) = printed {
        errln!("{error}");
        return 2.into();
    }
    if report.issues.is_empty() {
        0.into()
    } else {
        1.into()
    }
}
