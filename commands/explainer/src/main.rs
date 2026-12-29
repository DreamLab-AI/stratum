//! `stratum-explainer`: checks for documents that explain a product from
//! its repository, and a plain static site built from them.
//!
//! The checkout and the documents are treated as somebody else's files.
//! The command reads them, starts no program and opens no connection. Only
//! `site` writes, into a directory that must not exist yet.

mod checks;
mod cite;
mod docs;
mod markdown;
mod page;
mod report;
mod svg;
mod tree;

use std::{
    env,
    fs::File,
    io::{self, Write as _},
    os::fd::AsFd as _,
    process::ExitCode,
};

use checks::{citations, coverage, diagrams, ledger, links, prose, site, surface};
use report::{escape, Refusal, Report};

const FILE_LIMIT: usize = 512;

const USAGE: &str = "\
Usage:
  stratum-explainer ledger --repo DIR [--json] LEDGER.md
  stratum-explainer citations --docs DIR --repo DIR [--all] [--json]
  stratum-explainer links --docs DIR [--json]
  stratum-explainer prose [--allow FILE] [--json] FILE.md...
  stratum-explainer coverage --docs DIR --repo DIR [--dirs DIR]...
      [--routes FILE]... [--compose FILE]... [--records DIR]...
      [--omit NAME]... [--json]
  stratum-explainer surface --repo DIR [--words N] [--json]
  stratum-explainer diagrams --repo DIR [--dir DIR] [--json]
  stratum-explainer site --docs DIR --out NEW_DIR --title TEXT
      [--lang TAG] [--revision TEXT] [--json]
  stratum-explainer --help | --version

ledger     Print the lines that each `path:3-5` in a ledger names.
citations  Look for the name each [words](src:path#L3-L5) gives in the
           lines it cites. It finds names; it does not judge claims.
links      Follow every local link, picture and heading fragment.
prose      List phrases about the making of a text, and filler.
coverage   List parts of the system that no document mentions.
surface    List pages, endpoints and screen words of a web interface.
diagrams   List diagram sources and what they say they were drawn from.
site       Build HTML pages in a new directory.

--dirs, --routes, --compose, --records and --dir are relative to --repo.
Exit status 0: nothing found. 1: something to look at. 2: refused, or the
report could not be written. Nothing is started or fetched, and only
`site` writes files.
";

fn main() -> ExitCode {
    let args: Vec<String> = match env::args_os()
        .skip(1)
        .map(|a| a.into_string())
        .collect::<Result<_, _>>()
    {
        Ok(args) => args,
        Err(_) => return refuse(&Refusal("an argument is not UTF-8".to_owned())),
    };
    match args.first().map(String::as_str) {
        Some("--help" | "-h" | "help") => return emit(USAGE).err().unwrap_or(ExitCode::SUCCESS),
        Some("--version" | "-V") => {
            let line = format!("stratum-explainer {}\n", env!("CARGO_PKG_VERSION"));
            return emit(&line).err().unwrap_or(ExitCode::SUCCESS);
        }
        _ => {}
    }
    let (report, json) = match run(&args) {
        Ok(done) => done,
        Err(refusal) => return refuse(&refusal),
    };
    let printed = if json {
        report::json(&report.json)
    } else {
        report.text
    };
    if let Err(code) = emit(&printed) {
        return code;
    }
    if report.findings > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// Say why nothing was done. The result of the write is ignored on
/// purpose: a full or closed standard error must not become a panic.
fn refuse(refusal: &Refusal) -> ExitCode {
    let _ = writeln!(
        io::stderr(),
        "stratum-explainer: {} (--help lists the subcommands)",
        refusal.0
    );
    ExitCode::from(2)
}

/// Write the whole report to standard output. The descriptor is written to
/// directly, because the standard library's handle reports a write to a
/// bad descriptor as a success. A standard output that was closed before
/// the command started cannot be told apart from `/dev/null`, which Rust's
/// runtime opens in its place.
fn emit(text: &str) -> Result<(), ExitCode> {
    io::stdout()
        .as_fd()
        .try_clone_to_owned()
        .map(File::from)
        .and_then(|mut out| out.write_all(text.as_bytes()))
        .map_err(|e| {
            refuse(&Refusal(format!(
                "cannot write to standard output: {}",
                e.kind()
            )))
        })
}

/// The options of one subcommand after they are read.
struct Options<'a> {
    values: Vec<(&'a str, &'a str)>,
    switches: Vec<&'a str>,
    rest: Vec<&'a str>,
}

impl<'a> Options<'a> {
    /// Read `args` against the options a subcommand has: those with a value
    /// that may be given once, those that repeat, and those without one.
    fn read(
        args: &'a [String],
        once: &[&str],
        many: &[&str],
        switches: &[&str],
        rest: bool,
    ) -> Result<Self, Refusal> {
        let mut read = Self {
            values: Vec::new(),
            switches: Vec::new(),
            rest: Vec::new(),
        };
        let mut args = args.iter().map(String::as_str);
        let mut options = true;
        while let Some(arg) = args.next() {
            if options && arg == "--" {
                options = false;
            } else if options && arg.starts_with('-') {
                let (name, joined) = match arg.split_once('=') {
                    Some((name, value)) => (name, Some(value)),
                    None => (arg, None),
                };
                if switches.contains(&name) && joined.is_none() {
                    read.switches.push(name);
                } else if once.contains(&name) || many.contains(&name) {
                    if once.contains(&name) && read.one(name).is_some() {
                        return Err(Refusal(format!("{name} is given twice")));
                    }
                    let value = joined
                        .or_else(|| args.next())
                        .filter(|v| !v.is_empty())
                        .ok_or_else(|| Refusal(format!("{name} needs a value")))?;
                    read.values.push((name, value));
                } else {
                    return Err(Refusal(format!("unknown option {}", escape(arg))));
                }
            } else if rest {
                read.rest.push(arg);
            } else {
                return Err(Refusal(format!("unexpected argument {}", escape(arg))));
            }
        }
        if read.rest.len() > FILE_LIMIT || read.values.len() > FILE_LIMIT {
            return Err(Refusal(format!("more than {FILE_LIMIT} arguments")));
        }
        Ok(read)
    }

    fn one(&self, name: &str) -> Option<&'a str> {
        self.values
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| *v)
    }
    fn need(&self, name: &str) -> Result<&'a str, Refusal> {
        self.one(name)
            .ok_or_else(|| Refusal(format!("{name} is required")))
    }
    fn all(&self, name: &str) -> Vec<&'a str> {
        self.values
            .iter()
            .filter(|(n, _)| *n == name)
            .map(|(_, v)| *v)
            .collect()
    }
    fn has(&self, name: &str) -> bool {
        self.switches.contains(&name)
    }
}

fn run(args: &[String]) -> Result<(Report, bool), Refusal> {
    let Some((command, args)) = args.split_first() else {
        return Err(Refusal("no subcommand".to_owned()));
    };
    let (report, options) = match command.as_str() {
        "ledger" => {
            let o = Options::read(args, &["--repo"], &[], &["--json"], true)?;
            let [file] = o.rest[..] else {
                return Err(Refusal("ledger reads one LEDGER.md".to_owned()));
            };
            (ledger::run(file, o.need("--repo")?)?, o)
        }
        "citations" => {
            let o = Options::read(
                args,
                &["--docs", "--repo"],
                &[],
                &["--all", "--json"],
                false,
            )?;
            (
                citations::run(o.need("--docs")?, o.need("--repo")?, o.has("--all"))?,
                o,
            )
        }
        "links" => {
            let o = Options::read(args, &["--docs"], &[], &["--json"], false)?;
            (links::run(o.need("--docs")?)?, o)
        }
        "prose" => {
            let o = Options::read(args, &["--allow"], &[], &["--json"], true)?;
            if o.rest.is_empty() {
                return Err(Refusal("prose needs at least one FILE.md".to_owned()));
            }
            (prose::run(&o.rest, o.one("--allow"))?, o)
        }
        "coverage" => {
            let many = ["--dirs", "--routes", "--compose", "--records", "--omit"];
            let o = Options::read(args, &["--docs", "--repo"], &many, &["--json"], false)?;
            let places = coverage::Places {
                dirs: o.all("--dirs"),
                routes: o.all("--routes"),
                compose: o.all("--compose"),
                records: o.all("--records"),
                omit: o.all("--omit"),
            };
            (
                coverage::run(o.need("--docs")?, o.need("--repo")?, &places)?,
                o,
            )
        }
        "surface" => {
            let o = Options::read(args, &["--repo", "--words"], &[], &["--json"], false)?;
            let most = match o.one("--words") {
                None => 40,
                Some(n) => n
                    .parse()
                    .ok()
                    .filter(|n| (1..=1000).contains(n))
                    .ok_or_else(|| Refusal("--words is a number from 1 to 1000".to_owned()))?,
            };
            (surface::run(o.need("--repo")?, most)?, o)
        }
        "diagrams" => {
            let o = Options::read(args, &["--repo", "--dir"], &[], &["--json"], false)?;
            (diagrams::run(o.need("--repo")?, o.one("--dir"))?, o)
        }
        "site" => {
            let once = ["--docs", "--out", "--title", "--lang", "--revision"];
            let o = Options::read(args, &once, &[], &["--json"], false)?;
            let lang = o.one("--lang").unwrap_or("en");
            let tag = lang.len() <= 35
                && lang
                    .split('-')
                    .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric()));
            if !tag {
                return Err(Refusal("--lang is a language tag such as en-GB".to_owned()));
            }
            let labels = site::Labels {
                title: o.need("--title")?,
                lang,
                revision: o.one("--revision"),
            };
            (site::run(o.need("--docs")?, o.need("--out")?, &labels)?, o)
        }
        other => return Err(Refusal(format!("unknown subcommand {}", escape(other)))),
    };
    let json = options.has("--json");
    Ok((report, json))
}
