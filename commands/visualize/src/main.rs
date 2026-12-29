//! `stratum-visualize`: see the crate documentation and `README.md`.

use std::env;
use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, ExitCode};
use stratum_safe_io::{errln, out, outln};
use stratum_visualize::{
    browser, check_node, destinations, home, list_files, manuals, narrowed, node, node_version,
    notices, pin, refusal, tree_notices, verify_home, without_node_overrides, writes_outside,
    TOOLS,
};

const USAGE: &str = "usage: stratum-visualize info
       stratum-visualize TOOL [ARGUMENTS]   start one of the staged Visualize scripts (info lists them)
       stratum-visualize manual [NAME]      list the upstream manuals, or print one
       stratum-visualize notices            print the licence notices that go with a lesson
       stratum-visualize notices tree       print the notices the staged tree's packages lack
       stratum-visualize files FOLDER       list a lesson folder's files with media type, size and SHA-256
       stratum-visualize glb inspect FILE.glb            say what a binary glTF file holds
       stratum-visualize glb convert FILE.glb --out FOLDER/NAME.part.mjs
                                            write its triangles as a module a lesson's scene imports";

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let Some(first) = args.next() else {
        errln!("{USAGE}");
        return ExitCode::from(2);
    };
    let rest: Vec<OsString> = args.collect();
    let Some(first) = first.to_str().map(str::to_owned) else {
        errln!("{USAGE}");
        return ExitCode::from(2);
    };
    match run(&first, &rest) {
        Ok(code) => code,
        Err(message) => {
            errln!("stratum-visualize: {message}");
            ExitCode::from(1)
        }
    }
}

fn run(first: &str, rest: &[OsString]) -> Result<ExitCode, String> {
    match first {
        "-h" | "--help" | "help" => {
            outln!("{USAGE}")?;
            Ok(ExitCode::SUCCESS)
        }
        "info" => info(),
        "files" => {
            let [folder] = rest else {
                return Err("files takes one folder".into());
            };
            let listed = list_files(Path::new(folder))?;
            outln!(
                "{}",
                serde_json::to_string_pretty(&listed).map_err(|e| e.to_string())?
            )?;
            Ok(ExitCode::SUCCESS)
        }
        "notices" => {
            let home = staged()?;
            match rest {
                [] => out!("{}", notices(&home)?)?,
                [what] if what == "tree" => out!("{}", tree_notices(&home)?)?,
                _ => return Err("notices takes nothing, or `tree`".into()),
            }
            Ok(ExitCode::SUCCESS)
        }
        "manual" => manual(rest),
        "glb" => {
            // The tree is not needed and not checked: nothing of it is run.
            // When there is one, the module is still kept out of it.
            let home = stratum_visualize::home().ok();
            let cwd = env::current_dir().map_err(|e| format!("the current directory: {e}"))?;
            outln!(
                "{}",
                stratum_visualize::glb::command(rest, home.as_deref(), &cwd)?
            )?;
            Ok(ExitCode::SUCCESS)
        }
        name => tool(name, rest),
    }
}

fn staged() -> Result<std::path::PathBuf, String> {
    let home = home()?;
    verify_home(&home)?;
    Ok(home)
}

fn unsupported_allowed() -> bool {
    env::var_os("VISUALIZE_UNSUPPORTED_NODE").is_some_and(|v| v == "1")
}

fn info() -> Result<ExitCode, String> {
    outln!(
        "pinned: Visualize {} at {} ({})",
        pin("version"),
        pin("commit"),
        pin("repository")
    )?;
    let mut ready = true;
    match staged() {
        Ok(home) => outln!("staged: {}", home.display())?,
        Err(why) => {
            ready = false;
            outln!("staged: no ({why})")?;
        }
    }
    let node = node();
    match node_version(&node) {
        Ok(version) => match check_node(&version, unsupported_allowed()) {
            Ok(None) => outln!("node: {version}")?,
            Ok(Some(warning)) => outln!("node: {version} (unsupported: {warning})")?,
            Err(why) => {
                ready = false;
                outln!("node: no ({why})")?;
            }
        },
        Err(why) => {
            ready = false;
            outln!("node: no ({why})")?;
        }
    }
    match browser() {
        Some(path) => outln!("browser: {}", path.display())?,
        None => outln!(
            "browser: none found (set CHROME_PATH). critique and check-studio will stop; pages still build"
        )?,
    }
    outln!("narration: not published here. Lessons are silent, with captions")?;
    outln!("glb: `glb inspect` and `glb convert` are part of this command and need neither the tree nor Node")?;
    outln!("tools:")?;
    for tool in TOOLS {
        outln!(
            "  {:<17} {}{}",
            tool.name,
            tool.does,
            if tool.browser { " [browser]" } else { "" }
        )?;
    }
    Ok(if ready {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn manual(rest: &[OsString]) -> Result<ExitCode, String> {
    let home = staged()?;
    let all = manuals(&home)?;
    match rest {
        [] => {
            for (name, _) in &all {
                outln!("{name}")?;
            }
            Ok(ExitCode::SUCCESS)
        }
        [name] => {
            let name = name.to_string_lossy();
            let (_, path) = all
                .iter()
                .find(|(known, _)| *known == name)
                .ok_or_else(|| {
                    format!("no manual named {name}; run manual with no name for the list")
                })?;
            errln!(
                "stratum-visualize: this is the upstream project's text. Where it says `node <skill>/scripts/NAME.mjs`, run `stratum-visualize NAME`. Setup, narration, usage receipts, the live server, the MCP server and publishing are not offered here."
            );
            out!(
                "{}",
                std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?
            )?;
            Ok(ExitCode::SUCCESS)
        }
        _ => Err("manual takes at most one name".into()),
    }
}

fn tool(name: &str, rest: &[OsString]) -> Result<ExitCode, String> {
    if let Some(why) = refusal(name) {
        return Err(format!("{name} is not offered here: {why}"));
    }
    if !TOOLS.iter().any(|tool| tool.name == name) {
        return Err(format!(
            "{name} is not a tool offered here; `stratum-visualize info` lists them"
        ));
    }
    narrowed(name, rest)?;
    // Before the tree is looked for: a path that is not UTF-8.
    destinations(name, rest)?;
    let home = staged()?;
    let cwd = env::current_dir().map_err(|e| format!("the current directory: {e}"))?;
    writes_outside(name, rest, &home, &cwd)?;
    let node = node();
    let version = node_version(&node)?;
    if let Some(warning) = check_node(&version, unsupported_allowed())? {
        errln!("stratum-visualize: {warning}");
    }
    let script = home.join("scripts").join(format!("{name}.mjs"));
    if !script.is_file() {
        return Err(format!(
            "{} is missing from the staged tree",
            script.display()
        ));
    }
    let mut command = Command::new(&node);
    without_node_overrides(&mut command).arg(&script).args(rest);
    start(command)
}

/// Replaces this process with the tool, so its exit status and signals are
/// the tool's own.
#[cfg(unix)]
fn start(mut command: Command) -> Result<ExitCode, String> {
    use std::os::unix::process::CommandExt;
    Err(format!("cannot start Node: {}", command.exec()))
}

#[cfg(not(unix))]
fn start(mut command: Command) -> Result<ExitCode, String> {
    let status = command
        .status()
        .map_err(|e| format!("cannot start Node: {e}"))?;
    Ok(ExitCode::from(
        u8::try_from(status.code().unwrap_or(1)).unwrap_or(1),
    ))
}
