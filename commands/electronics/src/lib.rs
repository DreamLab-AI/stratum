//! Read what ngspice writes: its ASCII raw file and its log.
//!
//! The command in this package runs ngspice; this library only parses the
//! results, so it can be tested without ngspice.

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// The ngspice release this package was checked against.
pub const CHECKED_NGSPICE: &str = "47";

/// One analysis in a raw file: an operating point, a sweep or a transient.
#[derive(Debug, Clone, PartialEq)]
pub struct Plot {
    /// The analysis as ngspice names it, such as `Transient Analysis`.
    pub name: String,
    /// Whether the values are complex (an AC analysis).
    pub complex: bool,
    /// The quantities recorded, the swept one first.
    pub variables: Vec<Variable>,
    /// One row for each point; each row holds a value for each variable.
    pub rows: Vec<Vec<Value>>,
}

/// A recorded quantity.
#[derive(Debug, Clone, PartialEq)]
pub struct Variable {
    /// Its name, such as `v(out)`.
    pub name: String,
    /// Its kind as ngspice names it: `voltage`, `current`, `time`, `frequency`.
    pub kind: String,
}

/// A real value, or the real and imaginary parts of a complex one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Value {
    pub re: f64,
    pub im: f64,
}

impl Value {
    /// The value's size: itself when real, its modulus when complex.
    pub fn magnitude(self, complex: bool) -> f64 {
        if complex {
            self.re.hypot(self.im)
        } else {
            self.re
        }
    }
}

fn number(text: &str) -> Result<f64> {
    text.trim()
        .parse()
        .map_err(|_| anyhow!("{text:?} is not a number"))
}

fn value(text: &str, complex: bool) -> Result<Value> {
    if complex {
        let (re, im) = text
            .split_once(',')
            .ok_or_else(|| anyhow!("{text:?} is not a complex value"))?;
        Ok(Value {
            re: number(re)?,
            im: number(im)?,
        })
    } else {
        Ok(Value {
            re: number(text)?,
            im: 0.0,
        })
    }
}

/// Parse an ASCII raw file, which may hold several analyses.
///
/// A binary raw file is refused: its header is the same, but its values
/// follow a `Binary:` line.
pub fn parse_raw(text: &str) -> Result<Vec<Plot>> {
    let mut plots = Vec::new();
    let mut lines = text.lines().enumerate().peekable();
    while let Some((at, line)) = lines.next() {
        let Some(name) = line.strip_prefix("Plotname:") else {
            continue;
        };
        let mut complex = false;
        let mut count = None;
        let mut points = None;
        // Header fields, up to the variable list.
        for (_, line) in lines.by_ref() {
            if let Some(flags) = line.strip_prefix("Flags:") {
                complex = flags.split_whitespace().any(|flag| flag == "complex");
            } else if let Some(n) = line.strip_prefix("No. Variables:") {
                count = Some(n.trim().parse::<usize>().context("variable count")?);
            } else if let Some(n) = line.strip_prefix("No. Points:") {
                points = Some(n.trim().parse::<usize>().context("point count")?);
            } else if line.starts_with("Variables:") {
                break;
            }
        }
        let count = count.with_context(|| format!("line {}: no variable count", at + 1))?;
        let points = points.with_context(|| format!("line {}: no point count", at + 1))?;
        if count == 0 {
            bail!("line {}: an analysis with no variables", at + 1);
        }
        let mut variables = Vec::with_capacity(count);
        for _ in 0..count {
            let (_, line) = lines.next().context("the variable list is cut short")?;
            let mut fields = line.split_whitespace();
            let (Some(_index), Some(name), Some(kind)) =
                (fields.next(), fields.next(), fields.next())
            else {
                bail!("{line:?} is not a variable line");
            };
            variables.push(Variable {
                name: name.to_owned(),
                kind: kind.to_owned(),
            });
        }
        match lines.next() {
            Some((_, line)) if line.starts_with("Values:") => {}
            Some((_, line)) if line.starts_with("Binary:") => {
                bail!("the raw file is binary; this reader takes the ASCII form")
            }
            _ => bail!("no values follow the variable list"),
        }
        let mut rows = Vec::with_capacity(points);
        for point in 0..points {
            let mut row = Vec::with_capacity(count);
            while row.len() < count {
                let (_, line) = lines
                    .next()
                    .with_context(|| format!("the values stop at point {point}"))?;
                let mut fields = line.split_whitespace();
                let Some(mut field) = fields.next() else {
                    continue; // a blank line between points
                };
                if row.is_empty() {
                    // The first line of a point starts with its index.
                    field = fields
                        .next()
                        .with_context(|| format!("point {point} has no value"))?;
                }
                row.push(value(field, complex)?);
            }
            rows.push(row);
        }
        plots.push(Plot {
            name: name.trim().to_owned(),
            complex,
            variables,
            rows,
        });
    }
    Ok(plots)
}

/// What a run's log says, apart from the simulator's own chatter.
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Log {
    /// The simulator's version, from its banner.
    pub version: Option<String>,
    /// Results of `.measure` lines, by name.
    pub measurements: BTreeMap<String, f64>,
    /// Lines the simulator marked as warnings.
    pub warnings: Vec<String>,
    /// Lines the simulator marked as errors, or that say a run was abandoned.
    pub errors: Vec<String>,
}

/// Phrases that mean an analysis did not finish, whatever the line starts with.
const FAILURES: [&str; 5] = [
    "simulation(s) aborted",
    "timestep too small",
    "singular matrix",
    "iteration limit reached",
    "failed!",
];

/// Pick the version, measurements, warnings and errors out of a log.
pub fn parse_log(text: &str) -> Log {
    let mut log = Log::default();
    let mut measuring = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("Circuit:") {
            continue; // the simulator's echo of the netlist's title, not a diagnostic
        }
        if log.version.is_none() {
            if let Some(rest) = trimmed.strip_prefix("** ngspice-") {
                let version: String = rest.chars().take_while(|c| !c.is_whitespace()).collect();
                log.version = Some(version);
            }
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("error") || FAILURES.iter().any(|phrase| lower.contains(phrase)) {
            log.errors.push(trimmed.to_owned());
            continue;
        }
        if lower.starts_with("warning") {
            log.warnings.push(trimmed.to_owned());
            continue;
        }
        if trimmed.starts_with("Measurements for") {
            measuring = true;
            continue;
        }
        if measuring {
            // `name = value`, optionally followed by `targ=` and `trig=`.
            let mut fields = trimmed.split_whitespace();
            if let (Some(name), Some("="), Some(found)) =
                (fields.next(), fields.next(), fields.next())
            {
                if let Ok(found) = found.parse::<f64>() {
                    log.measurements.insert(name.to_ascii_lowercase(), found);
                    continue;
                }
            }
        }
    }
    log
}

/// A bound a result must fall within: `NAME=LOW..HIGH`, either end optional.
#[derive(Debug, Clone, PartialEq)]
pub struct Expectation {
    pub name: String,
    pub low: Option<f64>,
    pub high: Option<f64>,
}

impl std::str::FromStr for Expectation {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        // The name may itself hold `=`-free brackets, as in `v(out)`.
        let (name, range) = text
            .rsplit_once('=')
            .ok_or_else(|| anyhow!("write an expectation as NAME=LOW..HIGH"))?;
        let (low, high) = range
            .split_once("..")
            .ok_or_else(|| anyhow!("write the range as LOW..HIGH, LOW.. or ..HIGH"))?;
        let bound = |text: &str| -> Result<Option<f64>> {
            if text.is_empty() {
                return Ok(None);
            }
            let found = number(text)?;
            if !found.is_finite() {
                bail!("{text:?} is not a finite number");
            }
            Ok(Some(found))
        };
        let (low, high) = (bound(low)?, bound(high)?);
        if name.trim().is_empty() {
            bail!("an expectation needs a name");
        }
        match (low, high) {
            (None, None) => bail!("an expectation needs at least one bound"),
            (Some(low), Some(high)) if low > high => bail!("the lower bound exceeds the upper"),
            _ => {}
        }
        Ok(Self {
            name: name.trim().to_ascii_lowercase(),
            low,
            high,
        })
    }
}

/// The outcome of one expectation.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Checked {
    pub name: String,
    pub low: Option<f64>,
    pub high: Option<f64>,
    /// The value found, or nothing when no result has that name.
    pub value: Option<f64>,
    pub ok: bool,
}

/// Look `name` up: a measurement first, else a quantity of an analysis that
/// has exactly one point (an operating point).
pub fn lookup(name: &str, log: &Log, plots: &[Plot]) -> Option<f64> {
    if let Some(found) = log.measurements.get(name) {
        return Some(*found);
    }
    plots
        .iter()
        .filter(|plot| plot.rows.len() == 1 && !plot.complex)
        .find_map(|plot| {
            let at = plot
                .variables
                .iter()
                .position(|variable| variable.name.eq_ignore_ascii_case(name))?;
            Some(plot.rows[0][at].re)
        })
}

/// Check every expectation. A missing or non-finite result fails.
pub fn check(expectations: &[Expectation], log: &Log, plots: &[Plot]) -> Vec<Checked> {
    expectations
        .iter()
        .map(|expectation| {
            let value = lookup(&expectation.name, log, plots);
            let ok = value.is_some_and(|found| {
                found.is_finite()
                    && expectation.low.is_none_or(|low| found >= low)
                    && expectation.high.is_none_or(|high| found <= high)
            });
            Checked {
                name: expectation.name.clone(),
                low: expectation.low,
                high: expectation.high,
                value,
                ok,
            }
        })
        .collect()
}

/// A summary of one quantity over an analysis.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Span {
    pub name: String,
    pub kind: String,
    /// Smallest, largest and final value; the modulus when complex.
    pub min: f64,
    pub max: f64,
    pub last: f64,
}

/// Summarise each quantity of an analysis.
pub fn spans(plot: &Plot) -> Vec<Span> {
    plot.variables
        .iter()
        .enumerate()
        .map(|(at, variable)| {
            let mut values = plot.rows.iter().map(|row| row[at].magnitude(plot.complex));
            let first = values.next().unwrap_or(f64::NAN);
            let (min, max, last) = values.fold((first, first, first), |(min, max, _), found| {
                (min.min(found), max.max(found), found)
            });
            Span {
                name: variable.name.clone(),
                kind: variable.kind.clone(),
                min,
                max,
                last,
            }
        })
        .collect()
}

fn csv_field(name: &str) -> String {
    if name.contains([',', '"', '\n']) {
        format!("\"{}\"", name.replace('"', "\"\""))
    } else {
        name.to_owned()
    }
}

/// An analysis as CSV: one column for each real quantity, and for a complex
/// analysis a real swept column followed by `.re` and `.im` columns.
pub fn csv(plot: &Plot) -> String {
    let mut out = String::new();
    let mut header = Vec::new();
    for (at, variable) in plot.variables.iter().enumerate() {
        if plot.complex && at > 0 {
            header.push(csv_field(&format!("{}.re", variable.name)));
            header.push(csv_field(&format!("{}.im", variable.name)));
        } else {
            header.push(csv_field(&variable.name));
        }
    }
    out.push_str(&header.join(","));
    out.push('\n');
    for row in &plot.rows {
        for (at, found) in row.iter().enumerate() {
            if at > 0 {
                out.push(',');
            }
            if plot.complex && at > 0 {
                let _ = write!(out, "{:e},{:e}", found.re, found.im);
            } else {
                let _ = write!(out, "{:e}", found.re);
            }
        }
        out.push('\n');
    }
    out
}

/// A file name for an analysis: `transient-analysis`, with `-2` and so on
/// appended when a netlist runs the same kind twice.
pub fn file_stems(plots: &[Plot]) -> Vec<String> {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    plots
        .iter()
        .map(|plot| {
            let mut stem: String = plot
                .name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() {
                        c.to_ascii_lowercase()
                    } else {
                        '-'
                    }
                })
                .collect();
            while stem.contains("--") {
                stem = stem.replace("--", "-");
            }
            let stem = stem.trim_matches('-').to_owned();
            let stem = if stem.is_empty() {
                "analysis".to_owned()
            } else {
                stem
            };
            let count = seen.entry(stem.clone()).or_insert(0);
            *count += 1;
            if *count == 1 {
                stem
            } else {
                format!("{stem}-{count}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &str = "Title: rc low-pass\nDate: x\nPlotname: AC Analysis\nFlags: complex\nNo. Variables: 2\nNo. Points: 2\nVariables:\n\t0\tfrequency\tfrequency grid=3\n\t1\tv(out)\tvoltage\nValues:\n 0\t1.0e+01,0.0e+00\n\t3.0e+00,-4.0e+00\n\n 1\t1.0e+02,0.0e+00\n\t6.0e-01,8.0e-01\n\nTitle: rc low-pass\nPlotname: Operating Point\nFlags: real\nNo. Variables: 2\nNo. Points: 1\nVariables:\n\t0\tv(in)\tvoltage\n\t1\tv(out)\tvoltage\nValues:\n 0\t5.0e+00\n\t2.5e+00\n\n";

    #[test]
    fn a_raw_file_with_two_analyses_is_read() {
        let plots = parse_raw(RAW).unwrap();
        assert_eq!(plots.len(), 2);
        assert_eq!(plots[0].name, "AC Analysis");
        assert!(plots[0].complex);
        assert_eq!(plots[0].rows.len(), 2);
        assert_eq!(plots[0].rows[0][1], Value { re: 3.0, im: -4.0 });
        assert_eq!(plots[1].variables[1].name, "v(out)");
        assert_eq!(plots[1].rows[0][1].re, 2.5);
        let found = spans(&plots[0]);
        assert_eq!((found[1].min, found[1].max, found[1].last), (1.0, 5.0, 1.0));
    }

    #[test]
    fn a_cut_or_binary_raw_file_is_refused() {
        let cut = &RAW[..RAW.find(" 1\t1.0e+02").unwrap()];
        assert!(parse_raw(cut).is_err());
        let binary = RAW.replace("Values:", "Binary:");
        assert!(parse_raw(&binary)
            .unwrap_err()
            .to_string()
            .contains("binary"));
        assert!(parse_raw("Plotname: x\nNo. Points: 1\nVariables:\n").is_err());
        assert_eq!(parse_raw("nothing here\n").unwrap(), Vec::new());
    }

    #[test]
    fn a_log_gives_version_measurements_warnings_and_errors() {
        let log = parse_log(
            "** ngspice-47 : Circuit level simulation program\n\
             Circuit: an amp that failed! with a singular matrix error\n\
             Warning: 'r1 in out' is not a valid resistor instance line, ignored!\n\
             No. of Data Rows : 41\n\
             \x20 Measurements for AC Analysis\n\
             gain1k              =  -1.44507e+00\n\
             trise               =  2.19585e-04 targ=  2.30187e-04 trig=  1.06020e-05\n\
             Error: measure  late  (trig) : out of interval\n\
             meas tran late trig v(out) val=2 rise=1 targ v(out) val=3 rise=1 failed!\n\
             doAnalyses: Timestep too small\n",
        );
        assert_eq!(log.version.as_deref(), Some("47"));
        assert_eq!(log.measurements["gain1k"], -1.44507);
        assert_eq!(log.measurements["trise"], 2.19585e-4);
        assert_eq!(log.measurements.len(), 2);
        assert_eq!(log.warnings.len(), 1);
        assert_eq!(log.errors.len(), 3);
    }

    #[test]
    fn expectations_are_parsed_and_checked() {
        let plots = parse_raw(RAW).unwrap();
        let mut log = Log::default();
        log.measurements.insert("gain1k".into(), -1.445);
        let wanted: Vec<Expectation> = [
            "gain1k=-2..-1",
            "V(OUT)=2.4..2.6",
            "gain1k=0..",
            "absent=..1",
        ]
        .iter()
        .map(|text| text.parse().unwrap())
        .collect();
        let checked = check(&wanted, &log, &plots);
        assert_eq!(
            checked.iter().map(|c| c.ok).collect::<Vec<_>>(),
            [true, true, false, false]
        );
        assert_eq!(checked[1].value, Some(2.5));
        assert_eq!(checked[3].value, None);
        for bad in [
            "gain",
            "gain=1",
            "gain=..",
            "gain=2..1",
            "=1..2",
            "gain=a..b",
            "gain=nan..1",
        ] {
            assert!(bad.parse::<Expectation>().is_err(), "{bad}");
        }
    }

    #[test]
    fn csv_and_file_names() {
        let plots = parse_raw(RAW).unwrap();
        assert_eq!(
            csv(&plots[0]),
            "frequency,v(out).re,v(out).im\n1e1,3e0,-4e0\n1e2,6e-1,8e-1\n"
        );
        assert_eq!(csv(&plots[1]), "v(in),v(out)\n5e0,2.5e0\n");
        let mut three = plots.clone();
        three.push(plots[0].clone());
        assert_eq!(
            file_stems(&three),
            ["ac-analysis", "operating-point", "ac-analysis-2"]
        );
    }
}
