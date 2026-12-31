//! Skill modules (`build --module`) and the modules this repository
//! publishes under `skills/` (contract cases SM1 to SM12 in
//! `docs/expectations/skill-modules.md`).

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stratum-skills"))
        .args(args)
        .env_remove("STRATUM_SKILLS_MEMBER_STORE")
        .env_remove("RUST_BACKTRACE")
        .env_remove("RUST_LIB_BACKTRACE")
        .output()
        .expect("run stratum-skills")
}

fn text(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Writes a module (or a source directory with its catalogue) holding the
/// named skills, each `action = "keep"` unless `action` says otherwise.
fn skills(dir: &Path, names: &[&str], action: &str, body: &str) {
    let mut catalogue = String::new();
    for name in names {
        fs::create_dir_all(dir.join(name)).expect("mkdir");
        fs::write(
            dir.join(name).join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {body}\n---\n{body}\n"),
        )
        .expect("write");
        writeln!(
            catalogue,
            "[[skill]]\nname = \"{name}\"\naction = \"{action}\"\nclass = \"prompt\"\n"
        )
        .expect("write to a string");
    }
    fs::write(dir.join("catalogue.toml"), catalogue).expect("write");
}

/// The names in a built store's index, in order.
fn index(store: &Path) -> Vec<String> {
    let raw = fs::read_to_string(store.join("index.json")).expect("index");
    let json: serde_json::Value = serde_json::from_str(&raw).expect("json");
    let mut names: Vec<String> = json["skills"]
        .as_array()
        .expect("skills")
        .iter()
        .map(|s| s["name"].as_str().expect("name").to_owned())
        .collect();
    names.sort();
    names
}

fn stored(store: &Path, name: &str) -> String {
    fs::read_to_string(store.join(name).join("SKILL.md")).expect("stored skill")
}

#[test]
fn sm1_modules_alone_make_a_store() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (a, b, out) = (
        tmp.path().join("a"),
        tmp.path().join("b"),
        tmp.path().join("store"),
    );
    skills(&a, &["one", "two"], "keep", "from a");
    skills(&b, &["three"], "keep", "from b");
    let built = run(&[
        "build",
        "--strict",
        "--module",
        text(&a),
        "--module",
        text(&b),
        "--out",
        text(&out),
    ]);
    assert!(built.status.success(), "{}", stderr(&built));
    assert_eq!(index(&out), ["one", "three", "two"]);
    assert!(stored(&out, "three").contains("provenance: node:three"));
}

#[test]
fn sm2_a_build_needs_a_catalogue_or_a_module() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let out = tmp.path().join("store");
    let none = run(&["build", "--out", text(&out)]);
    assert!(!none.status.success());
    let half = run(&["build", "--source", text(tmp.path()), "--out", text(&out)]);
    assert!(!half.status.success(), "a source needs its catalogue");
    assert!(!out.join("index.json").exists());
}

#[test]
fn sm3_two_modules_may_not_offer_one_name() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (a, b, out) = (
        tmp.path().join("a"),
        tmp.path().join("b"),
        tmp.path().join("store"),
    );
    skills(&a, &["one"], "keep", "from a");
    skills(&b, &["one"], "keep", "from b");
    let built = run(&[
        "build",
        "--module",
        text(&a),
        "--module",
        text(&b),
        "--out",
        text(&out),
    ]);
    assert!(!built.status.success());
    let err = stderr(&built);
    assert!(err.contains("one: offered by two modules"), "{err}");
    assert!(!out.join("index.json").exists());
}

#[test]
fn sm4_a_module_adds_to_a_catalogue_and_fills_an_overlay_slot() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (src, module, out) = (
        tmp.path().join("src"),
        tmp.path().join("module"),
        tmp.path().join("store"),
    );
    skills(&src, &["base"], "keep", "from the source");
    fs::OpenOptions::new()
        .append(true)
        .open(src.join("catalogue.toml"))
        .and_then(|mut f| {
            use std::io::Write as _;
            f.write_all(b"[[skill]]\nname = \"slot\"\naction = \"overlay\"\nclass = \"prompt\"\n")
        })
        .expect("append");
    skills(&module, &["slot", "extra"], "keep", "from the module");
    let built = run(&[
        "build",
        "--strict",
        "--source",
        text(&src),
        "--catalogue",
        text(&src.join("catalogue.toml")),
        "--module",
        text(&module),
        "--out",
        text(&out),
    ]);
    assert!(built.status.success(), "{}", stderr(&built));
    assert_eq!(index(&out), ["base", "extra", "slot"]);
    assert!(stored(&out, "slot").contains("from the module"));
}

#[test]
fn sm5_a_module_replaces_a_carried_skill_but_not_a_merged_or_dropped_one() {
    for (decided, replaced) in [("keep", true), ("adapt", true), ("drop", false)] {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (src, module, out) = (
            tmp.path().join("src"),
            tmp.path().join("module"),
            tmp.path().join("store"),
        );
        skills(&src, &["same"], decided, "from the source");
        skills(&module, &["same"], "keep", "from the module");
        let built = run(&[
            "build",
            "--source",
            text(&src),
            "--catalogue",
            text(&src.join("catalogue.toml")),
            "--module",
            text(&module),
            "--out",
            text(&out),
        ]);
        assert_eq!(built.status.success(), replaced, "{decided}");
        if replaced {
            let body = stored(&out, "same");
            assert!(body.contains("from the module"), "{decided}");
            assert!(!body.contains("Running in Stratum"), "{decided}");
        } else {
            let err = stderr(&built);
            assert!(err.contains("merges or drops"), "{decided}: {err}");
            assert!(!out.join("index.json").exists());
        }
    }
}

/// The decision `merge`: what it may name, and what it does to a module and
/// to a project overlay that still offer the name.
#[test]
fn sm14_a_merged_name_points_to_a_skill_a_store_can_hold_and_is_refused_elsewhere() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = |decided: &str| {
        let dir = tmp.path().join(format!("base-{decided}"));
        fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("catalogue.toml");
        fs::write(
            &path,
            format!(
                "[[skill]]\nname = \"old\"\naction = \"merge\"\nmerge_into = \"new\"\n\
                 class = \"prompt\"\n\n[[skill]]\nname = \"new\"\naction = \"{decided}\"\n\
                 merge_into = \"old\"\nclass = \"prompt\"\n"
            ),
        )
        .expect("write");
        path
    };
    let supplied = tmp.path().join("new");
    skills(&supplied, &["new"], "keep", "the new skill");
    let old = tmp.path().join("old");
    skills(&old, &["old"], "keep", "the old skill");
    let store = |catalogue: &Path, out: &Path, more: &[&str]| {
        let source = catalogue.parent().expect("directory");
        let fixed = [
            "build",
            "--source",
            text(source),
            "--catalogue",
            text(catalogue),
            "--out",
            text(out),
        ];
        run(&[&fixed, more].concat())
    };

    // Into an overlay slot, filled by a module.
    let slot = base("overlay");
    let out = tmp.path().join("store");
    let built = store(&slot, &out, &["--strict", "--module", text(&supplied)]);
    assert!(built.status.success(), "{}", stderr(&built));
    assert_eq!(index(&out), ["new"]);
    assert_eq!(stderr(&built), "");

    // Into the same slot with nothing to fill it: said, and no failure.
    let out = tmp.path().join("store-unfilled");
    let built = store(&slot, &out, &["--strict"]);
    assert!(built.status.success(), "{}", stderr(&built));
    assert_eq!(index(&out), [""; 0]);
    assert_eq!(
        stderr(&built),
        "merged old: into new, an overlay slot that nothing fills, so the store has neither\n"
    );

    // Into a name that no store can hold.
    for decided in ["drop", "merge"] {
        let out = tmp.path().join(format!("store-{decided}"));
        let built = store(&base(decided), &out, &[]);
        assert!(!built.status.success(), "{decided}");
        let err = stderr(&built);
        assert!(
            err.contains("old: merges into \"new\", which is neither carried nor an overlay slot"),
            "{err}"
        );
        assert!(!out.join("index.json").exists());
    }

    // The old name, still offered by a module or by a project's overlay.
    for (option, says) in [
        ("--module", "offers a skill the catalogue merges or drops"),
        ("--overlay", "old: the catalogue merges it into new"),
    ] {
        let out = tmp.path().join(format!("store{option}"));
        let built = store(&slot, &out, &[option, text(&old)]);
        assert!(!built.status.success(), "{option}");
        assert!(stderr(&built).contains(says), "{}", stderr(&built));
        assert!(!out.join("index.json").exists());
    }
}

#[test]
fn sm6_a_project_overlay_replaces_a_module_skill() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (module, overlay, out) = (
        tmp.path().join("module"),
        tmp.path().join("overlay"),
        tmp.path().join("store"),
    );
    skills(&module, &["one", "two"], "keep", "from the module");
    skills(&overlay, &["one"], "keep", "from the project");
    let built = run(&[
        "build",
        "--strict",
        "--module",
        text(&module),
        "--overlay",
        text(&overlay),
        "--out",
        text(&out),
    ]);
    assert!(built.status.success(), "{}", stderr(&built));
    assert!(stored(&out, "one").contains("from the project"));
    assert!(stored(&out, "two").contains("from the module"));
}

#[test]
fn sm7_a_broken_module_fails_the_build_without_strict() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (module, out) = (tmp.path().join("module"), tmp.path().join("store"));
    skills(&module, &["one", "gone"], "keep", "from the module");
    fs::remove_dir_all(module.join("gone")).expect("remove");
    let built = run(&["build", "--module", text(&module), "--out", text(&out)]);
    assert!(!built.status.success());
    assert!(stderr(&built).contains("gone"), "{}", stderr(&built));
    assert!(!out.join("index.json").exists());
}

#[test]
fn sm8_a_module_entry_must_be_keep() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (module, out) = (tmp.path().join("module"), tmp.path().join("store"));
    skills(&module, &["one"], "adapt", "from the module");
    let built = run(&["build", "--module", text(&module), "--out", text(&out)]);
    assert!(!built.status.success());
    assert!(
        stderr(&built).contains("a module entry must use action"),
        "{}",
        stderr(&built)
    );
}

// The modules this repository publishes.

fn published() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills");
    let mut dirs: Vec<PathBuf> = fs::read_dir(&root)
        .expect("skills/")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    assert!(!dirs.is_empty(), "no modules under {}", root.display());
    dirs
}

#[derive(serde::Deserialize)]
struct Catalogue {
    skill: Vec<Skill>,
}

#[derive(serde::Deserialize)]
struct Skill {
    name: String,
    action: String,
    #[serde(default)]
    commands: Vec<String>,
    #[serde(default)]
    sidecars: Vec<String>,
    #[serde(default)]
    mcp: Vec<String>,
}

fn catalogue(module: &Path) -> Catalogue {
    let raw = fs::read_to_string(module.join("catalogue.toml")).expect("catalogue.toml");
    toml::from_str(&raw).expect("parse catalogue.toml")
}

#[test]
fn sm9_each_published_module_builds_alone_and_all_build_together() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let modules = published();
    let mut all = vec!["build".to_owned(), "--strict".to_owned()];
    let mut expected = BTreeSet::new();
    for (n, module) in modules.iter().enumerate() {
        let out = tmp.path().join(format!("one-{n}"));
        let built = run(&[
            "build",
            "--strict",
            "--module",
            text(module),
            "--out",
            text(&out),
        ]);
        assert!(
            built.status.success(),
            "{}: {}",
            module.display(),
            stderr(&built)
        );
        let names: BTreeSet<String> = catalogue(module)
            .skill
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(
            index(&out).into_iter().collect::<BTreeSet<_>>(),
            names,
            "{}",
            module.display()
        );
        expected.extend(names);
        all.extend(["--module".to_owned(), text(module).to_owned()]);
    }
    let out = tmp.path().join("all");
    all.extend(["--out".to_owned(), text(&out).to_owned()]);
    let built = run(&all.iter().map(String::as_str).collect::<Vec<_>>());
    assert!(built.status.success(), "{}", stderr(&built));
    assert_eq!(index(&out).into_iter().collect::<BTreeSet<_>>(), expected);
}

#[test]
fn sm10_a_published_module_is_complete_and_described() {
    for module in published() {
        assert!(
            module.join("README.md").is_file(),
            "{}: no README.md",
            module.display()
        );
        let listed: BTreeSet<String> = catalogue(&module)
            .skill
            .into_iter()
            .map(|s| {
                assert_eq!(s.action, "keep", "{}", s.name);
                s.name
            })
            .collect();
        let present: BTreeSet<String> = fs::read_dir(&module)
            .expect("module")
            .map(|e| e.expect("entry").path())
            .filter(|p| p.is_dir())
            .map(|p| p.file_name().expect("name").to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            listed,
            present,
            "{}: catalogue and directories",
            module.display()
        );
    }
}

/// The executables that the add-ons under `commands/` provide: the package
/// and `[[bin]]` names of each Cargo manifest, the files under its
/// `src/bin`, and the `bin` keys of each `package.json`.
fn published_commands() -> BTreeSet<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../commands");
    let mut names = BTreeSet::new();
    let Ok(dirs) = fs::read_dir(&root) else {
        return names;
    };
    for dir in dirs {
        let dir = dir.expect("entry").path();
        if let Ok(raw) = fs::read_to_string(dir.join("Cargo.toml")) {
            let manifest: toml::Value = toml::from_str(&raw).expect("parse Cargo.toml");
            if let Some(name) = manifest
                .get("package")
                .and_then(|p| p.get("name"))
                .and_then(toml::Value::as_str)
            {
                names.insert(name.to_owned());
            }
            for bin in manifest
                .get("bin")
                .and_then(toml::Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(name) = bin.get("name").and_then(toml::Value::as_str) {
                    names.insert(name.to_owned());
                }
            }
        }
        // Binaries Cargo discovers by file name.
        for bin in fs::read_dir(dir.join("src/bin")).into_iter().flatten() {
            let bin = bin.expect("entry").path();
            if bin.extension().is_some_and(|e| e == "rs") {
                if let Some(stem) = bin.file_stem() {
                    names.insert(stem.to_string_lossy().into_owned());
                }
            }
        }
        if let Ok(raw) = fs::read_to_string(dir.join("package.json")) {
            let package: serde_json::Value =
                serde_json::from_str(&raw).expect("parse package.json");
            if let Some(bins) = package.get("bin").and_then(serde_json::Value::as_object) {
                names.extend(bins.keys().cloned());
            }
        }
    }
    names
}

/// A published skill works with what anyone can install: no member
/// application, no sidecar, and no command of this project other than the
/// ones this repository builds.
#[test]
fn sm11_a_published_skill_needs_nothing_unpublished() {
    let mut built_here: BTreeSet<String> = ["stratum-skills", "stratum"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    built_here.extend(published_commands());
    for module in published() {
        for skill in catalogue(&module).skill {
            assert!(skill.sidecars.is_empty(), "{}: sidecars", skill.name);
            for server in &skill.mcp {
                assert!(
                    !server.starts_with("app:"),
                    "{}: needs {server}",
                    skill.name
                );
            }
            for command in &skill.commands {
                assert!(
                    !command.starts_with("stratum") || built_here.contains(command),
                    "{}: needs {command}",
                    skill.name
                );
            }
        }
    }
}

/// The lines of a Markdown file that are not inside a fenced code block.
fn outside_fences(body: &str) -> String {
    let mut fenced = false;
    let mut prose = String::new();
    for line in body.lines() {
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            fenced = !fenced;
        } else if !fenced {
            prose.push_str(line);
            prose.push('\n');
        }
    }
    prose
}

/// Published text names no private address, home directory or key, every
/// relative link resolves, and no link inside a skill leaves the module.
#[test]
fn sm12_published_text_carries_nothing_private() {
    let private = regex::Regex::new(
        r"\b(10\.\d{1,3}|192\.168|172\.(1[6-9]|2\d|3[01])|100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7]))\.\d{1,3}\.\d{1,3}\b|/home/[a-z][a-z0-9_-]+/|BEGIN [A-Z ]*PRIVATE KEY|\b(ghp|gho|github_pat)_[A-Za-z0-9_]{20,}|\bsk-[A-Za-z0-9_-]{20,}|\bnsec1[a-z0-9]{20,}|\bAKIA[A-Z0-9]{16}\b",
    )
    .expect("regex");
    let link = regex::Regex::new(r"\]\(((?:\.\./)+)[^)]*\)").expect("regex");
    let local = regex::Regex::new(r"\]\(([^)#:\s]+)(?:#[^)]*)?\)").expect("regex");
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let addon_roots: Vec<PathBuf> = ["commands", "sidecars", "jobs", "providers"]
        .iter()
        .filter_map(|dir| repository.join(dir).canonicalize().ok())
        .collect();
    for module in published() {
        for file in walkdir::WalkDir::new(&module) {
            let file = file.expect("walk");
            if !file.file_type().is_file() {
                continue;
            }
            let name = file.file_name().to_string_lossy();
            assert!(
                !file
                    .path()
                    .components()
                    .any(|c| c.as_os_str() == "__pycache__")
                    && !name.ends_with(".pyc"),
                "{}: a compiled Python file holds the path it was built at",
                file.path().display()
            );
            let Ok(body) = fs::read_to_string(file.path()) else {
                continue;
            };
            let at = file.path().display();
            if let Some(hit) = private.find(&body) {
                panic!("{at}: {}", hit.as_str());
            }
            let depth = file
                .path()
                .strip_prefix(&module)
                .expect("under the module")
                .components()
                .count()
                - 1;
            if file.path().extension().is_some_and(|e| e == "md") {
                let dir = file.path().parent().expect("a file has a parent");
                // Code in a fenced block is not prose: `a[i](x)` is not a link.
                let prose = outside_fences(&body);
                for cap in local.captures_iter(&prose) {
                    assert!(dir.join(&cap[1]).exists(), "{at}: {} is missing", &cap[0]);
                }
            }
            for cap in link.captures_iter(&body) {
                // A link may climb out of the module only to an add-on
                // published in this repository (D36).
                let target = cap[0]
                    .trim_start_matches("](")
                    .trim_end_matches(')')
                    .split('#')
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                let to_addon = file
                    .path()
                    .parent()
                    .and_then(|dir| dir.join(&target).canonicalize().ok())
                    .is_some_and(|resolved| {
                        addon_roots.iter().any(|root| resolved.starts_with(root))
                    });
                assert!(
                    cap[1].len() / 3 <= depth || to_addon,
                    "{at}: {} leaves the module",
                    &cap[0]
                );
            }
        }
    }
}

/// Runs the command and returns all it printed, which must hold `shown` and
/// no escape character.
fn printed_safely(args: &[&str], shown: &str) -> String {
    let out = run(args);
    let all = format!("{}{}", String::from_utf8_lossy(&out.stdout), stderr(&out));
    assert!(!all.contains('\u{1b}'), "{args:?} printed {all:?}");
    assert!(all.contains(shown), "{args:?} printed {all:?}");
    all
}

#[test]
fn what_a_catalogue_says_reaches_the_terminal_escaped() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let module = tmp.path().join("module");
    skills(&module, &["good"], "keep", "text");
    let store = tmp.path().join("store");
    let build = [
        "build",
        "--strict",
        "--module",
        text(&module),
        "--out",
        text(&store),
    ];
    for (name, action, rest, shown) in [
        (r"\u001b[31mbad", "keep", "", r"\u{1b}[31mbad"),
        // Not allowed in TOML: the parse error quotes the line.
        ("\u{1b}[31mbad", "keep", "", r"\u{1b}[31mbad"),
        ("good", r"\u001b[31mbad", "", r"\u{1b}[31mbad"),
        (
            "good",
            "keep",
            r#"mcp = ["app:\u001b[31mbad"]"#,
            r"\u{1b}[31mbad",
        ),
        (
            "good",
            "keep",
            r#"mcp = ["app:ok/\u001b[31mbad"]"#,
            r"\u{1b}[31mbad",
        ),
    ] {
        fs::write(
            module.join("catalogue.toml"),
            format!(
                "[[skill]]\nname = \"{name}\"\naction = \"{action}\"\nclass = \"prompt\"\n{rest}\n"
            ),
        )
        .expect("write");
        let all = printed_safely(&build, shown);
        assert!(all.starts_with("Error: "), "{all}");
    }

    // A requirement is not refused: `check` prints it in its table.
    fs::write(
        module.join("catalogue.toml"),
        "[[skill]]\nname = \"good\"\naction = \"keep\"\nclass = \"prompt\"\n\
         commands = [\"\\u001b[31mbad\\n|row\"]\n",
    )
    .expect("write");
    let out = run(&build);
    assert!(out.status.success(), "{}", stderr(&out));
    let registry = tmp.path().join("mcp.json");
    fs::write(&registry, r#"{"mcpServers":{}}"#).expect("write");
    printed_safely(
        &["check", "--store", text(&store), "--mcp", text(&registry)],
        "|  [31mbad /row | **no** | not on PATH |",
    );
}

#[test]
fn the_file_names_of_a_skill_reach_the_terminal_escaped() {
    use std::os::unix::fs::symlink;
    const RAW: &str = "\u{1b}[31mbad";
    const SHOWN: &str = r"\u{1b}[31mbad";
    let tmp = tempfile::tempdir().expect("tempdir");
    let module = tmp.path().join("module");
    skills(&module, &["good"], "keep", "text");
    let reviewed = tmp.path().join("reviewed");
    let out = run(&["build", "--module", text(&module), "--out", text(&reviewed)]);
    assert!(out.status.success(), "{}", stderr(&out));

    let good = module.join("good");
    let odd = good.join(RAW);
    let catalogue = module.join("catalogue.toml");
    let store = tmp.path().join("store");
    let from_module = ["build", "--module", text(&module), "--out", text(&store)];
    let from_source = [
        "build",
        "--source",
        text(&module),
        "--catalogue",
        text(&catalogue),
        "--out",
        text(&store),
    ];
    let mine = tmp.path().join("mine");
    let add = [
        "add",
        text(&good),
        "--name",
        "mine",
        "--store",
        text(&reviewed),
        "--member-store",
        text(&mine),
    ];

    symlink("/nonexistent/stratum-test", &odd).expect("symlink");
    printed_safely(&from_module, SHOWN);
    printed_safely(&from_source, SHOWN);
    printed_safely(&add, SHOWN);

    fs::remove_file(&odd).expect("remove");
    symlink(".", &odd).expect("symlink");
    printed_safely(&from_module, "a link leads back to a directory above it");

    fs::remove_file(&odd).expect("remove");
    symlink(&catalogue, &odd).expect("symlink");
    printed_safely(&add, "points outside the skill directory");

    fs::remove_file(&odd).expect("remove");
    fs::File::create(&odd)
        .and_then(|file| file.set_len(64 * 1024 * 1024 + 1))
        .expect("a large file");
    printed_safely(&add, "the largest file a skill may carry");

    let root = tmp.path().join("root");
    fs::create_dir_all(root.join(RAW)).expect("mkdir");
    fs::write(root.join(RAW).join("SKILL.md"), b"\xff").expect("write");
    printed_safely(&["audit", text(&root)], SHOWN);
}
