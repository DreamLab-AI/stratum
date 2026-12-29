//! Headless StatCraft runner for agents.
//!
//! The upstream MCP mode (`statcraft_app --mcp`) only proxies to a running desktop GUI. This
//! binary drives the same engine (`SyntaxDispatcher` over `CommandBus`) with no GUI, so an agent
//! can run SPSS-syntax statistics on a file and read exact results back as JSON.
//!
//! Usage:
//!   statcraft-run run <data.csv|.tsv|.sav|.xlsx> <script.sps | -> [--sheet NAME]
//!   statcraft-run commands      # catalogue of engine commands as JSON
//!   statcraft-run syntax-help   # SPSS syntax reference (Markdown)
//!
//! `run` prints one JSON document: `{"dataset": {...}, "results": [{"command", "line", "result"}]}`.
//! The script is `-` to read it from stdin. Exit status is non-zero on any load, parse or
//! execution error, or when the output cannot be written, with the error printed to stderr.
//! Data and script files must be regular files: a named pipe is refused, not waited for.

use serde_json::{json, Value};
use statcraft_core::DataSet;
use statcraft_io::{load_csv_from_path, load_excel_from_path, load_spss_from_path, CsvOptions};
use statcraft_syntax::{generate_full_syntax_reference, CommandBus, SyntaxDispatcher};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::ExitCode;

/// Open a regular file without waiting: a plain open of a named pipe that nobody writes to
/// would never return.
fn open(path: &Path) -> std::io::Result<File> {
    let regular = |is_file: bool| {
        is_file.then_some(()).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a regular file")
        })
    };
    regular(path.metadata()?.is_file())?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    regular(file.metadata()?.is_file())?;
    Ok(file)
}

fn load(path: &Path, sheet: Option<&str>) -> Result<DataSet, String> {
    // The engine opens the data by name itself, so this look is all that can be done here.
    open(path).map_err(|e| format!("load {}: {e}", path.display()))?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "sav" | "zsav" => {
            let data =
                load_spss_from_path(path).map_err(|e| format!("load {}: {e}", path.display()))?;
            DataSet::from_spss_data(data).map_err(|e| format!("dataset: {e}"))
        }
        "xlsx" | "xls" | "xlsm" | "ods" => {
            let table = load_excel_from_path(path, sheet)
                .map_err(|e| format!("load {}: {e}", path.display()))?;
            DataSet::from_raw_table(table).map_err(|e| format!("dataset: {e}"))
        }
        "csv" | "tsv" => {
            let mut options = CsvOptions::default();
            if ext == "tsv" {
                options.delimiter = b'\t';
            }
            let table = load_csv_from_path(path, options)
                .map_err(|e| format!("load {}: {e}", path.display()))?;
            DataSet::from_raw_table(table).map_err(|e| format!("dataset: {e}"))
        }
        _ => Err("unsupported data extension".into()),
    }
}

fn run(args: &[String]) -> Result<Value, String> {
    let (data, script) = match (args.first(), args.get(1)) {
        (Some(d), Some(s)) => (d, s),
        _ => return Err("usage: statcraft-run run <data> <script.sps|-> [--sheet NAME]".into()),
    };
    let sheet = match &args[2..] {
        [] => None,
        [flag, name]
            if flag == "--sheet"
                && !name.trim().is_empty()
                && matches!(
                    Path::new(data)
                        .extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .as_str(),
                    "xlsx" | "xls" | "xlsm" | "ods"
                ) =>
        {
            Some(name.as_str())
        }
        _ => return Err("expected --sheet NAME for a workbook only".into()),
    };
    let sps = if script == "-" {
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| format!("stdin: {e}"))?;
        s
    } else {
        let mut s = String::new();
        open(Path::new(script))
            .and_then(|mut file| file.read_to_string(&mut s))
            .map_err(|e| format!("read {script}: {e}"))?;
        s
    };
    let data_set = load(Path::new(data), sheet)?;
    let summary = json!({"cases":data_set.row_count(),"variables":data_set.col_count()});
    let mut dataset = Some(data_set);
    let mut bus = CommandBus::with_defaults();
    let executed =
        SyntaxDispatcher::execute_batch(&sps, &mut dataset, &mut bus).map_err(|e| e.to_string())?;
    if executed.is_empty() {
        return Err("no commands executed".into());
    }
    let results: Vec<Value> = executed
        .into_iter()
        .map(|(cmd, result)| json!({ "command": cmd.name, "line": cmd.line_num, "result": result }))
        .collect();
    Ok(json!({ "dataset": summary, "results": results }))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = match args.first().map(String::as_str) {
        Some("run") => run(&args[1..]).map(|v| v.to_string()),
        Some("commands") => Ok(Value::Array(CommandBus::with_defaults().list_specs()).to_string()),
        Some("syntax-help") => Ok(generate_full_syntax_reference()),
        _ => Err("usage: statcraft-run run <data> <script.sps|-> [--sheet NAME] | commands | syntax-help".into()),
    };
    // `println!` and `eprintln!` panic when they cannot write.
    let printed = out.and_then(|text| {
        writeln!(std::io::stdout(), "{text}")
            .map_err(|e| format!("cannot write to standard output: {e}"))
    });
    match printed {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "statcraft-run: {e}");
            ExitCode::FAILURE
        }
    }
}
