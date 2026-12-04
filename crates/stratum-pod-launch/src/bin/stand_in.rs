//! Stand-in pod server for the launcher's tests.
//!
//! Prints each argument after `argv[0]` as `arg=<value>`, then every
//! environment variable as `env=<name>=<value>`, sorted, one per line, and
//! exits 0. It is a Rust binary rather than a shell script because a shell
//! adds variables of its own and needs `PATH` to find `env` and `sort`.

use std::env;
use std::io::{self, Write as _};

fn main() -> io::Result<()> {
    let mut out = io::stdout().lock();
    for arg in env::args_os().skip(1) {
        writeln!(out, "arg={}", arg.to_string_lossy())?;
    }
    let mut vars: Vec<String> = env::vars_os()
        .map(|(name, value)| format!("{}={}", name.to_string_lossy(), value.to_string_lossy()))
        .collect();
    vars.sort();
    for var in vars {
        writeln!(out, "env={var}")?;
    }
    out.flush()
}
