//! Search pinned UI and UX reference tables, offline.
//!
//! The tables are compiled in. The command reads no file, writes only to
//! standard output and standard error, starts no program and makes no
//! network request.
mod rank;
mod tables;

use anyhow::{bail, ensure, Context, Result};
use clap::{Parser, Subcommand};
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    io::{self, ErrorKind},
    process::ExitCode,
};
use tables::{Table, DOMAINS, STACKS};

/// The longest query accepted, in characters.
const QUERY_LIMIT: usize = 200;
/// The colour table's name; a hex value given to it is matched exactly.
const COLOUR: &str = "colour";

#[derive(Parser)]
#[command(
    version,
    about = "Search pinned UI and UX reference tables offline: styles, palettes, font pairings, guidelines, chart types and per-stack notes"
)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List the tables with their row counts and the columns searched.
    List {
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Rank the rows of one table against a query and print the best.
    Search {
        /// Two to five plain words, or for the colour table one hex value.
        query: String,
        /// A design table; `list` names them.
        #[arg(long, conflicts_with = "stack")]
        domain: Option<String>,
        /// A technology stack; `list` names them.
        #[arg(long)]
        stack: Option<String>,
        /// How many rows to print.
        #[arg(short = 'n', long = "max", default_value_t = 3,
              value_parser = clap::value_parser!(u8).range(1..=50))]
        max: u8,
        /// Search every row. Without this, only rows the source marks
        /// active are searched: not deprecated ones, and not the styles it
        /// marks supplemental.
        #[arg(long)]
        any_status: bool,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print where the tables come from and the licence they are under.
    Source,
}

/// A parsed table: its header and its rows, each as long as the header.
struct Rows {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Rows {
    fn read(table: &Table) -> Result<Self> {
        let mut reader = csv::ReaderBuilder::new().from_reader(table.text.as_bytes());
        let header: Vec<String> = reader
            .headers()
            .with_context(|| format!("{}: header", table.file))?
            .iter()
            .map(str::to_owned)
            .collect();
        for column in table.search {
            ensure!(
                header.iter().any(|name| name == column),
                "{}: no column {column}",
                table.file
            );
        }
        let rows = reader
            .records()
            .map(|record| Ok(record?.iter().map(str::to_owned).collect()))
            .collect::<Result<Vec<Vec<String>>>>()
            .with_context(|| format!("{}: rows", table.file))?;
        Ok(Self { header, rows })
    }

    fn column(&self, name: &str) -> Option<usize> {
        self.header.iter().position(|column| column == name)
    }

    /// The row's `Status`, or `active` in a table without that column.
    fn status<'a>(&self, row: &'a [String]) -> &'a str {
        self.column("Status")
            .map_or("active", |status| &row[status])
    }

    /// The non-empty fields of a row, in column order.
    fn fields<'a>(&'a self, row: &'a [String]) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.header
            .iter()
            .zip(row)
            .filter(|(_, value)| !value.is_empty())
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }
}

fn names(tables: &[Table]) -> String {
    tables
        .iter()
        .map(|table| table.name)
        .collect::<Vec<_>>()
        .join(", ")
}

fn find(domain: Option<&str>, stack: Option<&str>) -> Result<(&'static str, &'static Table)> {
    match (domain, stack) {
        (Some(name), None) => {
            let name = if name == "color" { COLOUR } else { name };
            let table = DOMAINS.iter().find(|table| table.name == name);
            Ok((
                "domain",
                table.with_context(|| {
                    format!("unknown domain {name:?}; choose one of: {}", names(DOMAINS))
                })?,
            ))
        }
        (None, Some(name)) => {
            let table = STACKS.iter().find(|table| table.name == name);
            Ok((
                "stack",
                table.with_context(|| {
                    format!("unknown stack {name:?}; choose one of: {}", names(STACKS))
                })?,
            ))
        }
        _ => bail!("give one of --domain NAME or --stack NAME; `stratum-uiux list` names them"),
    }
}

/// `#abc` or `#aabbcc`, as six upper-case digits after the hash.
fn hex_colour(query: &str) -> Option<String> {
    let digits = query.strip_prefix('#')?;
    if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let wide: String = match digits.len() {
        3 => digits.chars().flat_map(|c| [c, c]).collect(),
        6 => digits.to_owned(),
        _ => return None,
    };
    Some(format!("#{}", wide.to_ascii_uppercase()))
}

/// What a search found: row positions with a score, or none for an exact
/// colour match.
struct Found {
    searched: usize,
    hits: Vec<(usize, Option<f64>)>,
    /// Query terms that no searched row holds.
    unknown: Vec<String>,
}

fn search(table: &Table, rows: &Rows, query: &str, any_status: bool) -> Result<Found> {
    let kept: Vec<usize> = (0..rows.rows.len())
        .filter(|&position| any_status || rows.status(&rows.rows[position]) == "active")
        .collect();
    if table.name == COLOUR && query.starts_with('#') {
        let wanted = hex_colour(query)
            .context("a colour is # followed by three or six hexadecimal digits")?;
        let skip = ["No", "Product Type", "Notes"];
        let hits = kept
            .iter()
            .filter(|&&position| {
                rows.fields(&rows.rows[position]).any(|(name, value)| {
                    !skip.contains(&name) && value.trim().eq_ignore_ascii_case(&wanted)
                })
            })
            .map(|&position| (position, None))
            .collect();
        return Ok(Found {
            searched: kept.len(),
            hits,
            unknown: Vec::new(),
        });
    }
    let terms = rank::terms(query);
    ensure!(
        !terms.is_empty(),
        "the query has no searchable word: use words of two or more letters or digits"
    );
    let columns: Vec<usize> = table
        .search
        .iter()
        .filter_map(|name| rows.column(name))
        .collect();
    let index = rank::Index::new(kept.iter().map(|&position| {
        columns
            .iter()
            .map(|&column| rows.rows[position][column].as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }));
    let mut unknown: Vec<String> = Vec::new();
    for term in &terms {
        if !index.holds(term) && !unknown.contains(term) {
            unknown.push(term.clone());
        }
    }
    let hits = index
        .rank(&terms)
        .into_iter()
        .map(|(position, score)| (kept[position], Some(score)))
        .collect();
    Ok(Found {
        searched: kept.len(),
        hits,
        unknown,
    })
}

/// Four decimal places: enough to tell rows apart, and stable in print.
fn rounded(score: f64) -> f64 {
    (score * 10_000.0).round() / 10_000.0
}

fn list(as_json: bool) -> Result<String> {
    let mut report = Map::new();
    let mut text = String::new();
    for (kind, flag, tables) in [
        ("domains", "--domain", DOMAINS),
        ("stacks", "--stack", STACKS),
    ] {
        let mut entries = Vec::new();
        text.push_str(&format!("{kind} ({flag} NAME)\n"));
        for table in tables {
            let rows = Rows::read(table)?;
            let mut statuses: BTreeMap<&str, usize> = BTreeMap::new();
            for row in &rows.rows {
                *statuses.entry(rows.status(row)).or_default() += 1;
            }
            let active = statuses.get("active").copied().unwrap_or(0);
            let note = if active == rows.rows.len() {
                String::new()
            } else {
                let counts: Vec<String> = statuses
                    .iter()
                    .map(|(status, count)| format!("{count} {status}"))
                    .collect();
                format!(": {}", counts.join(", "))
            };
            text.push_str(&format!(
                "  {:<16} {:>3} rows{note}\n",
                table.name,
                rows.rows.len()
            ));
            if kind == "domains" {
                text.push_str(&format!(
                    "  {:<16} {}; searched in: {}\n",
                    "",
                    table.about,
                    table.search.join(", ")
                ));
            }
            entries.push(json!({
                "name": table.name,
                "file": table.file,
                "about": table.about,
                "rows": rows.rows.len(),
                "statuses": statuses,
                "searched": table.search,
                "columns": rows.header,
            }));
        }
        report.insert(kind.to_owned(), Value::Array(entries));
    }
    if as_json {
        text = serde_json::to_string_pretty(&Value::Object(report))?;
        text.push('\n');
    } else {
        let _ = writeln!(
            text,
            "Stack tables are searched in: {}",
            STACKS[0].search.join(", ")
        );
    }
    Ok(text)
}

/// Options of one search, as given on the command line.
struct Request<'a> {
    query: &'a str,
    domain: Option<&'a str>,
    stack: Option<&'a str>,
    max: usize,
    any_status: bool,
    as_json: bool,
}

/// What a subcommand has to say: text for standard output, a remark for
/// standard error, and whether it found what was asked for.
struct Reply {
    out: String,
    remark: Option<String>,
    matched: bool,
}

/// Rank and format the best rows. No match is a reply, not an error.
fn run_search(request: &Request) -> Result<Reply> {
    let mut out = String::new();
    let (kind, table) = find(request.domain, request.stack)?;
    let query = request.query.trim();
    ensure!(!query.is_empty(), "the query is empty");
    ensure!(
        query.chars().count() <= QUERY_LIMIT,
        "the query is longer than {QUERY_LIMIT} characters"
    );
    ensure!(
        !query.chars().any(char::is_control),
        "the query holds a control character"
    );
    let rows = Rows::read(table)?;
    let found = search(table, &rows, query, request.any_status)?;
    let shown = &found.hits[..found.hits.len().min(request.max)];
    let number = rows.column("No");
    if request.as_json {
        let results: Vec<Value> = shown
            .iter()
            .enumerate()
            .map(|(place, &(position, score))| {
                let row: Map<String, Value> = rows
                    .fields(&rows.rows[position])
                    .map(|(name, value)| (name.to_owned(), Value::from(value)))
                    .collect();
                json!({"rank": place + 1, "score": score.map(rounded), "row": row})
            })
            .collect();
        let report = json!({
            "kind": kind,
            "table": table.name,
            "file": table.file,
            "query": query,
            "rows_searched": found.searched,
            "matched": found.hits.len(),
            "unknown_terms": found.unknown,
            "results": results,
        });
        out.push_str(&serde_json::to_string_pretty(&report)?);
        out.push('\n');
    } else {
        for (place, &(position, score)) in shown.iter().enumerate() {
            let row = &rows.rows[position];
            let label = number.map_or_else(|| (position + 1).to_string(), |no| row[no].clone());
            let _ = match score {
                Some(score) => writeln!(
                    out,
                    "{}. {} {} row {label} (score {:.4})",
                    place + 1,
                    kind,
                    table.name,
                    rounded(score)
                ),
                None => writeln!(
                    out,
                    "{}. {} {} row {label} (exact colour)",
                    place + 1,
                    kind,
                    table.name
                ),
            };
            for (name, value) in rows.fields(row) {
                if name != "No" {
                    let _ = writeln!(out, "   {name}: {value}");
                }
            }
            out.push('\n');
        }
    }
    if shown.is_empty() {
        let mut message = format!(
            "no row of {} {} matches {query:?} ({} rows searched)",
            kind, table.name, found.searched
        );
        if !request.any_status && found.searched < rows.rows.len() {
            message.push_str(&format!(
                "; {} rows that are not active were left out, --any-status searches them",
                rows.rows.len() - found.searched
            ));
        }
        if found.searched > 0 && !found.unknown.is_empty() {
            message.push_str(&format!(
                "; not in this table: {}",
                found.unknown.join(", ")
            ));
        }
        return Ok(Reply {
            out,
            remark: Some(message),
            matched: false,
        });
    }
    if !request.as_json && found.hits.len() > shown.len() {
        let _ = writeln!(
            out,
            "{} of {} matching rows shown; -n prints more.",
            shown.len(),
            found.hits.len()
        );
    }
    Ok(Reply {
        out,
        remark: None,
        matched: true,
    })
}

fn run(command: Command) -> Result<Reply> {
    let whole = |out| Reply {
        out,
        remark: None,
        matched: true,
    };
    match command {
        Command::List { json } => list(json).map(whole),
        Command::Search {
            query,
            domain,
            stack,
            max,
            any_status,
            json,
        } => run_search(&Request {
            query: &query,
            domain: domain.as_deref(),
            stack: stack.as_deref(),
            max: usize::from(max),
            any_status,
            as_json: json,
        }),
        Command::Source => Ok(whole(format!("{}\n{}", tables::SOURCE, tables::LICENCE))),
    }
}

/// Write to a stream whose reader may have gone away. A closed pipe is the
/// reader's choice (`| head`), so it is not a failure; anything else is.
fn emit(mut stream: impl io::Write, text: &str) -> io::Result<()> {
    match stream
        .write_all(text.as_bytes())
        .and_then(|()| stream.flush())
    {
        Err(error) if error.kind() != ErrorKind::BrokenPipe => Err(error),
        _ => Ok(()),
    }
}

/// 0: done. 1: the search matched no row. 2: the request was refused, or
/// the output could not be written.
fn main() -> ExitCode {
    let (reply, code) = match run(Args::parse().command) {
        Ok(reply) => {
            let code = if reply.matched { 0 } else { 1 };
            (reply, code)
        }
        Err(error) => (
            Reply {
                out: String::new(),
                remark: Some(format!("error: {error:#}")),
                matched: false,
            },
            2,
        ),
    };
    let written = emit(io::stdout().lock(), &reply.out);
    let mut remarks = reply.remark.map(|remark| format!("{remark}\n"));
    let code = match written {
        Ok(()) => code,
        Err(error) => {
            remarks
                .get_or_insert_default()
                .push_str(&format!("error: cannot write the output: {error}\n"));
            2
        }
    };
    if let Some(remarks) = remarks {
        // Nowhere is left to report a failure of the error stream itself.
        let _ = emit(io::stderr().lock(), &remarks);
    }
    ExitCode::from(code)
}
