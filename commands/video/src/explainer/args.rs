//! A tiny `--flag value` parser shared by the walkthrough tools.
//!
//! Every flag takes exactly one value (which may start with `-`, as `--bed-lufs -38` does).
//! Unknown flags, stray positionals and repeated flags are errors.
use std::{collections::BTreeMap, error::Error, ffi::OsString, str::FromStr};

/// What a flag accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    /// May appear once.
    Single(&'static str),
}

impl Flag {
    fn name(self) -> &'static str {
        match self {
            Flag::Single(name) => name,
        }
    }
}

/// Parsed flags.
#[derive(Clone, Debug, Default)]
pub struct Args {
    values: BTreeMap<String, Vec<String>>,
}

/// Whether the arguments ask for help.
#[must_use]
pub fn wants_help(raw: &[OsString]) -> bool {
    raw.iter().any(|a| a == "--help" || a == "-h")
}

impl Args {
    /// Parse `raw` against the accepted `flags`.
    ///
    /// # Errors
    ///
    /// Fails on a non-UTF-8 argument, an unknown flag, a missing value, or a repeated
    /// single-use flag.
    ///
    /// ```
    /// use stratum_video::explainer::args::{Args, Flag};
    /// let raw = ["--plan", "p.json", "--bed-lufs", "-38"].map(std::ffi::OsString::from);
    /// let args = Args::parse(raw.to_vec(), &[Flag::Single("--plan"), Flag::Single("--bed-lufs")])?;
    /// assert_eq!(args.get("--plan"), Some("p.json"));
    /// assert_eq!(args.number::<f64>("--bed-lufs")?, Some(-38.0));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn parse(raw: Vec<OsString>, flags: &[Flag]) -> Result<Self, Box<dyn Error>> {
        let mut values: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut iter = raw.into_iter();
        while let Some(arg) = iter.next() {
            let arg = arg.into_string().map_err(|_| "arguments must be UTF-8")?;
            if !flags.iter().any(|f| f.name() == arg) {
                return Err(format!("unknown argument {arg:?}; see --help").into());
            }
            let value = iter
                .next()
                .ok_or_else(|| format!("{arg} needs a value"))?
                .into_string()
                .map_err(|_| "arguments must be UTF-8")?;
            let slot = values.entry(arg.clone()).or_default();
            if !slot.is_empty() {
                return Err(format!("{arg} given more than once").into());
            }
            slot.push(value);
        }
        Ok(Self { values })
    }

    /// The value of a single-use flag, if given.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.values
            .get(name)
            .and_then(|v| v.first())
            .map(String::as_str)
    }

    /// The value of a flag that must be present.
    ///
    /// # Errors
    ///
    /// Fails naming the flag when it is absent.
    pub fn require(&self, name: &str) -> Result<&str, Box<dyn Error>> {
        self.get(name)
            .ok_or_else(|| format!("{name} is required; see --help").into())
    }

    /// A flag parsed as a number.
    ///
    /// # Errors
    ///
    /// Fails naming the flag when the value does not parse.
    pub fn number<T: FromStr>(&self, name: &str) -> Result<Option<T>, Box<dyn Error>> {
        self.get(name)
            .map(|v| {
                v.parse::<T>()
                    .map_err(|_| format!("{name}: {v:?} is not a valid number").into())
            })
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn negative_values_are_values() {
        let a = Args::parse(os(&["--x", "-3"]), &[Flag::Single("--x")]).unwrap();
        assert_eq!(a.number::<f64>("--x").unwrap(), Some(-3.0));
    }

    #[test]
    fn unknown_missing_and_repeated_are_errors() {
        let flags = [Flag::Single("--x")];
        assert!(Args::parse(os(&["--z", "1"]), &flags).is_err());
        assert!(Args::parse(os(&["--x"]), &flags).is_err());
        assert!(Args::parse(os(&["--x", "1", "--x", "2"]), &flags).is_err());
        let a = Args::parse(os(&[]), &flags).unwrap();
        assert!(a.require("--x").is_err());
    }

    #[test]
    fn a_bad_number_names_the_flag() {
        let a = Args::parse(os(&["--x", "abc"]), &[Flag::Single("--x")]).unwrap();
        assert!(
            a.number::<f64>("--x")
                .unwrap_err()
                .to_string()
                .contains("--x")
        );
    }
}
