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
//! A workbook column of numbers that was read as dates gives a warning on stderr.

use serde_json::{json, Value};
use statcraft_core::DataSet;
use statcraft_io::{
    load_csv_from_path, load_excel_from_path, load_spss_from_path, CsvOptions, RawDataType,
    RawTable, RawValue,
};
use statcraft_syntax::commands::{ImportExcelCommand, MergeCasesCommand, MergeVarsCommand};
use statcraft_syntax::{
    generate_full_syntax_reference, CommandBus, CommandError, EngineCommand, SyntaxDispatcher,
};
use std::collections::HashSet;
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

/// As many columns of one file get a warning of their own, each a long line.
const WARNINGS: usize = 20;
/// The longest column name, in characters, that a warning shows whole. A cell holds 32,767.
const SHOWN: usize = 64;

/// The syntax that makes a number of a column in a new variable, and the name of that variable.
/// `taken` holds the names in use, in lower case, and gains the new ones: the lines for several
/// columns are run one after another.
fn to_number(name: &str, index: usize, taken: &mut HashSet<String>) -> (String, String) {
    let mut free = |name: String| {
        let mut free = name.clone();
        let mut count = 2;
        while !taken.insert(free.to_ascii_lowercase()) {
            free = format!("{name}{count}");
            count += 1;
        }
        free
    };
    // An expression reads names in ASCII only, and takes these for operators.
    let operators = ["and", "or", "not", "eq", "ne", "lt", "le", "gt", "ge"];
    let ascii = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let long = name.chars().count() > SHOWN;
    if !long && name.chars().all(ascii) && !operators.contains(&name.to_ascii_lowercase().as_str())
    {
        let new = free(format!("{name}_n"));
        return (format!("COMPUTE {new}={name}."), new);
    }
    let plain = free(if long {
        format!("v{}", index + 1)
    } else {
        format!("v{}_{}", index + 1, name.replace(|c| !ascii(c), "_"))
    });
    let new = free(format!("{plain}_n"));
    let rename = json!({ "col_index": index, "new_name": plain });
    (
        format!("RUN COMMAND \"var.rename\" {rename}. COMPUTE {new}={plain}."),
        new,
    )
}

/// Warn of each column of numbers that was read as dates. A cell with a date format reaches
/// the engine as the text of its number, and any other text that is a number is read as one, so
/// a text column that holds only numbers comes from nothing else.
fn warn_of_dates(table: &RawTable, path: &Path, before_merge: bool) {
    let names = table.columns.iter().map(|c| c.name.to_ascii_lowercase());
    let mut taken: HashSet<String> = names.collect();
    let mut found = 0;
    for (index, column) in table.columns.iter().enumerate() {
        // A column without any text, an empty one too, is numeric to the engine.
        let numbers = column.values.iter().all(|value| match value {
            RawValue::Text(text) => text.parse::<f64>().is_ok(),
            _ => true,
        });
        if column.data_type != RawDataType::Text || !numbers {
            continue;
        }
        found += 1;
        if found > WARNINGS {
            continue;
        }
        let (syntax, new) = to_number(&column.name, index, &mut taken);
        let remedy = if before_merge {
            format!("run this on that file in one script with the lines for its other columns, merge the file that it saves, and use {new}: {syntax} SAVE OUTFILE='NAME.stc'.")
        } else {
            format!("run this directly after the file is opened, and use {new}: {syntax}")
        };
        let mut name = column.name.clone();
        let mut note = "";
        if let Some((end, _)) = name.char_indices().nth(SHOWN) {
            name.truncate(end);
            name.push_str("...");
            note = " Its name is cut short here and is too long for a line of syntax, so the line goes by its place and gives it a new name.";
        }
        // `eprintln!` panics when it cannot write.
        let _ = writeln!(
            std::io::stderr(),
            "statcraft-run: warning: {path:?}: column {name} was read as dates and is a text: its number format is a date or a time, or has an unquoted unit, as in 0 kg. A text does not sort, match or filter as a number.{note} For the numbers (of a date, its serial number), {remedy}"
        );
    }
    if found > WARNINGS {
        let _ = writeln!(
            std::io::stderr(),
            "statcraft-run: warning: {path:?}: {} more columns were read as dates and are texts. Run CODEBOOK on that file: it shows each as String.",
            found - WARNINGS
        );
    }
}

/// An engine command that opens a workbook by itself, with the same warning.
struct Warned(Box<dyn EngineCommand>);

impl EngineCommand for Warned {
    fn id(&self) -> &'static str {
        self.0.id()
    }
    fn menu_path(&self) -> &'static str {
        self.0.menu_path()
    }
    fn default_shortcut(&self) -> &'static str {
        self.0.default_shortcut()
    }
    fn specs(&self) -> Value {
        self.0.specs()
    }
    fn enabled(&self, dataset: Option<&DataSet>) -> bool {
        self.0.enabled(dataset)
    }
    fn execute(&self, dataset: &mut Option<DataSet>, params: Value) -> Result<Value, CommandError> {
        let file = params.get("file_path").and_then(Value::as_str);
        let path = file.map(Path::new).unwrap_or(Path::new("")).to_owned();
        let import = self.id() == "data.import_excel";
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        // A merge does not show the table that it adds, so its workbook is read here as well,
        // as the engine reads it. If that fails, the engine's own reading gives the error.
        if !import
            && matches!(extension.to_lowercase().as_str(), "xlsx" | "xls")
            && open(&path).is_ok()
        {
            if let Ok(table) = load_excel_from_path(&path, None) {
                warn_of_dates(&table, &path, true);
            }
        }
        let result = self.0.execute(dataset, params)?;
        if let (true, Some(data)) = (import, dataset) {
            warn_of_dates(&data.table, &path, false);
        }
        Ok(result)
    }
    fn undo(&self, dataset: &mut Option<DataSet>) -> Result<(), CommandError> {
        self.0.undo(dataset)
    }
    fn syntax_names(&self) -> &'static [&'static str] {
        self.0.syntax_names()
    }
    fn category(&self) -> &'static str {
        self.0.category()
    }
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
            warn_of_dates(&table, path, false);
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
    // Every engine command that opens a workbook; each takes the place of the one with its id.
    bus.register(Box::new(Warned(Box::new(ImportExcelCommand))));
    bus.register(Box::new(Warned(Box::new(MergeCasesCommand::default()))));
    bus.register(Box::new(Warned(Box::new(MergeVarsCommand::default()))));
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
