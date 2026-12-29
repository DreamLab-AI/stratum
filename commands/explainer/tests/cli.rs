//! Drive `stratum-explainer` as a program: what it prints, its exit
//! statuses, what it refuses and what it writes.

use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

const BIN: &str = env!("CARGO_BIN_EXE_stratum-explainer");

fn here(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
}

fn skill() -> PathBuf {
    here("../../skills/engineering/explainer")
}

/// Run with an empty environment. A run that takes a minute is stuck.
fn run(dir: &Path, args: &[&str]) -> Output {
    let mut child = Command::new(BIN)
        .env_clear()
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run stratum-explainer");
    let started = Instant::now();
    let read = |mut from: Box<dyn std::io::Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = from.read_to_end(&mut bytes);
            bytes
        })
    };
    let out = read(Box::new(child.stdout.take().expect("stdout")));
    let err = read(Box::new(child.stderr.take().expect("stderr")));
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break status;
        }
        if started.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            panic!("{args:?} did not finish");
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    Output {
        status,
        stdout: out.join().expect("stdout"),
        stderr: err.join().expect("stderr"),
    }
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).expect("UTF-8 output")
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).expect("UTF-8 errors")
}

/// Compare with a kept file, or write it when `UPDATE_GOLDEN` is set.
fn golden(name: &str, text: &str) {
    let path = here("tests/golden").join(name);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(&path, text).expect("write golden");
        return;
    }
    let kept = fs::read_to_string(&path).unwrap_or_else(|_| panic!("no golden file {name}"));
    assert_eq!(kept, text, "{name}");
}

/// Every file under a directory, by its path from there.
fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).expect("read dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let name = path.strip_prefix(root).expect("inside");
                found.insert(
                    name.to_str().expect("UTF-8").to_owned(),
                    fs::read(&path).expect("read"),
                );
            }
        }
    }
    found
}

#[test]
fn the_reports_on_the_corpus_are_as_kept() {
    let corpus = here("tests/corpus");
    let before = files(&corpus);
    let cases: [(&str, i32, &[&str]); 8] = [
        ("ledger", 1, &["ledger", "--repo", "repo", "ledger.md"]),
        (
            "citations",
            1,
            &["citations", "--docs", "docs", "--repo", "repo", "--all"],
        ),
        ("links", 1, &["links", "--docs", "docs"]),
        (
            "prose",
            1,
            &[
                "prose",
                "--allow",
                "allow.txt",
                "docs/index.md",
                "docs/how-to/run.md",
            ],
        ),
        (
            "coverage",
            1,
            &[
                "coverage",
                "--docs",
                "docs",
                "--repo",
                "repo",
                "--dirs",
                ".",
                "--routes",
                "src/lanes.ts",
                "--compose=compose.yml",
                "--records",
                "docs/adr",
                "--omit",
                "app",
                "--omit",
                "nothing",
            ],
        ),
        ("surface", 0, &["surface", "--repo", "repo", "--words", "5"]),
        ("diagrams", 0, &["diagrams", "--repo", "repo"]),
        ("no-diagrams", 0, &["diagrams", "--repo", "docs"]),
    ];
    for (name, status, args) in cases {
        let out = run(&corpus, args);
        assert_eq!(out.status.code(), Some(status), "{name}: {}", stderr(&out));
        assert!(out.stderr.is_empty(), "{name}");
        assert!(out.stdout.is_ascii(), "{name}");
        golden(&format!("{name}.txt"), &stdout(&out));
        let mut args = args.to_vec();
        args.push("--json");
        let out = run(&corpus, &args);
        assert_eq!(out.status.code(), Some(status), "{name} --json");
        assert!(out.stdout.is_ascii(), "{name} --json");
        let _: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
        golden(&format!("{name}.json"), &stdout(&out));
    }
    assert_eq!(before, files(&corpus), "a check wrote a file");
}

#[test]
fn the_site_of_the_corpus_is_as_kept() {
    let dir = tempfile::tempdir().expect("tempdir");
    let out_dir = dir.path().join("site");
    let out = run(
        &here("tests/corpus"),
        &[
            "site",
            "--docs",
            "docs",
            "--out",
            out_dir.to_str().expect("UTF-8"),
            "--title",
            "T <&\">",
            "--lang",
            "en-GB",
            "--revision",
            "<abc>",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    golden("site.txt", &stdout(&out));
    let written = files(&out_dir);
    let names: Vec<&str> = written.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "contents.html",
            "docs.css",
            "how-to/run.html",
            "index.html",
            "picture.svg"
        ]
    );
    for (name, bytes) in &written {
        let text = String::from_utf8(bytes.clone()).expect("UTF-8");
        if name.ends_with(".html") {
            golden(&format!("site/{name}"), &text);
            assert!(text.contains("default-src 'none'; style-src 'self'; img-src 'self'"));
            assert_eq!(text.matches("<h1").count(), 1, "{name}");
            for bad in [
                "<script",
                "<div onclick",
                "javascript:",
                "example.org/p.png",
            ] {
                assert!(!text.contains(bad), "{name} holds {bad}");
            }
        }
    }
    assert_eq!(
        written["picture.svg"],
        fs::read(here("tests/corpus/docs/picture.svg")).expect("read")
    );
    // Nothing but the site was left beside it.
    assert_eq!(fs::read_dir(dir.path()).expect("read dir").count(), 1);
}

/// Every `sh` block that is followed by a `text` block, with that block.
fn documented(text: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("```sh\n") {
        rest = &rest[at + 6..];
        let end = rest.find("```\n").expect("the block is closed");
        let command = &rest[..end];
        rest = &rest[end + 4..];
        if let Some(printed) = rest.strip_prefix("\n```text\n") {
            let end = printed.find("```\n").expect("the block is closed");
            found.push((command.to_owned(), printed[..end].to_owned()));
        }
    }
    found
}

#[test]
fn every_documented_command_prints_what_the_documents_show() {
    let scratch = tempfile::tempdir().expect("tempdir");
    let bin = Path::new(BIN).parent().expect("directory");
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let path = match std::env::var("PATH") {
        Ok(more) => format!("{path}:{more}"),
        Err(_) => path,
    };
    let mut seen = 0;
    let mut subcommands = std::collections::BTreeSet::new();
    let mut documents = vec![skill().join("SKILL.md"), here("README.md")];
    for entry in fs::read_dir(skill().join("references")).expect("references") {
        documents.push(entry.expect("entry").path());
    }
    let before = files(&skill());
    for document in documents {
        let text = fs::read_to_string(&document).expect("read");
        let ran = documented(&text);
        let shown =
            text.matches("```sh\nstratum-explainer").count() + text.matches("```sh\nwork=").count();
        assert_eq!(shown, ran.len(), "{}", document.display());
        for (command, printed) in ran {
            let out = Command::new("sh")
                .args(["-c", &command])
                .current_dir(skill())
                .env("PATH", &path)
                .env("TMPDIR", scratch.path())
                .output()
                .expect("sh");
            assert!(out.stderr.is_empty(), "{command}: {}", stderr(&out));
            assert_eq!(stdout(&out), printed, "{}: {command}", document.display());
            assert_eq!(out.status.code(), Some(0), "{command}");
            for line in command.lines() {
                if let Some(rest) = line.strip_prefix("stratum-explainer ") {
                    subcommands.insert(rest.split(' ').next().unwrap_or("").to_owned());
                }
            }
            seen += 1;
        }
    }
    assert_eq!(before, files(&skill()), "a documented command wrote here");
    assert!(seen >= 8, "{seen}");
    for name in [
        "ledger",
        "citations",
        "links",
        "prose",
        "coverage",
        "surface",
        "diagrams",
        "site",
    ] {
        assert!(subcommands.contains(name), "{name} is not shown");
    }
}

#[test]
fn a_reference_cannot_leave_the_checkout() {
    let dir = tempfile::tempdir().expect("tempdir");
    let at = |p: &str| dir.path().join(p);
    fs::create_dir_all(at("repo/sub")).expect("mkdir");
    fs::create_dir(at("docs")).expect("mkdir");
    fs::write(at("secret.rs"), "SECRET_WORD\n").expect("write");
    symlink("../secret.rs", at("repo/up.rs")).expect("symlink");
    symlink(at("secret.rs"), at("repo/far.rs")).expect("symlink");
    symlink("../..", at("repo/sub/out")).expect("symlink");
    let fifo = Command::new("mkfifo").arg(at("repo/pipe.rs")).status();
    assert!(fifo.expect("mkfifo").success());
    let absolute = at("secret.rs").display().to_string();
    let places = [
        "../secret.rs",
        "sub/../../secret.rs",
        "up.rs",
        "far.rs",
        "sub/out/secret.rs",
        "pipe.rs",
        "sub",
        absolute.as_str(),
    ];
    let links: String = places
        .iter()
        .map(|p| format!("[`SECRET_WORD`](src:{p}#L1)\n"))
        .collect();
    let encoded = "[`SECRET_WORD`](src:%2e%2e/secret.rs#L1)\n";
    fs::write(at("docs/a.md"), format!("{links}{encoded}")).expect("write");
    let out = run(
        dir.path(),
        &["citations", "--docs", "docs", "--repo", "repo"],
    );
    assert_eq!(out.status.code(), Some(1));
    let text = stdout(&out);
    assert_eq!(text.matches("bad-reference [").count(), 9, "{text}");
    assert!(!text.contains("name-in-range"), "{text}");

    let rows: String = places.iter().map(|p| format!("`{p}:1`\n\n")).collect();
    fs::write(at("ledger.md"), rows).expect("write");
    let out = run(dir.path(), &["ledger", "--repo", "repo", "ledger.md"]);
    assert_eq!(out.status.code(), Some(1));
    let text = stdout(&out);
    assert!(!text.contains("SECRET_WORD"), "{text}");
    assert_eq!(text.matches("FAULT").count(), 8, "{text}");

    for args in [
        &[
            "coverage", "--docs", "docs", "--repo", "repo", "--routes", "up.rs",
        ][..],
        &[
            "coverage", "--docs", "docs", "--repo", "repo", "--dirs", "sub/out",
        ],
        &[
            "coverage",
            "--docs",
            "docs",
            "--repo",
            "repo",
            "--records",
            "..",
        ],
        &["diagrams", "--repo", "repo", "--dir", "../docs"],
        &["ledger", "--repo", "repo", "repo/pipe.rs"],
        &["prose", "repo/pipe.rs"],
        &["prose", "docs"],
    ] {
        let out = run(dir.path(), args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn strings_from_a_file_are_printed_escaped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let odd = "e\u{1b}[31m\u{202e}\u{e9}";
    let docs = dir.path().join("docs");
    fs::create_dir_all(docs.join("app")).expect("mkdir");
    fs::write(
        docs.join(format!("{odd}.md")),
        format!("[{odd}](<src:{odd}.rs>) [a](<{odd}.md2>)\n\n`x.rs:{odd}`\n\nthe actual {odd}\n"),
    )
    .expect("write");
    fs::write(docs.join("app/page.tsx"), format!("<h1>Hello {odd}</h1>")).expect("write");
    let name = format!("docs/{odd}.md");
    let cases: [&[&str]; 7] = [
        &["citations", "--docs", "docs", "--repo", "docs"],
        &["links", "--docs", "docs"],
        &["ledger", "--repo", "docs", &name],
        &["prose", &name],
        &["surface", "--repo", "docs"],
        &["site", "--docs", "docs", "--title", "x", "--out", "site"],
        &[
            "coverage", "--docs", "docs", "--repo", "docs", "--omit", odd,
        ],
    ];
    for args in cases {
        let text = run(dir.path(), args);
        let printed = stdout(&text);
        assert!(
            printed.is_ascii() && !printed.contains('\u{1b}'),
            "{args:?}"
        );
        assert!(printed.contains("\\u{202e}"), "{args:?}: {printed}");
        if args[0] == "site" {
            continue;
        }
        let mut args = args.to_vec();
        args.push("--json");
        let json = run(dir.path(), &args);
        assert!(json.stdout.is_ascii(), "{args:?}");
        let value: serde_json::Value = serde_json::from_slice(&json.stdout).expect("JSON");
        assert!(stdout(&json).contains("\\u202e"), "{args:?}: {value}");
    }
    for args in [&["links", "--docs", odd][..], &[odd], &["links", odd]] {
        let out = run(dir.path(), args);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stderr.is_ascii(), "{args:?}");
    }
}

#[test]
fn a_site_is_new_whole_or_absent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let at = |p: &str| dir.path().join(p);
    fs::create_dir_all(at("docs/sub")).expect("mkdir");
    fs::write(at("docs/a.md"), "# A\n").expect("write");
    fs::create_dir(at("taken")).expect("mkdir");
    symlink("nowhere", at("dangling")).expect("symlink");
    let site = |out: &str| {
        run(
            dir.path(),
            &["site", "--docs", "docs", "--title", "T", "--out", out],
        )
    };
    for out in [
        "taken",
        "dangling",
        "docs/site",
        "docs/sub/site",
        "taken/../docs/site",
        "none/site",
        "..",
        "/",
    ] {
        let done = site(out);
        assert_eq!(done.status.code(), Some(2), "{out}: {}", stdout(&done));
    }
    let entries = || {
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .expect("read dir")
            .map(|e| e.expect("entry").file_name().into_string().expect("UTF-8"))
            .collect();
        names.sort();
        names
    };
    assert_eq!(entries(), ["dangling", "docs", "taken"]);
    assert_eq!(fs::read_dir(at("taken")).expect("read").count(), 0);

    // A build that fails part-way: a page whose name is too long to write.
    let long = format!("docs/z{}.md", "z".repeat(250));
    fs::write(at(&long), "# Z\n").expect("write");
    let done = site("new");
    assert_eq!(done.status.code(), Some(2));
    assert_eq!(entries(), ["dangling", "docs", "taken"]);
    fs::remove_file(at(&long)).expect("remove");

    symlink("a.md", at("docs/link.md")).expect("symlink");
    assert_eq!(site("new").status.code(), Some(2));
    fs::remove_file(at("docs/link.md")).expect("remove");

    fs::write(at("docs/contents.md"), "# C\n").expect("write");
    assert_eq!(site("one").status.code(), Some(0));
    assert!(at("one/index.html").is_file() && at("one/contents.html").is_file());
    fs::write(at("docs/index.md"), "# I\n").expect("write");
    assert_eq!(site("two").status.code(), Some(2));
    assert_eq!(entries(), ["dangling", "docs", "one", "taken"]);
}

#[test]
fn hostile_markdown_is_read_in_a_bounded_time() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir(dir.path().join("docs")).expect("mkdir");
    let n = 10_000;
    let names: String = (0..500)
        .map(|i| format!("[`a{i}.name`](src:big.rs#L1) "))
        .collect();
    fs::write(
        dir.path().join("big.rs"),
        "fn a() { let xx = 1; name }\n".repeat(20_000),
    )
    .expect("write");
    for text in [
        ">".repeat(n),
        "[".repeat(n),
        "![b ".repeat(n) + &"](x)".repeat(n),
        "*a_".repeat(n),
        "# a\n".repeat(n),
        "<!--".repeat(n),
        names,
        String::new(),
        "---\n".to_owned(),
        "---\n---".to_owned(),
        "\u{feff}# x\r\n\r\n[a](src:big.rs#L99999999999999999999)".to_owned(),
    ] {
        fs::write(dir.path().join("docs/a.md"), &text).expect("write");
        for args in [
            &["links", "--docs", "docs"][..],
            &["citations", "--docs", "docs", "--repo", "."],
            &["prose", "docs/a.md"],
            &["ledger", "--repo", ".", "docs/a.md"],
            &["site", "--docs", "docs", "--title", "T", "--out", "site"],
        ] {
            let out = run(dir.path(), args);
            let code = out.status.code();
            assert!(matches!(code, Some(0 | 1)), "{args:?} {code:?}");
        }
        fs::remove_dir_all(dir.path().join("site")).expect("remove");
    }
    for bytes in [&b"a\0b"[..], b"\xff\xfe", &vec![b'a'; (2 << 20) + 1]] {
        fs::write(dir.path().join("docs/a.md"), bytes).expect("write");
        let out = run(dir.path(), &["links", "--docs", "docs"]);
        assert_eq!(out.status.code(), Some(2));
    }
}

#[test]
fn a_wrong_command_line_is_refused() {
    let corpus = here("tests/corpus");
    for args in [
        &[][..],
        &["nothing"],
        &["links"],
        &["links", "--docs"],
        &["links", "--docs", ""],
        &["links", "--docs", "docs", "--docs", "docs"],
        &["links", "--docs", "docs", "extra"],
        &["links", "--docs", "docs", "--unknown"],
        &["links", "--docs", "none"],
        &["links", "--docs", "repo/src"],
        &["ledger", "--repo", "repo"],
        &["ledger", "--repo", "repo", "ledger.md", "ledger.md"],
        &["prose"],
        &["prose", "none.md"],
        &["prose", "--allow", "none", "docs/index.md"],
        &["prose", "--allow", "one-word.txt", "docs/index.md"],
        &["surface", "--repo", "repo", "--words", "0"],
        &["site", "--docs", "docs", "--title", "T"],
        &[
            "site", "--docs", "docs", "--title", "T", "--out", "x", "--lang", "en\">",
        ],
    ] {
        let out = run(&corpus, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        assert!(stderr(&out).starts_with("stratum-explainer: "), "{args:?}");
    }
    for args in [&["--help"][..], &["--version"]] {
        assert_eq!(run(&corpus, args).status.code(), Some(0));
    }
    // Nothing to compare is not a pass.
    let none = run(&corpus, &["coverage", "--docs", "docs", "--repo", "repo"]);
    assert_eq!(none.status.code(), Some(1));
    let none = run(&corpus, &["ledger", "--repo", "repo", "allow.txt"]);
    assert_eq!(none.status.code(), Some(1));
}

#[test]
fn a_report_that_cannot_be_written_is_not_a_success() {
    let full = || {
        fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .expect("full")
    };
    let start = |args: &[&str]| {
        let mut command = Command::new(BIN);
        command.current_dir(skill()).args(args).stdin(Stdio::null());
        command
    };
    let links = ["links", "--docs", "example/docs"];
    let out = start(&links).stdout(full()).output().expect("run");
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("cannot write to standard output"));
    // A full standard error as well: no panic, whose status would be 101.
    let status = start(&links).stdout(full()).stderr(full()).status();
    assert_eq!(status.expect("run").code(), Some(2));
    let status = start(&["nothing"]).stderr(full()).status();
    assert_eq!(status.expect("run").code(), Some(2));
    // A reader that has gone away.
    let (reader, writer) = std::io::pipe().expect("pipe");
    drop(reader);
    let status = start(&links).stdout(writer).stderr(Stdio::null()).status();
    assert_eq!(status.expect("run").code(), Some(2));
    // A closed standard error.
    let status = Command::new("sh")
        .args(["-c", "exec \"$0\" nothing 2>&-", BIN])
        .status()
        .expect("sh");
    assert_eq!(status.code(), Some(2));
}

/// Make a directory tree of small files and give back its place.
fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for (name, text) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }
    dir
}

/// Every form of `text` with a character of two, three or four bytes put in
/// at one place, or put in place of what is there.
fn widened(text: &str) -> Vec<String> {
    let mut found = vec![text.to_owned()];
    for (at, c) in text
        .char_indices()
        .chain(std::iter::once((text.len(), ' ')))
    {
        for wide in ["\u{e9}", "\u{20ac}", "\u{1f950}", "\u{301}"] {
            let (before, after) = text.split_at(at);
            found.push(format!("{before}{wide}{after}"));
            if let Some(rest) = after.strip_prefix(c) {
                found.push(format!("{before}{wide}{rest}"));
            }
        }
    }
    found
}

#[test]
fn a_wide_character_anywhere_stops_no_check() {
    let mut page = String::from("---\ntitle: a\u{e9}\n\u{e9}: x\n---\n");
    for dest in [
        "http:a/xyz",
        "https:xyz",
        "https://example.org/a",
        "mailto:a@example.org",
        "mailto:",
        "src:a.rs#L1-L2",
        "src:a.rs",
        "SRC:%41.rs#L1",
        "b.md?x#second-step",
        "../a%20b.md",
        "x.svg",
    ] {
        for form in widened(dest) {
            page.push_str(&format!("[`tick`]({form}) ![x](<{form}>)\n\n"));
        }
    }
    for words in ["`Timer::tick`", "`GET /api/a`", "tick()", "a.rs"] {
        for form in widened(words) {
            page.push_str(&format!("[{form}](src:a.rs#L1) [{form}](src:a.rs#L4)\n\n"));
        }
    }
    let mut ledger = String::new();
    for form in widened("a.rs:1-2,3").iter().chain(&widened("key: value")) {
        ledger.push_str(&format!("`{form}`\n\n"));
    }
    let mut headings = String::new();
    for form in widened("## Second `step` *of* two") {
        headings.push_str(&format!("{form}\n\n"));
    }
    let mut source = String::from("impl Timer { fn tick(&self) {\n\u{e9}tick\u{e9} }\n}\n");
    for call in ["app.get('/api/a', x)", "fn tick() { \"}\" // {"] {
        for form in widened(call) {
            source.push_str(&form);
            source.push('\n');
        }
    }
    let mut screen = String::new();
    for part in [
        "<h1 class=\"a\">Your timers</h1>",
        "label=\"Start now\"",
        "{ name: 'My ${x} timer' }",
        "from './b'",
        "(\"The timer stopped.\")",
    ] {
        for form in widened(part) {
            screen.push_str(&form);
            screen.push('\n');
        }
    }
    let services: String = widened("  web: x").join("\n");
    let prose: String = widened("this page delves. the actual thing").join("\n\n");
    let mut files: Vec<(String, String)> = vec![
        ("docs/a.md".into(), page),
        ("docs/b.md".into(), headings),
        ("docs/prose.md".into(), prose),
        ("ledger.md".into(), ledger),
        ("repo/a.rs".into(), source),
        ("repo/app/page.tsx".into(), screen),
        ("repo/app/b.tsx".into(), "<h2>Part \u{e9}</h2>".into()),
        ("repo/c.yml".into(), format!("services:\n{services}\n")),
        ("repo/adr/A-1-\u{e9}.md".into(), "x".into()),
    ];
    let mut pictures = String::new();
    let drawing = "<svg xmlns=\"x\" viewBox=\"0 0 9 9\"><style>.a{fill:url(#a)}</style><g style=\"fill:rgb(1,2,3)\" fill=\"url(#b)\" width=\"9px\"/><use href=\"#a\"/></svg>";
    for (i, form) in widened(drawing).into_iter().enumerate() {
        pictures.push_str(&format!("![x](p{i}.svg)\n"));
        files.push((format!("docs/p{i}.svg"), form));
    }
    files.push(("docs/pictures.md".into(), pictures));
    let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (&**a, &**b)).collect();
    let dir = tree(&files);
    for args in [
        &["links", "--docs", "docs"][..],
        &["citations", "--docs", "docs", "--repo", "repo", "--all"],
        &["ledger", "--repo", "repo", "ledger.md"],
        &["prose", "docs/a.md", "docs/b.md", "docs/prose.md"],
        &[
            "coverage",
            "--docs",
            "docs",
            "--repo",
            "repo",
            "--dirs",
            ".",
            "--routes",
            "a.rs",
            "--compose",
            "c.yml",
            "--records",
            "adr",
        ],
        &["surface", "--repo", "repo"],
        &["diagrams", "--repo", "docs", "--dir", "."],
        &[
            "site", "--docs", "docs", "--title", "\u{e9}", "--out", "site",
        ],
    ] {
        let out = run(dir.path(), args);
        let code = out.status.code();
        assert!(
            matches!(code, Some(0 | 1)),
            "{} {code:?} {}",
            args[0],
            stderr(&out)
        );
        assert!(!out.stdout.is_empty() && out.stdout.is_ascii(), "{args:?}");
    }
}

/// The scheme of `src:app/x.rs` is not the directory `src`.
#[test]
fn the_scheme_of_a_citation_mentions_nothing() {
    for citation in [
        "[a](src:app/x.rs#L1)",
        "[a](<src:app/x.rs>)",
        "[a]( SRC:app/x.rs)",
        "[a][b]\n\n[b]: src:app/x.rs",
        "[a][b]\n\n[b]:\n  <src:app/x.rs>",
        "<src:app/x.rs>",
        "![a](src:app/x.rs)",
    ] {
        let dir = tree(&[
            ("docs/a.md", citation),
            ("repo/src/x.rs", "x"),
            ("repo/app/x.rs", "x"),
        ]);
        let args = [
            "coverage", "--docs", "docs", "--repo", "repo", "--dirs", ".",
        ];
        let out = run(dir.path(), &args);
        let text = stdout(&out);
        assert!(
            text.contains("MISSING   directory src\n"),
            "{citation}: {text}"
        );
        assert!(text.contains("mentioned directory app in a.md"), "{text}");
    }
    let dir = tree(&[("docs/a.md", "[a](src:src/x.rs)"), ("repo/src/x.rs", "x")]);
    let args = [
        "coverage", "--docs", "docs", "--repo", "repo", "--dirs", ".",
    ];
    assert_eq!(run(dir.path(), &args).status.code(), Some(0));
}

/// Work that an untrusted tree could multiply. Each took minutes, or
/// gigabytes, when it was done once for every mention.
#[test]
fn repeated_references_are_followed_once() {
    let big = "x\n".repeat(4 << 20);
    let sources = format!(
        "---\nsources:\n{}---\n```dot\na\n```\n",
        "- big.rs\n- huge.rs\n".repeat(100_000)
    );
    let ranges = format!("`big.rs:{}9`", "9999999999,".repeat(100_000));
    let dir = tree(&[
        ("repo/big.rs", &big),
        ("repo/diagrams/a.md", &sources),
        ("ledger.md", &ranges),
    ]);
    // Over the size that is read: it is there all the same.
    let huge = fs::File::create(dir.path().join("repo/huge.rs")).expect("create");
    huge.set_len(9 << 20).expect("length");
    let started = Instant::now();
    let out = run(dir.path(), &["diagrams", "--repo", "repo"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("2 source files named"),
        "{}",
        stdout(&out)
    );
    assert!(!stdout(&out).contains("no such file"));
    let out = run(dir.path(), &["ledger", "--repo", "repo", "ledger.md"]);
    assert_eq!(out.status.code(), Some(2));

    let part = "<h1>Word here</h1> label=\"x{y ".repeat(10_000);
    let imports: String = (0..60)
        .map(|i| format!("import x from '@/c/f{i}'\n"))
        .collect();
    let mut files: Vec<(String, &str)> = Vec::new();
    for i in 0..60 {
        files.push((format!("c/f{i}.tsx"), &part));
    }
    for i in 0..300 {
        files.push((format!("app/p{i}/page.tsx"), &imports));
    }
    let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (&**a, *b)).collect();
    let dir = tree(&files);
    let out = run(dir.path(), &["surface", "--repo", "."]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stdout(&out).contains("/p299 page"));
    assert!(started.elapsed() < Duration::from_secs(50));
}

/// A check that passes over a document has to say so.
#[test]
fn a_document_that_is_not_read_is_a_finding() {
    use std::os::unix::ffi::OsStrExt as _;
    let dir = tree(&[
        ("docs/a.md", "[`x_y`](src:x.rs) x.rs"),
        ("repo/d/x.rs", "x_y"),
        ("repo/x.rs", "x_y"),
        ("other.md", "x"),
    ]);
    let checks: [&[&str]; 3] = [
        &["links", "--docs", "docs"],
        &["citations", "--docs", "docs", "--repo", "repo"],
        &[
            "coverage", "--docs", "docs", "--repo", "repo", "--dirs", ".", "--omit", "d",
        ],
    ];
    for args in checks {
        assert_eq!(run(dir.path(), args).status.code(), Some(0), "{args:?}");
    }
    symlink("../other.md", dir.path().join("docs/linked.md")).expect("symlink");
    for args in checks {
        let out = run(dir.path(), args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(
            stdout(&out).contains("not read: linked.md: a symbolic link"),
            "{}",
            stdout(&out)
        );
    }
    fs::remove_file(dir.path().join("docs/linked.md")).expect("remove");
    let odd = std::ffi::OsStr::from_bytes(b"docs/\xff.md");
    if fs::write(dir.path().join(odd), "x").is_ok() {
        for args in checks {
            let out = run(dir.path(), args);
            assert_eq!(out.status.code(), Some(1), "{args:?}");
            assert!(stdout(&out).contains("not read: 1 name that is not UTF-8"));
        }
    }
}

#[test]
fn a_linked_diagram_directory_inside_the_checkout_is_read() {
    let dir = tree(&[
        ("repo/art/a.mmd", "x"),
        ("repo/art/in/b.md", "```dot\n```\n"),
    ]);
    fs::create_dir(dir.path().join("repo/docs")).expect("mkdir");
    symlink("../art", dir.path().join("repo/docs/diagrams")).expect("symlink");
    symlink("..", dir.path().join("repo/art/round")).expect("symlink");
    let out = run(dir.path(), &["diagrams", "--repo", "repo"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("docs/diagrams: 2 diagram sources"),
        "{}",
        stdout(&out)
    );
}

/// A site with a picture cut short must not be given its name.
#[test]
fn a_picture_that_cannot_be_written_stops_the_build() {
    let dir = tree(&[("docs/a.md", "![x](p.png)\n")]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.resize(1 << 20, 0);
    fs::write(dir.path().join("docs/p.png"), &png).expect("write");
    // The limit is in blocks of 512 or 1,024 bytes: over a page, under the
    // picture. With the signal ignored, the write itself fails.
    let script = "trap '' 25; ulimit -f 64; exec \"$0\" site --docs docs --title T --out site";
    let out = Command::new("sh")
        .args(["-c", script, BIN])
        .current_dir(dir.path())
        .output()
        .expect("sh");
    assert_eq!(out.status.code(), Some(2), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("p.png: cannot write"),
        "{}",
        stderr(&out)
    );
    assert_eq!(fs::read_dir(dir.path()).expect("read").count(), 1);

    fs::write(dir.path().join("docs/p.png"), "not a picture").expect("write");
    let out = run(
        dir.path(),
        &["site", "--docs", "docs", "--title", "T", "--out", "site"],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).contains("not the picture its name says"));
    assert!(!dir.path().join("site/p.png").exists());
}

#[test]
fn two_documents_cannot_share_a_page() {
    let site = ["site", "--docs", "docs", "--title", "T", "--out", "site"];
    let dir = tree(&[("docs/a.md", "x"), ("docs/a.html/b.md", "x")]);
    let out = run(dir.path(), &site);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains("a.md: its page a.html has the name of a directory"),
        "{}",
        stderr(&out)
    );
    let dir = tree(&[
        ("docs/a.md", "x"),
        ("docs/a.md.md", "x"),
        ("docs/x y/b.md", "x"),
    ]);
    let out = run(dir.path(), &site);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(dir.path().join("site/a.md.html").is_file());
    let page = fs::read_to_string(dir.path().join("site/index.html")).expect("read");
    assert!(page.contains("id=\"section:x%20y\""), "{page}");
    assert!(page.contains("#section:x%2520y\""), "{page}");
}

#[test]
fn an_inventory_says_why_a_file_was_not_read() {
    let large = format!("// {}\n", "x".repeat(1 << 20));
    let page = "import A from \"../a\";\nimport B from \"../b\";\n";
    let dir = tree(&[
        ("app/page.tsx", page),
        ("a.tsx", &large),
        ("b.tsx", "a\0b"),
        ("diagrams/a.md", &large.repeat(2)),
        ("diagrams/b.md", "a\0b"),
    ]);
    for (args, at) in [
        (&["surface", "--repo", "."][..], ["a.tsx", "b.tsx"]),
        (
            &["diagrams", "--repo", "."][..],
            ["diagrams/a.md", "diagrams/b.md"],
        ),
    ] {
        let out = run(dir.path(), args);
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        let why = ["larger than the limit", "not UTF-8 text"];
        let lines = format!(
            "not read: {}: {}\nnot read: {}: {}\n",
            at[0], why[0], at[1], why[1]
        );
        assert!(stdout(&out).contains(&lines), "{}", stdout(&out));
        let out = run(dir.path(), &[args, &["--json"]].concat());
        let json: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("JSON");
        assert_eq!(
            json["not_read"],
            serde_json::json!([
                {"file": at[0], "reason": why[0]},
                {"file": at[1], "reason": why[1]},
            ])
        );
    }
}

#[test]
fn a_million_headings_are_refused() {
    let dir = tree(&[("docs/a.md", &"#\n".repeat(1 << 20))]);
    let out = run(dir.path(), &["links", "--docs", "docs"]);
    assert_eq!(out.status.code(), Some(2));
    let limit = "docs: links and headings that take more than 134217728 bytes";
    assert!(stderr(&out).contains(limit), "{}", stderr(&out));
}

#[test]
fn a_document_read_alone_has_the_same_limit() {
    // Pictures one inside another, of which each keeps 2,000 bytes of the
    // words of the innermost; and a million headings.
    let deep = 70_000;
    let nested = format!(
        "{}{}{}\n\n```dot\nx\n```\n",
        "![".repeat(deep),
        "w".repeat(2_000),
        "]()".repeat(deep)
    );
    let dir = tree(&[
        ("diagrams/a.md", &nested),
        ("diagrams/b.md", "# B\n\n```dot\nx\n```\n"),
        ("c.md", &"#\n".repeat(1 << 20)),
    ]);
    let limit = "links and headings that take more than 134217728 bytes, counting 128 for each beside its words";
    let out = run(dir.path(), &["diagrams", "--repo", "."]);
    assert_eq!(out.status.code(), Some(0));
    let shown = stdout(&out);
    assert!(shown.starts_with("diagrams/b.md: B: 1 diagram,"), "{shown}");
    let line = format!("\nnot read: diagrams/a.md: {limit}\n");
    assert!(shown.contains(&line), "{shown}");
    for args in [&["prose", "c.md"][..], &["ledger", "--repo", ".", "c.md"]] {
        let out = run(dir.path(), args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let why = format!("stratum-explainer: c.md: {limit}; split the document (");
        assert!(stderr(&out).starts_with(&why), "{}", stderr(&out));
    }
}

#[test]
fn a_long_title_or_revision_is_cut_and_the_report_says_so() {
    let (whole, long) = ("\u{e9}".repeat(200), "\u{e9}".repeat(201));
    let text = |t: &str| format!("---\ncommit: {t}\n---\n# {t}\n\n```dot\nx\n```\n");
    let dir = tree(&[
        ("diagrams/a.md", &text(&whole)),
        ("diagrams/b.md", &text(&long)),
    ]);
    let printed = "\\u{e9}".repeat(200);
    let out = run(dir.path(), &["diagrams", "--repo", "."]);
    let rest = "1 diagram, 0 source files named, at revision";
    assert!(
        stdout(&out).starts_with(&format!(
            "diagrams/a.md: {printed}: {rest} {printed}\ndiagrams/b.md: {printed} [cut]: {rest} {printed} [cut]\n"
        )),
        "{}",
        stdout(&out)
    );
    let out = run(dir.path(), &["diagrams", "--repo", ".", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("JSON");
    for (at, cut) in [(0, false), (1, true)] {
        let topic = &json["documents"][at];
        for key in ["title", "revision"] {
            assert_eq!(topic[key], whole.as_str());
            assert_eq!(topic[format!("{key}_cut")], cut);
        }
    }
}

/// A phrase is looked for in the whole text, and 200 characters are kept.
#[test]
fn long_words_found_are_cut_and_the_report_says_so() {
    // `the actual ` is 11 characters.
    let (whole, long) = ("\u{e9}".repeat(189), "\u{e9}".repeat(190));
    let text = format!("The actual {whole}.\n\nThe actual {long}.\n\nThe actual {long}x.\n");
    let dir = tree(&[
        ("a.md", &text),
        ("allow.txt", &format!("the actual {long}x\n")),
    ]);
    let args = ["prose", "--allow", "allow.txt", "a.md"];
    let out = run(dir.path(), &args);
    assert_eq!(out.status.code(), Some(1));
    let printed = format!("emphasis: the actual {}", "\\u{e9}".repeat(189));
    let start = format!("a.md:1: {printed}\na.md:3: {printed} [cut]\na.md: 9 words\n");
    assert!(stdout(&out).starts_with(&start), "{}", stdout(&out));
    let out = run(dir.path(), &[&args[..], &["--json"]].concat());
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("JSON");
    let kept = format!("the actual {whole}");
    assert_eq!(
        json["files"][0]["phrases"],
        serde_json::json!([
            {"line": 1, "group": "emphasis", "phrase": kept, "phrase_cut": false},
            {"line": 3, "group": "emphasis", "phrase": kept, "phrase_cut": true},
        ])
    );
}

/// 200 are listed of one file and 5,000 of all; every one is counted.
#[test]
fn phrases_that_are_not_listed_are_counted_and_the_report_says_so() {
    let dir = tree(&[
        ("full.md", &"fixture\n".repeat(200)),
        ("over.md", &"fixture\n".repeat(201)),
        ("one.md", "a fixture\n"),
        ("none.md", "words\n"),
    ]);
    let look = |full: usize, rest: &[&str]| {
        let args = [&["prose"][..], &vec!["full.md"; full], rest].concat();
        let (text, json) = (
            run(dir.path(), &args),
            run(dir.path(), &[&args[..], &["--json"]].concat()),
        );
        assert_eq!(text.status.code(), Some(1));
        assert_eq!(json.status.code(), Some(1));
        let json: serde_json::Value = serde_json::from_str(&stdout(&json)).expect("JSON");
        (stdout(&text), json)
    };
    let marks = |json: &serde_json::Value| -> Vec<(usize, bool)> {
        let files = json["files"].as_array().expect("files");
        let phrases = files.iter().filter_map(|f| f["phrases"].as_array());
        phrases
            .map(|p| {
                let marks = p.iter().filter(|h| h["not_listed"] == true).count();
                (p.len() - marks, marks == 1)
            })
            .collect()
    };
    let (text, json) = look(0, &["over.md", "one.md"]);
    assert_eq!(marks(&json), [(200, true), (1, false)]);
    assert_eq!(json["found"], 202);
    assert!(text.contains("\nover.md: more than 200, the rest not listed\nover.md: 201 words\n"));

    let (text, json) = look(25, &["none.md"]);
    assert!(!text.contains("not listed"));
    assert_eq!(json["found"], 5_000);
    let (text, json) = look(25, &["one.md", "none.md", "over.md"]);
    assert_eq!(
        marks(&json)[24..],
        [(200, false), (0, true), (0, false), (0, true)]
    );
    assert_eq!(json["found"], 5_202);
    assert_eq!(
        text.lines().filter(|l| l.contains(": evidence: ")).count(),
        5_000
    );
    let end = "\none.md: more than 5000 in all files, the rest not listed\none.md: 2 words\nnone.md: 1 word\nover.md: more than 5000 in all files, the rest not listed\nover.md: 201 words\nevidence: how a claim was checked, which belongs in the ledger\n5202 phrases to look at\n";
    assert!(text.ends_with(end), "{text}");
}

#[test]
fn a_long_address_is_cut_and_the_report_says_so() {
    let link = |n: usize| format!("src:{}", "\u{e9}".repeat(n - 4));
    let (whole, long) = (link(300), link(301));
    let text = format!("[a]({whole})\n[b]({long})\n![c]({whole})\n![d]({long})\n");
    let dir = tree(&[("a.md", &text)]);
    let look = |args: &[&str], list: &str, key: &str| {
        let out = run(dir.path(), args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        let json: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("JSON");
        let rows = json[list].as_array().expect("list").clone();
        rows.iter()
            .map(|r| {
                assert_eq!(r[key], whole.as_str());
                r[format!("{key}_cut")].as_bool().expect("mark")
            })
            .collect::<Vec<_>>()
    };
    let links = look(&["links", "--docs", ".", "--json"], "faults", "link");
    assert_eq!(links, [false, true]);
    let args = ["citations", "--docs", ".", "--repo", ".", "--json"];
    assert_eq!(
        look(&args, "citations", "target"),
        [false, true, false, true]
    );
}
