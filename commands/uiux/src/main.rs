//! Search pinned UI and UX reference tables, offline, combine their rows
//! into one design recommendation, compute the WCAG contrast ratio of colour
//! pairs, and check a design token file.
//!
//! The tables are compiled in. The command starts no program and makes no
//! network request. `tokens` reads the files it is given, and nothing else
//! here opens one to read it; `contrast` reads standard input when it is
//! given no pair as an argument. It writes to standard output and standard
//! error, and `design-system --output-dir DIR` also writes Markdown files
//! under the folder it is given.
mod contrast;
mod design;
mod persist;
mod rank;
mod render;
mod tables;
mod tokens;

use anyhow::{bail, ensure, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    io::{self, ErrorKind, IsTerminal as _, Read as _},
    path::{Path, PathBuf},
    process::ExitCode,
};
use tables::{Table, DOMAINS, STACKS};

/// The longest query accepted, in characters.
const QUERY_LIMIT: usize = 200;
/// The longest project or page name accepted, in characters.
const NAME_LIMIT: usize = 80;
/// The colour table's name; a hex value given to it is matched exactly.
const COLOUR: &str = "colour";

#[derive(Parser)]
#[command(
    version,
    about = "Search pinned UI and UX reference tables offline: styles, palettes, font pairings, guidelines, chart types and per-stack notes; combine them into one design system for a product; compute the WCAG contrast ratio of colour pairs; or check a design token file"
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
    /// Combine the tables into one design recommendation for a product:
    /// page pattern, style, palette, font pairing, effects and what to avoid.
    DesignSystem {
        /// The product, its industry and its tone, in plain words.
        query: String,
        /// The name printed in the heading, and the folder name when saving.
        /// Without it the query in capitals is used.
        #[arg(short = 'p', long, value_name = "NAME")]
        project_name: Option<String>,
        /// How the recommendation is printed.
        #[arg(short = 'f', long, value_enum, default_value_t = Format::Box,
              conflicts_with = "json")]
        format: Format,
        /// Print JSON.
        #[arg(long)]
        json: bool,
        /// Also save it as DIR/design-system/PROJECT/MASTER.md. DIR must
        /// exist. Nothing is saved without this option.
        #[arg(short = 'o', long, value_name = "DIR")]
        output_dir: Option<PathBuf>,
        /// With --output-dir: write pages/PAGE.md, the notes for one page,
        /// and leave an existing MASTER.md as it is.
        #[arg(long, value_name = "NAME", requires = "output_dir")]
        page: Option<String>,
        /// With --output-dir: write the file again when it already exists.
        /// Without this an existing file is never changed.
        #[arg(long, requires = "output_dir")]
        replace: bool,
    },
    /// Compute the WCAG 2.2 contrast ratio of pairs of #rgb or #rrggbb colours
    ///
    /// Each pair is one line: FOREGROUND BACKGROUND [LABEL...], the fields
    /// separated by spaces or tabs. Blank lines and lines that begin with a
    /// semicolon are skipped. Give each line as one quoted argument, or give
    /// no argument and send the lines on standard input:
    ///
    ///   stratum-uiux contrast '#5f6b7a #ffffff muted caption'
    ///   stratum-uiux contrast < pairs.txt
    ///
    /// No file is opened: a file name given as an argument is read as a
    /// pair and reported as unchecked.
    ///
    /// The output is tab separated: ratio, text, large, non-text, fg, bg,
    /// label. The ratio is the relative-luminance contrast ratio of WCAG
    /// 2.2, cut to two decimal places and never rounded up. `text` is the
    /// 4.5:1 of success criterion 1.4.3, `large` its 3:1 for large-scale
    /// text and `non-text` the 3:1 of 1.4.11; each is `pass` or `FAIL`,
    /// decided on the ratio before it is cut. Which of the three applies to
    /// a pair is for the reader to say.
    ///
    /// Only #rgb and #rrggbb are computed. A colour with alpha, a colour
    /// name, rgb(), hsl(), oklch() or any other text gives a line that
    /// starts `unchecked`, with a hyphen in the three columns, and exit
    /// status 2.
    ///
    /// Characters of the input that cannot be seen, that are blank but are
    /// not the ASCII space, or that act on a terminal are never printed as
    /// they are. In the table each is written as \u{...} with its code
    /// point in hexadecimal, so the text shown is not always the text
    /// given. With --json each is written as the JSON escape \uXXXX, which
    /// a JSON reader turns back into the character.
    ///
    /// Exit status: 0 when every pair was computed, whether it passes or
    /// fails; 2 when a line was not computed, when no pair was read (the
    /// output says `nothing checked: no colour pair was read`), or when the
    /// input was refused: over 1 MiB or 10,000 pairs, not UTF-8, or a
    /// terminal with no argument given.
    #[command(verbatim_doc_comment)]
    Contrast {
        /// One pair as one argument: 'FOREGROUND BACKGROUND [LABEL...]'.
        /// Quote it: an unquoted # starts a comment in a shell. Put -- before
        /// a line that begins with a hyphen. With no argument the pairs are
        /// read from standard input.
        #[arg(value_name = "PAIR")]
        pairs: Vec<String>,
        /// Print JSON: the thresholds, the counts and each pair with its
        /// line number, the ratio cut to two places, and true, false or,
        /// for an unchecked pair, null for each threshold.
        #[arg(long)]
        json: bool,
    },
    /// Check a design token file, and print its tokens or its colour pairs
    ///
    /// The file is read strictly against the Design Tokens Format Module
    /// 2025.10 and its Color Module. Every reference is followed and every
    /// value is held to its type. An error names the section it rests on.
    ///
    /// With no pair the output is a table, tab separated: token, type, value
    /// and the token it refers to. With pairs it is one line for each, as
    /// `contrast` reads them:
    ///
    ///   stratum-uiux tokens brand.tokens.json
    ///   stratum-uiux tokens brand.tokens.json --pairs brand.pairs.txt |
    ///     stratum-uiux contrast
    ///
    /// The format does not say which colour sits on which, and this command
    /// does not guess: it prints the pairs that are named. A pair is
    /// {FOREGROUND} {BACKGROUND} [LABEL...], each name in curly braces as a
    /// reference is written in the file. A pair without two opaque colours
    /// is printed with the word `uncomputed`, which `contrast` reports as
    /// unchecked. A colour outside srgb is given by its hex fallback, with a
    /// note.
    ///
    /// Errors, notes and counts go to standard error, or into the report
    /// with --json. A note is something the format allows.
    ///
    /// Exit status: 0 when no error was found; 1 when one was; 2 when a pair
    /// has no two colours, no pair was read from --pairs, the file holds no
    /// token, or it was refused: not a regular file, not JSON, a name given
    /// twice in one object, over 4 MiB, more than 20,000 tokens and groups
    /// together, 128 or more levels deep, a path over 512 bytes, or a use of
    /// $extends or $ref, which are not read.
    #[command(verbatim_doc_comment)]
    Tokens {
        /// The token file.
        file: PathBuf,
        /// One pair as one quoted argument: '{NAME} {NAME} [LABEL...]'.
        #[arg(value_name = "PAIR")]
        pairs: Vec<String>,
        /// Read the pairs from this file, one to a line. Blank lines and
        /// lines that begin with a semicolon are skipped.
        #[arg(long = "pairs", value_name = "LIST", conflicts_with = "pairs")]
        list: Option<PathBuf>,
        /// Print JSON: the tokens, the errors, the notes and the pairs.
        #[arg(long)]
        json: bool,
    },
    /// Print where the tables come from, the licence they are under and
    /// whose guidelines the rows of the `react` table follow.
    Source,
}

/// The text forms of a design recommendation.
#[derive(Clone, Copy, ValueEnum)]
enum Format {
    /// A fixed-width box for a terminal.
    #[value(alias = "ascii")]
    Box,
    /// Markdown headings, lists and one table.
    Markdown,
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

    /// One field of a row, or nothing when the table has no such column.
    fn value<'a>(&self, row: &'a [String], name: &str) -> &'a str {
        self.column(name).map_or("", |column| &row[column])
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
pub(crate) struct Found {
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
        text = json_text(&Value::Object(report))?;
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
    /// The output is to be printed, but part of what was asked could not be
    /// answered: exit status 2. `contrast` and `tokens` set it.
    incomplete: bool,
}

/// A query as every subcommand accepts it: trimmed, bounded, printable.
fn checked_query(query: &str) -> Result<&str> {
    let query = query.trim();
    ensure!(!query.is_empty(), "the query is empty");
    ensure!(
        query.chars().count() <= QUERY_LIMIT,
        "the query is longer than {QUERY_LIMIT} characters"
    );
    ensure!(
        !query.chars().any(char::is_control),
        "the query holds a control character"
    );
    Ok(query)
}

/// Rank and format the best rows. No match is a reply, not an error.
fn run_search(request: &Request) -> Result<Reply> {
    let mut out = String::new();
    let (kind, table) = find(request.domain, request.stack)?;
    let query = checked_query(request.query)?;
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
        out.push_str(&json_text(&report)?);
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
            incomplete: false,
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
        incomplete: false,
    })
}

/// Options of one design recommendation, as given on the command line.
struct DesignRequest<'a> {
    query: &'a str,
    project_name: Option<&'a str>,
    format: Format,
    as_json: bool,
    output_dir: Option<&'a Path>,
    page: Option<&'a str>,
    replace: bool,
}

/// A project or page name: trimmed, bounded, printable.
fn checked_name<'a>(name: &'a str, option: &str) -> Result<&'a str> {
    let name = name.trim();
    ensure!(!name.is_empty(), "{option} is empty");
    ensure!(
        name.chars().count() <= NAME_LIMIT,
        "{option} is longer than {NAME_LIMIT} characters"
    );
    ensure!(
        !name.chars().any(char::is_control),
        "{option} holds a control character"
    );
    Ok(name)
}

/// Whether a character is one a reader cannot see and that can hide or
/// reorder the text around it: zero-width characters, the marks and
/// overrides of text direction, line and paragraph separators, and tags.
/// `design-system` prints the query and the names it is given into a
/// document that a person reads, so it takes none of these.
fn is_hidden(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

/// Whether a character draws nothing, or only a blank, where a reader
/// would take it for a space or for nothing at all: the spaces other than
/// the ASCII one, the fillers of Hangul and of Braille, the combining
/// grapheme joiner, two Khmer vowels that are not drawn, the variation
/// selectors and the format controls of musical notation.
fn is_blank(c: char) -> bool {
    matches!(
        c,
        '\u{00A0}'
            | '\u{034F}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{1680}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180B}'..='\u{180D}'
            | '\u{180F}'
            | '\u{2000}'..='\u{200A}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{2800}'
            | '\u{3000}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FFA0}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

/// Whether a character is written escaped where this command prints text
/// it was given: a control character (C0, DEL and C1), one that
/// [`is_hidden`], or one that [`is_blank`]. The ASCII space is none of
/// these. The list is a chosen one and not the whole of Unicode: a
/// combining mark and a letter that looks like another are printed as
/// they are.
fn is_unprintable(c: char) -> bool {
    c.is_control() || is_hidden(c) || is_blank(c)
}

/// A JSON document as every subcommand prints it: indented, ending with a
/// line feed, and with each character that [`is_unprintable`] written as
/// its JSON escape, `\uXXXX`, in UTF-16 units, so two escapes for a
/// character above U+FFFF. A reader that parses the document gets the
/// same strings; a reader that looks at it sees every character.
///
/// The replacement is made on the finished text and cannot damage it.
/// Outside strings `serde_json` writes only ASCII punctuation, digits, the
/// three literals, spaces and line feeds, and inside a string it has
/// already escaped U+0000 to U+001F. So a line feed in the text is always
/// structure and is kept, and any other such character is inside a string,
/// where the escape means the same character.
fn json_text(value: &Value) -> Result<String> {
    let pretty = serde_json::to_string_pretty(value)?;
    let mut out = String::with_capacity(pretty.len() + 1);
    let mut units = [0u16; 2];
    for c in pretty.chars() {
        if c != '\n' && is_unprintable(c) {
            for unit in c.encode_utf16(&mut units) {
                let _ = write!(out, "\\u{unit:04x}");
            }
        } else {
            out.push(c);
        }
    }
    out.push('\n');
    Ok(out)
}

/// Refuse text with a character that [`is_hidden`].
fn shown<'a>(text: &'a str, what: &str) -> Result<&'a str> {
    if let Some(hidden) = text.chars().find(|&c| is_hidden(c)) {
        bail!(
            "{what} holds U+{:04X}, a character that is not seen and can hide or reorder text",
            u32::from(hidden)
        );
    }
    Ok(text)
}

/// Build a design recommendation, save it if asked, and format it. A query
/// that names no product type is a reply, not an error, and saves nothing.
fn run_design(request: &DesignRequest) -> Result<Reply> {
    let query = shown(checked_query(request.query)?, "the query")?;
    let project_name = request
        .project_name
        .map(|name| shown(checked_name(name, "--project-name")?, "--project-name"))
        .transpose()?;
    let page = request
        .page
        .map(|name| shown(checked_name(name, "--page")?, "--page"))
        .transpose()?;
    // Names are checked before anything is generated, so that a refusal
    // costs nothing and leaves nothing behind.
    let folder = match request.output_dir {
        Some(_) => {
            let (name, origin) = match project_name {
                Some(name) => (name.to_owned(), "--project-name"),
                None => (query.to_uppercase(), "the query, used as the project name,"),
            };
            Some(persist::slug(&name, origin)?)
        }
        None => None,
    };
    let page_file = match (request.output_dir, page) {
        (Some(_), Some(name)) => Some(persist::slug(name, "--page")?),
        _ => None,
    };
    let data = design::Data::load()?;
    let design = match data.generate(query, project_name)? {
        design::Outcome::Made(design) => *design,
        design::Outcome::NoProduct {
            searched,
            unknown,
            nearest,
        } => {
            let mut message = match &nearest {
                Some((name, _)) => format!(
                    "no product type matches {query:?} well enough to build on ({searched} rows \
                     searched; the nearest, {name:?}, shares too little with the query)"
                ),
                None => format!("no product type matches {query:?} ({searched} rows searched)"),
            };
            if !unknown.is_empty() {
                message.push_str(&format!(
                    "; not in the product table: {}",
                    unknown.join(", ")
                ));
            }
            message.push_str(
                "\nname the kind of product in other words, or find its type with \
                 `stratum-uiux search QUERY --domain product` and give that type's name",
            );
            let mut out = String::new();
            if request.as_json {
                let report = json!({
                    "query": query,
                    "category": Value::Null,
                    "unknown_terms": unknown,
                    "nearest": nearest.map(|(name, score)| json!({
                        "product_type": name,
                        "score": rounded(score),
                    })),
                });
                out.push_str(&json_text(&report)?);
            }
            return Ok(Reply {
                out,
                remark: Some(message),
                matched: false,
                incomplete: false,
            });
        }
    };
    let saved = match (request.output_dir, folder) {
        (Some(root), Some(folder)) => {
            let master = render::master(&design);
            let page_text = match (page, &page_file) {
                (Some(name), Some(file)) => Some((
                    file.as_str(),
                    render::page(&design, name, &data.page_notes(name, query)?),
                )),
                _ => None,
            };
            Some(persist::save(&persist::Job {
                root,
                project: &folder,
                master: &master,
                page: page_text
                    .as_ref()
                    .map(|(file, text)| (*file, text.as_str())),
                replace: request.replace,
            })?)
        }
        _ => None,
    };
    let mut out = if request.as_json {
        json_text(&render::json(&design, saved.as_ref()))?
    } else {
        match request.format {
            Format::Box => render::boxed(&design),
            Format::Markdown => render::markdown(&design),
        }
    };
    if let (false, Some(saved)) = (request.as_json, &saved) {
        let _ = writeln!(out, "\nSaved under {}", saved.directory.display());
        for path in &saved.written {
            let _ = writeln!(out, "  wrote {}", path.display());
        }
        for path in &saved.kept {
            let _ = writeln!(out, "  kept  {} (it was already there)", path.display());
        }
    }
    Ok(Reply {
        out,
        remark: None,
        matched: true,
        incomplete: false,
    })
}

/// The pairs for `contrast`: the arguments, one line each, or standard
/// input when there is none. Bounded before anything is computed.
fn contrast_input(pairs: &[String]) -> Result<String> {
    let over = || format!("the input is larger than {} bytes", contrast::INPUT_LIMIT);
    if !pairs.is_empty() {
        let text = pairs.join("\n");
        ensure!(text.len() <= contrast::INPUT_LIMIT, over());
        return Ok(text);
    }
    let stdin = io::stdin();
    ensure!(
        !stdin.is_terminal(),
        "no pair given: give each as one quoted argument, 'FOREGROUND BACKGROUND [LABEL...]', \
         or send the lines on standard input"
    );
    let limit = u64::try_from(contrast::INPUT_LIMIT)?.saturating_add(1);
    let mut bytes = Vec::new();
    stdin
        .lock()
        .take(limit)
        .read_to_end(&mut bytes)
        .context("cannot read standard input")?;
    ensure!(bytes.len() <= contrast::INPUT_LIMIT, over());
    String::from_utf8(bytes)
        .ok()
        .context("standard input is not UTF-8")
}

/// Compute every pair and format the table or the report. A line that could
/// not be computed, and an input with no pair, are replies with status 2:
/// the output is still printed, so that the computed pairs are not lost.
fn run_contrast(pairs: &[String], as_json: bool) -> Result<Reply> {
    let text = contrast_input(pairs)?;
    let pairs = contrast::read(&text)?;
    let unchecked = contrast::unchecked_lines(&pairs);
    let out = if as_json {
        json_text(&contrast::report(&pairs))?
    } else {
        contrast::table(&pairs)
    };
    let remark = if pairs.is_empty() {
        // The table says so itself; the JSON report has no line for it.
        as_json.then(|| contrast::NOTHING.to_owned())
    } else if unchecked.is_empty() {
        None
    } else {
        let shown: Vec<String> = unchecked.iter().take(10).map(usize::to_string).collect();
        let more = if unchecked.len() > shown.len() {
            ", ..."
        } else {
            ""
        };
        let word = if unchecked.len() == 1 {
            "line"
        } else {
            "lines"
        };
        Some(format!(
            "{} of {} pairs not checked ({word} {}{more}): only #rgb and #rrggbb are computed",
            unchecked.len(),
            pairs.len(),
            shown.join(", ")
        ))
    };
    Ok(Reply {
        out,
        remark,
        matched: true,
        incomplete: pairs.is_empty() || !unchecked.is_empty(),
    })
}

/// Check a token file and format its tokens or the pairs that were named.
fn run_tokens(file: &Path, pairs: &[String], list: Option<&Path>, as_json: bool) -> Result<Reply> {
    // The pairs are read first: a mistake in them costs no work on the file.
    let pairs = match list {
        Some(list) => Some(tokens::read_file(list, contrast::INPUT_LIMIT)?),
        None if pairs.is_empty() => None,
        None => Some(pairs.join("\n")),
    };
    let pairs = pairs.as_deref().map(tokens::read_pairs).transpose()?;
    let text = tokens::read_file(file, tokens::FILE_LIMIT)?;
    let root = tokens::parse(&text)?;
    let answer = tokens::File::check(&root)?.answer(pairs.as_deref(), as_json)?;
    let remark = answer.remark.trim_end();
    Ok(Reply {
        out: answer.out,
        remark: (!remark.is_empty()).then(|| remark.to_owned()),
        matched: !answer.faulty,
        incomplete: answer.incomplete,
    })
}

fn run(command: Command) -> Result<Reply> {
    let whole = |out| Reply {
        out,
        remark: None,
        matched: true,
        incomplete: false,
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
        Command::DesignSystem {
            query,
            project_name,
            format,
            json,
            output_dir,
            page,
            replace,
        } => run_design(&DesignRequest {
            query: &query,
            project_name: project_name.as_deref(),
            format,
            as_json: json,
            output_dir: output_dir.as_deref(),
            page: page.as_deref(),
            replace,
        }),
        Command::Contrast { pairs, json } => run_contrast(&pairs, json),
        Command::Tokens {
            file,
            pairs,
            list,
            json,
        } => run_tokens(&file, &pairs, list.as_deref(), json),
        Command::Source => Ok(whole(format!(
            "{}\n{}\n{}",
            tables::SOURCE,
            tables::LICENCE,
            tables::REACT_ORIGIN
        ))),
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

/// 0: done. 1: the search matched no row, the query named no product type,
/// or the token file has an error. 2: the request was refused, the output
/// could not be written, `contrast` could not compute every line it was
/// given or was given none, or `tokens` found no token or no colour for a
/// pair.
fn main() -> ExitCode {
    let args = match Args::try_parse() {
        Ok(args) => args,
        // A usage error: printed to standard error, status 2, as before.
        Err(error) if error.use_stderr() => error.exit(),
        // Help: held to the same rule as every other output.
        Err(help) => {
            return match help.print() {
                Err(error) if error.kind() != ErrorKind::BrokenPipe => {
                    let _ = emit(
                        io::stderr().lock(),
                        &format!("error: cannot write the output: {error}\n"),
                    );
                    ExitCode::from(2)
                }
                _ => ExitCode::SUCCESS,
            };
        }
    };
    let (reply, code) = match run(args.command) {
        Ok(reply) => {
            let code = match (reply.incomplete, reply.matched) {
                (true, _) => 2,
                (false, true) => 0,
                (false, false) => 1,
            };
            (reply, code)
        }
        Err(error) => (
            Reply {
                out: String::new(),
                remark: Some(format!("error: {error:#}")),
                matched: false,
                incomplete: false,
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
