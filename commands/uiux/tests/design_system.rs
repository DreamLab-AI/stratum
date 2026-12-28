//! Drive `stratum-uiux design-system` as built: what it prints, that it
//! prints the same every time, and every rule about what it may write.
//! Nothing here needs a network, and the command is run with an empty
//! environment.
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use unicode_width::UnicodeWidthStr;

const BIN: &str = env!("CARGO_BIN_EXE_stratum-uiux");
const QUERY: &str = "SaaS dashboard";

fn run_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .env_clear()
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run stratum-uiux")
}

/// Every file and link under a folder, as sorted relative paths.
fn tree(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, found: &mut Vec<String>) {
        for entry in fs::read_dir(dir).expect("read dir") {
            let path = entry.expect("entry").path();
            let name = path
                .strip_prefix(root)
                .expect("inside")
                .to_string_lossy()
                .into_owned();
            let kind = fs::symlink_metadata(&path).expect("metadata").file_type();
            if kind.is_dir() {
                found.push(format!("{name}/"));
                walk(root, &path, found);
            } else {
                found.push(name);
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, dir, &mut found);
    found.sort();
    found
}

/// Run in a new empty folder, which the command must leave empty.
fn run(args: &[&str]) -> Output {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = run_in(dir.path(), args);
    assert!(tree(dir.path()).is_empty(), "{args:?} wrote a file");
    out
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).expect("UTF-8 output")
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).expect("UTF-8 errors")
}

/// A `design-system` call that must be refused: status 2, nothing printed,
/// the reason on standard error, and the folder left exactly as it was.
fn refused_in(dir: &Path, args: &[&str], message: &str) {
    let before = tree(dir);
    let mut all = vec!["design-system"];
    all.extend(args);
    let out = run_in(dir, &all);
    assert_eq!(out.status.code(), Some(2), "{args:?}: {}", stderr(&out));
    assert!(out.stdout.is_empty(), "{args:?} printed a result");
    assert!(stderr(&out).contains(message), "{args:?}: {}", stderr(&out));
    assert_eq!(tree(dir), before, "{args:?} changed the folder");
}

fn refused(args: &[&str], message: &str) {
    let dir = tempfile::tempdir().expect("tempdir");
    refused_in(dir.path(), args, message);
}

/// A save that must succeed.
fn saved_in(dir: &Path, args: &[&str]) -> String {
    let mut all = vec!["design-system", QUERY, "-o", "."];
    all.extend(args);
    let out = run_in(dir, &all);
    assert_eq!(out.status.code(), Some(0), "{args:?}: {}", stderr(&out));
    assert!(out.stderr.is_empty(), "{args:?}: {}", stderr(&out));
    stdout(&out)
}

fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).expect("read")
}

#[test]
fn one_query_prints_the_recorded_recommendation() {
    let out = run(&["design-system", QUERY, "-p", "Test", "-f", "markdown"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(out.stderr.is_empty());
    assert_eq!(
        stdout(&out),
        include_str!("golden/saas-dashboard.markdown.txt")
    );
    let dir = tempfile::tempdir().expect("tempdir");
    saved_in(dir.path(), &["-p", "Test", "--page", "Dashboard"]);
    assert_eq!(
        read(dir.path().join("design-system/test/MASTER.md")),
        include_str!("golden/saas-dashboard.master.txt")
    );
    assert_eq!(
        read(dir.path().join("design-system/test/pages/dashboard.md")),
        include_str!("golden/saas-dashboard.page.txt")
    );
}

/// The same bytes on every run, whatever the environment says about the
/// terminal, the time zone or the language.
#[test]
fn the_output_does_not_depend_on_the_run() {
    for args in [
        &["design-system", QUERY][..],
        &["design-system", QUERY, "--format", "markdown"],
        &["design-system", QUERY, "--json"],
    ] {
        let first = run(args);
        assert_eq!(first.status.code(), Some(0), "{args:?}");
        for _ in 0..2 {
            assert_eq!(run(args).stdout, first.stdout, "{args:?}");
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let dressed = Command::new(BIN)
            .env_clear()
            .env("COLORTERM", "truecolor")
            .env("TERM", "xterm-256color")
            .env("TZ", "Pacific/Kiritimati")
            .env("LANG", "tr_TR.UTF-8")
            .env("NO_COLOR", "1")
            .current_dir(dir.path())
            .args(args)
            .output()
            .expect("run stratum-uiux");
        assert_eq!(dressed.stdout, first.stdout, "{args:?}");
    }
    // Two saves of one query write the same bytes: no date is recorded.
    let (a, b) = (
        tempfile::tempdir().expect("tempdir"),
        tempfile::tempdir().expect("tempdir"),
    );
    for dir in [&a, &b] {
        saved_in(dir.path(), &["--page", "Pricing"]);
    }
    for file in ["MASTER.md", "pages/pricing.md"] {
        let path = Path::new("design-system/saas-dashboard").join(file);
        assert_eq!(read(a.path().join(&path)), read(b.path().join(&path)));
    }
}

#[test]
fn the_box_is_closed_at_one_column() {
    let long = "A very long project name that does not fit on one line of the box at all";
    for args in [
        &["design-system", QUERY][..],
        &[
            "design-system",
            "financial dashboard light mode",
            "-p",
            long,
        ],
        &["design-system", QUERY, "-f", "ascii"],
    ] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        let text = stdout(&out);
        assert!(text.starts_with('╔') && text.ends_with("┘\n"), "{args:?}");
        for line in text.lines() {
            assert_eq!(line.chars().count(), 91, "{line}");
        }
        assert!(!text.contains('\u{1b}'), "an escape sequence was printed");
    }
    // Wide characters take two columns each and combining marks none, so
    // the box is measured in columns, not characters.
    for name in [
        "東京デザイン スタジオ",
        "Café 🎨 Atelier",
        "한국어 프로젝트 이름이 아주 길어서 한 줄에 들어가지 않는 경우를 확인합니다 그리고 더",
        "Cafe\u{301} noe\u{308}l",
        "漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字漢字",
    ] {
        let out = run(&["design-system", QUERY, "-p", name]);
        assert_eq!(out.status.code(), Some(0), "{name}");
        for line in stdout(&out).lines() {
            assert_eq!(UnicodeWidthStr::width(line), 91, "{name}: {line}");
        }
    }
    let (plain, alias) = (
        run(&["design-system", QUERY, "-f", "box"]),
        run(&["design-system", QUERY, "-f", "ascii"]),
    );
    assert_eq!(plain.stdout, alias.stdout);
    assert_eq!(plain.stdout, run(&["design-system", QUERY]).stdout);
}

#[test]
fn json_names_every_part_and_the_row_it_came_from() {
    let out = run(&["design-system", QUERY, "-p", "Test", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let report: Value = serde_json::from_str(&stdout(&out)).expect("JSON");
    assert_eq!(report["query"], QUERY);
    assert_eq!(report["project"], "Test");
    assert_eq!(report["category"], "SaaS (General)");
    assert_eq!(report["mode"], "light");
    assert_eq!(report["style"]["id"], "glassmorphism");
    assert_eq!(report["pattern"]["name"], "Hero + Features + CTA");
    assert_eq!(
        report["pattern"]["sections"]
            .as_array()
            .expect("sections")
            .len(),
        5
    );
    assert_eq!(report["pattern"]["app_shell"], false);
    let roles = report["colours"]["roles"].as_object().expect("roles");
    assert_eq!(roles.len(), 16);
    assert_eq!(roles["Primary"]["value"], "#2563EB");
    assert_eq!(roles["Primary"]["variable"], "--color-primary");
    assert!(report["colours"]["derived"].is_null());
    assert_eq!(report["typography"]["pairing"], "Friendly SaaS");
    assert_eq!(
        report["avoid"],
        serde_json::json!(["Excessive animation", "Dark mode by default"])
    );
    let sources = report["sources"].as_array().expect("sources");
    let parts: Vec<&str> = sources
        .iter()
        .map(|source| source["part"].as_str().expect("part"))
        .collect();
    assert_eq!(
        parts,
        [
            "product",
            "rules",
            "style",
            "palette",
            "typography",
            "pattern"
        ]
    );
    assert_eq!(sources[0]["file"], "products.csv");
    assert_eq!(sources[0]["row"], "1");
    assert_eq!(sources[1]["file"], "ui-reasoning.csv");
    assert!(report.get("saved").is_none());

    // Each row named is the row `search` prints under that number.
    let style = run(&[
        "search",
        "glassmorphism",
        "--domain",
        "style",
        "-n",
        "1",
        "--json",
    ]);
    let style: Value = serde_json::from_str(&stdout(&style)).expect("JSON");
    assert_eq!(style["results"][0]["row"]["No"], sources[2]["row"]);
    assert_eq!(style["results"][0]["row"]["Style ID"], sources[2]["name"]);

    // What the rules did to the query is reported.
    let tool = run(&[
        "design-system",
        "SaaS admin console accessibility",
        "--json",
    ]);
    let tool: Value = serde_json::from_str(&stdout(&tool)).expect("JSON");
    assert_eq!(tool["pattern"]["app_shell"], true);
    assert_eq!(tool["activated_rules"][0]["condition"], "if_ux_focused");
    assert!(!tool["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .any(|source| source["part"] == "pattern"));
    let dark = run(&[
        "design-system",
        "creative agency portfolio dark theme",
        "--json",
    ]);
    let dark: Value = serde_json::from_str(&stdout(&dark)).expect("JSON");
    assert_eq!(dark["mode"], "dark");
    assert_eq!(dark["colours"]["derived"], "dark");
    assert_eq!(dark["project"], "CREATIVE AGENCY PORTFOLIO DARK THEME");
}

/// A row's font URL and import line are printed with what using them does,
/// and no brand of icon set is recommended by the fixed text.
#[test]
fn hosts_in_the_output_are_said_to_be_fetched_from() {
    for format in ["box", "markdown"] {
        let text = stdout(&run(&["design-system", QUERY, "-f", format]));
        assert!(text.contains("fonts.googleapis.com"), "{format}");
        assert!(text.contains("browser fetch the"), "{format}: {text}");
        for name in ["Heroicons", "Lucide", "Simple Icons", "Google Fonts"] {
            assert!(!text.contains(name), "{format} names {name}");
        }
    }
    let dir = tempfile::tempdir().expect("tempdir");
    saved_in(dir.path(), &[]);
    let master = read(dir.path().join("design-system/saas-dashboard/MASTER.md"));
    assert!(master.contains("@import url('https://fonts.googleapis.com/"));
    assert!(master.contains("makes each visitor's browser fetch the fonts from that host"));
    assert!(master.contains("install the families from their own source"));
    for name in ["Heroicons", "Lucide", "Simple Icons", "Google Fonts"] {
        assert!(!master.contains(name), "MASTER.md names {name}");
    }
}

#[test]
fn a_query_that_names_no_product_makes_nothing() {
    let out = run(&["design-system", "zzzz qqqq"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let message = stderr(&out);
    assert!(message.contains("no product type matches"), "{message}");
    assert!(
        message.contains("not in the product table: zzzz, qqqq"),
        "{message}"
    );
    assert!(
        message.contains("`stratum-uiux search QUERY --domain product`"),
        "{message}"
    );
    // A nearest row that shares too little with the query is not built on.
    for (query, nearest) in [
        ("sneaker shop", "Florist/Plant Shop"),
        ("back office erp", "Ticketing / Box Office"),
        ("Café society app", "Healthcare App"),
    ] {
        let out = run(&["design-system", query]);
        assert_eq!(out.status.code(), Some(1), "{query}");
        assert!(out.stdout.is_empty(), "{query}");
        let message = stderr(&out);
        assert!(message.contains("well enough to build on"), "{message}");
        assert!(message.contains(nearest), "{message}");
        let out = run(&["design-system", query, "--json"]);
        assert_eq!(out.status.code(), Some(1), "{query}");
        let report: Value = serde_json::from_str(&stdout(&out)).expect("JSON");
        assert!(report["category"].is_null());
        assert_eq!(report["nearest"]["product_type"], nearest);
        assert!(report["nearest"]["score"].as_f64().expect("score") <= 6.0);
    }
    let json = run(&["design-system", "zzzz", "--json"]);
    assert_eq!(json.status.code(), Some(1));
    let report: Value = serde_json::from_str(&stdout(&json)).expect("JSON");
    assert!(report["category"].is_null());
    assert_eq!(report["unknown_terms"][0], "zzzz");
    // Nothing is saved for it either.
    let dir = tempfile::tempdir().expect("tempdir");
    let out = run_in(dir.path(), &["design-system", "zzzz", "-o", "."]);
    assert_eq!(out.status.code(), Some(1));
    assert!(tree(dir.path()).is_empty());
}

#[test]
fn bad_requests_are_refused_with_a_reason() {
    refused(&["  "], "the query is empty");
    refused(&["line\nbreak"], "control character");
    refused(&[&"saas ".repeat(50)], "longer than 200 characters");
    refused(&["! ? a"], "no searchable word");
    refused(&["light mode"], "besides its theme");
    refused(&["dark mode"], "besides its theme");
    refused(&["the of and"], "no searchable word");
    // Characters nobody sees are refused wherever they would be printed,
    // saving or not.
    for hidden in [
        "\u{200B}",
        "\u{200D}",
        "\u{202E}",
        "\u{2066}",
        "\u{2028}",
        "\u{FEFF}",
        "\u{AD}",
        "\u{E0041}",
    ] {
        let name = format!("{:04X}", hidden.chars().next().map_or(0, u32::from));
        refused(
            &[&format!("saas{hidden} dashboard")],
            &format!("the query holds U+{name}"),
        );
        refused(
            &[QUERY, "-p", &format!("Pro{hidden}ject")],
            &format!("--project-name holds U+{name}"),
        );
        refused(
            &[QUERY, "-o", ".", "--page", &format!("Pa{hidden}ge")],
            &format!("--page holds U+{name}"),
        );
    }
    refused(&[QUERY, "-p", " "], "--project-name is empty");
    refused(&[QUERY, "-p", &"n".repeat(81)], "longer than 80 characters");
    refused(&[QUERY, "-p", "bell\u{7}"], "control character");
    refused(&[QUERY, "-f", "html"], "html");
    refused(&[QUERY, "-f", "markdown", "--json"], "cannot be used with");
    refused(&[QUERY, "--page", "Start"], "--output-dir");
    refused(&[QUERY, "--replace"], "--output-dir");
    refused(&[QUERY, "--persist"], "--persist");
    refused(&[QUERY, "--domain", "style"], "--domain");
    refused(&[QUERY, "-o", ".", "--page", ""], "--page is empty");
    refused(&[], "QUERY");
}

/// A project or page name is one plain file name, or the call is refused
/// and nothing is created: no `..`, no separator, no absolute path, no
/// hidden name.
#[test]
fn names_that_could_leave_the_folder_are_refused() {
    let outer = tempfile::tempdir().expect("tempdir");
    let dir = outer.path().join("project");
    fs::create_dir(&dir).expect("mkdir");
    let absolute = outer.path().join("elsewhere").display().to_string();
    for bad in [
        "..",
        ".",
        "../next-door",
        "../../etc",
        "one/two",
        "one\\two",
        "/var/elsewhere",
        absolute.as_str(),
        ".hidden",
        "name:stream",
        "semi;colon",
        "star*",
    ] {
        refused_in(
            &dir,
            &[QUERY, "-o", ".", "-p", bad],
            "cannot name a folder or a file",
        );
        refused_in(
            &dir,
            &[QUERY, "-o", ".", "-p", "Atlas", "--page", bad],
            "cannot name a folder or a file",
        );
    }
    refused_in(
        &dir,
        &[QUERY, "-o", ".", "-p", &"é".repeat(41)],
        "too long to name a folder",
    );
    // Names that are one plain file name and still unsafe to make: a
    // Windows device, a trailing dot, a leading hyphen.
    for device in ["con", "NUL", "aux.md", "Com1", "lpt9.tar"] {
        refused_in(
            &dir,
            &[QUERY, "-o", ".", "-p", device],
            "Windows keeps that name for a device",
        );
        refused_in(
            &dir,
            &[QUERY, "-o", ".", "-p", "Atlas", "--page", device],
            "Windows keeps that name for a device",
        );
    }
    for bad in ["notes.", "v1..", "-rf", "--replace"] {
        refused_in(
            &dir,
            &[QUERY, "-o", ".", &format!("--project-name={bad}")],
            "cannot name a folder or a file",
        );
        refused_in(
            &dir,
            &[QUERY, "-o", ".", "-p", "Atlas", &format!("--page={bad}")],
            "cannot name a folder or a file",
        );
    }
    // Without --project-name the query names the folder, and is held to
    // the same rule.
    refused_in(
        &dir,
        &["b2b, saas/dashboard", "-o", "."],
        "the query, used as the project name,",
    );
    assert_eq!(tree(outer.path()), ["project/"]);
    // The same names are harmless when nothing is saved.
    let out = run_in(&dir, &["design-system", QUERY, "-p", "../next-door"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(stdout(&out).contains("TARGET: ../next-door"));
    assert_eq!(tree(outer.path()), ["project/"]);
}

#[test]
fn the_folder_to_save_under_must_exist() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("notes.txt"), "kept").expect("write");
    refused_in(
        dir.path(),
        &[QUERY, "-o", "missing"],
        "is not an existing folder",
    );
    refused_in(
        dir.path(),
        &[QUERY, "-o", "notes.txt"],
        "is not an existing folder",
    );
    refused_in(dir.path(), &[QUERY, "-o", ""], "a value is required");
    // A file where a folder is needed, and a folder where a file is.
    fs::write(dir.path().join("design-system"), "a file").expect("write");
    refused_in(
        dir.path(),
        &[QUERY, "-o", "."],
        "is a file where a folder is needed",
    );
    fs::remove_file(dir.path().join("design-system")).expect("remove");
    fs::create_dir_all(dir.path().join("design-system/saas-dashboard/MASTER.md")).expect("mkdir");
    refused_in(
        dir.path(),
        &[QUERY, "-o", "."],
        "is a folder where a file is needed",
    );
    refused_in(
        dir.path(),
        &[QUERY, "-o", ".", "--replace"],
        "is a folder where a file is needed",
    );
}

/// Saving writes exactly the files it says, under the folder named, and
/// never without `--output-dir`.
#[test]
fn saving_writes_only_what_it_reports() {
    let outer = tempfile::tempdir().expect("tempdir");
    let (work, target) = (outer.path().join("work"), outer.path().join("target"));
    fs::create_dir(&work).expect("mkdir");
    fs::create_dir(&target).expect("mkdir");
    let out = run_in(
        &work,
        &[
            "design-system",
            QUERY,
            "-p",
            "Field Notes",
            "-o",
            "../target",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(tree(&work).is_empty(), "the working folder was written to");
    assert_eq!(
        tree(&target),
        [
            "design-system/",
            "design-system/field-notes/",
            "design-system/field-notes/MASTER.md"
        ]
    );
    let text = stdout(&out);
    assert!(text.contains("Saved under ../target/design-system/field-notes"));
    assert!(text.contains("  wrote ../target/design-system/field-notes/MASTER.md"));
    let master = read(target.join("design-system/field-notes/MASTER.md"));
    assert!(master.starts_with("# Design System Master File\n"));
    assert!(master.contains("**Project:** Field Notes\n"));
    assert!(master.contains("first check `pages/[page-name].md`"));
    assert!(master.len() < 32 * 1024);

    // A page beside it, reported in JSON.
    let out = run_in(
        &work,
        &[
            "design-system",
            QUERY,
            "-p",
            "Field Notes",
            "-o",
            "../target",
            "--page",
            "Team Dashboard",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let report: Value = serde_json::from_str(&stdout(&out)).expect("JSON");
    assert_eq!(
        report["saved"]["written"],
        serde_json::json!(["../target/design-system/field-notes/pages/team-dashboard.md"])
    );
    assert_eq!(
        report["saved"]["kept"],
        serde_json::json!(["../target/design-system/field-notes/MASTER.md"])
    );
    let page = read(target.join("design-system/field-notes/pages/team-dashboard.md"));
    assert!(page.starts_with("# Team Dashboard Page Overrides\n"));
    assert!(page.contains("`../MASTER.md`"));
    assert!(page.contains("> **Page Type:** Dashboard / Data View"));
    assert!(tree(&work).is_empty());
}

/// An existing file is never changed unless `--replace` is given, and a
/// page never rewrites the master file beside it.
#[test]
fn existing_files_are_kept_unless_replace_is_given() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    saved_in(dir, &["-p", "Field Notes"]);
    let guide = dir.join("design-system/field-notes");
    fs::write(guide.join("MASTER.md"), "edited by a person").expect("write");

    refused_in(
        dir,
        &[QUERY, "-o", ".", "-p", "Field Notes"],
        "already exists and was not changed",
    );
    assert_eq!(read(guide.join("MASTER.md")), "edited by a person");

    // A new page is added and the edited master file is left alone.
    let text = saved_in(dir, &["-p", "Field Notes", "--page", "Dashboard"]);
    assert!(text.contains("  kept  ./design-system/field-notes/MASTER.md"));
    assert!(text.contains("  wrote ./design-system/field-notes/pages/dashboard.md"));
    assert_eq!(read(guide.join("MASTER.md")), "edited by a person");

    // The page is now there too: refused, then replaced on request, with
    // the master file still as edited.
    fs::write(guide.join("pages/dashboard.md"), "page notes by a person").expect("write");
    refused_in(
        dir,
        &[QUERY, "-o", ".", "-p", "Field Notes", "--page", "Dashboard"],
        "pages/dashboard.md already exists and was not changed",
    );
    assert_eq!(
        read(guide.join("pages/dashboard.md")),
        "page notes by a person"
    );
    saved_in(
        dir,
        &["-p", "Field Notes", "--page", "Dashboard", "--replace"],
    );
    assert!(read(guide.join("pages/dashboard.md")).starts_with("# Dashboard Page Overrides\n"));
    assert_eq!(read(guide.join("MASTER.md")), "edited by a person");

    // --replace without --page rewrites the master file, and only that.
    fs::write(guide.join("pages/dashboard.md"), "page notes by a person").expect("write");
    saved_in(dir, &["-p", "Field Notes", "--replace"]);
    assert!(read(guide.join("MASTER.md")).starts_with("# Design System Master File\n"));
    assert_eq!(
        read(guide.join("pages/dashboard.md")),
        "page notes by a person"
    );
    // No working file is left behind.
    assert_eq!(
        tree(dir),
        [
            "design-system/",
            "design-system/field-notes/",
            "design-system/field-notes/MASTER.md",
            "design-system/field-notes/pages/",
            "design-system/field-notes/pages/dashboard.md",
        ]
    );
}

/// Below the folder named, no symbolic link is followed: not as a folder,
/// not as a file, not dangling, and not with `--replace`.
#[cfg(unix)]
#[test]
fn nothing_is_written_through_a_symbolic_link() {
    use std::os::unix::fs::symlink;
    let outer = tempfile::tempdir().expect("tempdir");
    let outside = outer.path().join("outside");
    fs::create_dir(&outside).expect("mkdir");
    fs::write(outside.join("secret.md"), "not yours").expect("write");
    let fresh = |name: &str| {
        let dir = outer.path().join(name);
        fs::create_dir(&dir).expect("mkdir");
        dir
    };
    let unchanged = || {
        assert_eq!(tree(&outside), ["secret.md"]);
        assert_eq!(read(outside.join("secret.md")), "not yours");
    };
    let both = |dir: &Path, extra: &[&str]| {
        for replace in [false, true] {
            let mut args = vec![QUERY, "-o", ".", "-p", "Atlas"];
            args.extend(extra);
            if replace {
                args.push("--replace");
            }
            refused_in(dir, &args, "is a symbolic link");
            unchanged();
        }
    };

    // `design-system` itself is a link out of the folder.
    let dir = fresh("a");
    symlink(&outside, dir.join("design-system")).expect("symlink");
    both(&dir, &[]);
    both(&dir, &["--page", "Start"]);

    // The project folder is a link.
    let dir = fresh("b");
    fs::create_dir(dir.join("design-system")).expect("mkdir");
    symlink(&outside, dir.join("design-system/atlas")).expect("symlink");
    both(&dir, &[]);
    both(&dir, &["--page", "Start"]);

    // `pages` is a link.
    let dir = fresh("c");
    saved_in(&dir, &["-p", "Atlas"]);
    symlink(&outside, dir.join("design-system/atlas/pages")).expect("symlink");
    both(&dir, &["--page", "Start"]);
    assert!(!outside.join("start.md").exists());

    // The master file is a link to a file outside, or to nothing.
    for target in [outside.join("secret.md"), outside.join("absent.md")] {
        let dir = fresh(if target.exists() { "d" } else { "e" });
        fs::create_dir_all(dir.join("design-system/atlas")).expect("mkdir");
        symlink(&target, dir.join("design-system/atlas/MASTER.md")).expect("symlink");
        both(&dir, &[]);
        both(&dir, &["--page", "Start"]);
    }

    // The page file is a link.
    for target in [outside.join("secret.md"), outside.join("absent.md")] {
        let dir = fresh(if target.exists() { "f" } else { "g" });
        saved_in(&dir, &["-p", "Atlas"]);
        fs::create_dir(dir.join("design-system/atlas/pages")).expect("mkdir");
        symlink(&target, dir.join("design-system/atlas/pages/start.md")).expect("symlink");
        both(&dir, &["--page", "Start"]);
    }

    // The folder named on the command line may itself be reached through a
    // link: the caller chose it.
    let dir = fresh("h");
    let real = fresh("real");
    symlink(&real, dir.join("link")).expect("symlink");
    let out = run_in(&dir, &["design-system", QUERY, "-o", "link", "-p", "Atlas"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(real.join("design-system/atlas/MASTER.md").is_file());
    unchanged();
}

/// Replacing a file that is a hard link to a file elsewhere leaves the
/// other file as it was.
#[cfg(unix)]
#[test]
fn replacing_does_not_write_through_a_hard_link() {
    let outer = tempfile::tempdir().expect("tempdir");
    let (dir, outside) = (
        outer.path().join("project"),
        outer.path().join("outside.md"),
    );
    fs::create_dir_all(dir.join("design-system/atlas")).expect("mkdir");
    fs::write(&outside, "not yours").expect("write");
    fs::hard_link(&outside, dir.join("design-system/atlas/MASTER.md")).expect("hard link");
    refused_in(
        &dir,
        &[QUERY, "-o", ".", "-p", "Atlas"],
        "already exists and was not changed",
    );
    saved_in(&dir, &["-p", "Atlas", "--replace"]);
    assert_eq!(read(&outside), "not yours");
    assert!(read(dir.join("design-system/atlas/MASTER.md")).starts_with("# Design System"));
}

/// A replaced file keeps the permissions it had, and a file made read-only
/// is not replaced.
#[cfg(unix)]
#[test]
fn replacing_keeps_permissions_and_respects_read_only() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    saved_in(dir, &["-p", "Atlas", "--page", "Start"]);
    let master = dir.join("design-system/atlas/MASTER.md");
    let page = dir.join("design-system/atlas/pages/start.md");
    let mode = |path: &Path| fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
    let set = |path: &Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
    };

    for path in [&master, &page] {
        set(path, 0o600);
        fs::write(path, "edited by a person").expect("write");
    }
    saved_in(dir, &["-p", "Atlas", "--replace"]);
    assert_eq!(mode(&master), 0o600);
    assert!(read(&master).starts_with("# Design System Master File\n"));
    saved_in(dir, &["-p", "Atlas", "--page", "Start", "--replace"]);
    assert_eq!(mode(&page), 0o600);
    assert!(read(&page).starts_with("# Start Page Overrides\n"));

    for (path, extra) in [(&master, &[][..]), (&page, &["--page", "Start"][..])] {
        fs::write(path, "edited by a person").expect("write");
        set(path, 0o444);
        let mut args = vec![QUERY, "-o", ".", "-p", "Atlas", "--replace"];
        args.extend(extra);
        refused_in(dir, &args, "is read-only and was not replaced");
        assert_eq!(read(path), "edited by a person");
        assert_eq!(mode(path), 0o444);
        set(path, 0o644);
    }
}

/// `stratum-uiux design-system ... | head -1` is not a failure, and a full
/// device is.
#[test]
fn a_closed_pipe_is_quiet_and_a_failed_write_is_reported() {
    let dir = tempfile::tempdir().expect("tempdir");
    for args in [
        &["design-system", QUERY][..],
        &["design-system", QUERY, "-f", "markdown"],
        &["design-system", QUERY, "--json"],
        &["design-system", QUERY, "-o", ".", "--page", "Start"],
    ] {
        let (reader, writer) = std::io::pipe().expect("pipe");
        drop(reader);
        let out = Command::new(BIN)
            .env_clear()
            .current_dir(dir.path())
            .args(args)
            .stdout(writer)
            .output()
            .expect("run stratum-uiux");
        assert_eq!(out.status.code(), Some(0), "{args:?}: {}", stderr(&out));
        assert!(out.stderr.is_empty(), "{args:?}: {}", stderr(&out));
    }
    // The save was made although nobody read the report.
    assert!(dir
        .path()
        .join("design-system/saas-dashboard/pages/start.md")
        .is_file());
    let (reader, writer) = std::io::pipe().expect("pipe");
    let (error_reader, error_writer) = std::io::pipe().expect("pipe");
    drop((reader, error_reader));
    let status = Command::new(BIN)
        .env_clear()
        .current_dir(dir.path())
        .args(["design-system", "zzzz", "--json"])
        .stdout(writer)
        .stderr(error_writer)
        .status()
        .expect("run stratum-uiux");
    assert_eq!(status.code(), Some(1));
    #[cfg(target_os = "linux")]
    {
        let full = fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .expect("/dev/full");
        let out = Command::new(BIN)
            .env_clear()
            .current_dir(dir.path())
            .args(["design-system", QUERY])
            .stdout(full)
            .output()
            .expect("run stratum-uiux");
        assert_eq!(out.status.code(), Some(2));
        assert!(stderr(&out)
            .lines()
            .last()
            .expect("a message")
            .starts_with("error: cannot write the output: "));
        // Help is output too, and is held to the same rule.
        for args in [
            &["--help"][..],
            &["design-system", "--help"],
            &["search", "-h"],
        ] {
            let full = fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .expect("/dev/full");
            let out = Command::new(BIN)
                .env_clear()
                .args(args)
                .stdout(full)
                .output()
                .expect("run stratum-uiux");
            assert_eq!(out.status.code(), Some(2), "{args:?}");
            assert!(stderr(&out).starts_with("error: cannot write the output: "));
        }
    }
    for args in [&["--help"][..], &["design-system", "--help"]] {
        let (reader, writer) = std::io::pipe().expect("pipe");
        drop(reader);
        let out = Command::new(BIN)
            .env_clear()
            .args(args)
            .stdout(writer)
            .output()
            .expect("run stratum-uiux");
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        assert!(out.stderr.is_empty(), "{args:?}");
        let shown = run(args);
        assert_eq!(shown.status.code(), Some(0), "{args:?}");
        assert!(stdout(&shown).starts_with(if args.len() == 1 {
            "Search pinned"
        } else {
            "Combine the tables"
        }));
    }
}

/// The search subcommands are as they were: `list` still offers 33 tables
/// and does not offer the rules table.
#[test]
fn the_rules_table_is_not_a_search_table() {
    let listed: Value = serde_json::from_str(&stdout(&run(&["list", "--json"]))).expect("JSON");
    assert_eq!(listed["domains"].as_array().expect("domains").len(), 10);
    assert_eq!(listed["stacks"].as_array().expect("stacks").len(), 23);
    assert!(!stdout(&run(&["list"])).contains("reasoning"));
    for name in ["rules", "reasoning", "ui-reasoning"] {
        let out = run(&["search", "saas", "--domain", name]);
        assert_eq!(out.status.code(), Some(2), "{name}");
        assert!(stderr(&out).contains("unknown domain"), "{name}");
    }
    let source = stdout(&run(&["source"]));
    assert!(source.contains("ui-reasoning.csv"));
}
