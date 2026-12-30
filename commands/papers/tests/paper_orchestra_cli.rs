//! End-to-end tests of the `stratum-papers` binary: exit-code conventions,
//! file/directory papers and the JSON outputs.

use std::path::Path;
use std::process::{Command, Output};

fn po(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stratum-papers"))
        .args(args)
        .output()
        .expect("run stratum-papers")
}

fn code(o: &Output) -> i32 {
    o.status.code().expect("exit code")
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn s(p: &Path) -> &str {
    p.to_str().expect("utf-8 path")
}

/// A score document in the documented schema with every axis at `v`.
fn score_doc(v: f64) -> String {
    let axes = [
        "scientific_depth",
        "technical_execution",
        "logical_flow",
        "writing_clarity",
        "evidence_presentation",
        "academic_style",
    ];
    let body: Vec<String> = axes
        .iter()
        .map(|a| format!("\"{a}\":{{\"score\":{v}}}"))
        .collect();
    format!(
        "{{\"overall_score\":{v},\"axis_scores\":{{{}}}}}",
        body.join(",")
    )
}

fn write(p: &Path, body: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

#[test]
fn help_exits_zero_and_lists_subcommands() {
    let o = po(&["--help"]);
    assert_eq!(code(&o), 0);
    for name in [
        "init",
        "validate-inputs",
        "consistency",
        "validate-outline",
        "anti-leakage",
        "claim-evidence",
        "orphan-cites",
        "citation-coverage",
        "verify-refs",
        "reverse-outline",
        "score-delta",
        "decision-band",
        "score-trajectory",
        "concession-guard",
        "worklog",
        "arxiv-preflight",
    ] {
        assert!(out(&o).contains(name), "{name} missing from help");
    }
}

#[test]
fn usage_errors_exit_64_and_help_exits_zero() {
    for args in [
        &["score-delta"][..],
        &["concession-guard"],
        &["orphan-cites"],
        &["no-such-subcommand"],
        &["arxiv-preflight"],
    ] {
        assert_eq!(code(&po(args)), 64, "{args:?}");
    }
    assert_eq!(code(&po(&["score-delta", "--help"])), 0);
    assert_eq!(code(&po(&["--version"])), 0);
}

#[test]
fn init_then_validate_inputs() {
    let d = tempfile::tempdir().unwrap();
    let ws = d.path().join("ws");
    assert_eq!(code(&po(&["init", "--out", s(&ws)])), 0);
    assert!(ws.join("inputs/figures").is_dir());
    assert!(!ws.join("inputs/template.tex").exists());
    // Non-empty without --force.
    assert_eq!(code(&po(&["init", "--out", s(&ws)])), 1);
    assert_eq!(code(&po(&["init", "--out", s(&ws), "--force"])), 0);
    // Missing inputs -> 2.
    assert_eq!(code(&po(&["validate-inputs", "--workspace", s(&ws)])), 2);
    write(&ws.join("inputs/idea.md"), "");
    write(&ws.join("inputs/experimental_log.md"), "x 1 2 3 4 5 6");
    assert_eq!(code(&po(&["validate-inputs", "--workspace", s(&ws)])), 1);
    write(
        &ws.join("inputs/idea.md"),
        "# Problem Statement\nWe propose a method.\n# Core Hypothesis\nOur approach improves accuracy through regularisation of features during training across many epochs, \
         which we validate with controlled comparisons against strong published baselines under matched training budgets on standard benchmark datasets, reporting means and intervals over repeated runs with fixed seeds and identical preprocessing for every compared system.",
    );
    write(
        &ws.join("inputs/experimental_log.md"),
        "## 1. Experimental Setup\nTrained.\n## 2. Raw Numeric Data\n| M | Acc |\n|---|---|\n| A | 91.2 |\n| B | 89.5 |\n| C | 88.1 |\n| D | 70.3 |\n",
    );
    let o = po(&["validate-inputs", "--workspace", s(&ws)]);
    assert_eq!(code(&o), 0, "{} {}", out(&o), err(&o));
}

#[test]
fn score_delta_and_decision_band_exit_codes() {
    let d = tempfile::tempdir().unwrap();
    let (a, b) = (d.path().join("a.json"), d.path().join("b.json"));
    write(&a, &score_doc(70.0));
    write(&b, &score_doc(82.0));
    let o = po(&["score-delta", "--prev", s(&a), "--curr", s(&b)]);
    assert_eq!(code(&o), 5, "{}", out(&o));
    assert!(out(&o).contains("\"decision\": \"HALT_TARGET_MET\""));
    assert_eq!(
        code(&po(&["score-delta", "--prev", s(&b), "--curr", s(&a)])),
        1
    );
    assert_eq!(
        code(&po(&[
            "score-delta",
            "--prev",
            "/nonexistent",
            "--curr",
            s(&a)
        ])),
        3
    );
    let o = po(&["decision-band", "74.6"]);
    assert_eq!(code(&o), 0);
    assert!(out(&o).contains("\"decision_band\": \"Minor Revision\""));
    assert_eq!(code(&po(&["decision-band", "70", "--accept-min", "10"])), 2);
}

#[test]
fn score_delta_fails_closed_on_missing_or_misnamed_scores() {
    let d = tempfile::tempdir().unwrap();
    let (p, c, ok) = (
        d.path().join("p.json"),
        d.path().join("c.json"),
        d.path().join("ok.json"),
    );
    write(&p, r#"{"overall":70}"#);
    write(&c, r#"{"overall":40}"#);
    write(&ok, &score_doc(60.0));
    let o = po(&["score-delta", "--prev", s(&p), "--curr", s(&c)]);
    assert_eq!(code(&o), 3, "{}", out(&o));
    assert!(
        err(&o).contains("p.json") && err(&o).contains("overall_score"),
        "{}",
        err(&o)
    );
    // A missing axis, a non-numeric axis and a non-numeric overall are each input errors.
    for (body, key) in [
        (
            r#"{"overall_score":70,"axis_scores":{}}"#,
            "scientific_depth",
        ),
        (
            r#"{"overall_score":70,"axis_scores":{"scientific_depth":{"score":"high"}}}"#,
            "scientific_depth",
        ),
        (r#"{"overall_score":"70"}"#, "overall_score"),
    ] {
        write(&c, body);
        let o = po(&["score-delta", "--prev", s(&ok), "--curr", s(&c)]);
        assert_eq!(code(&o), 3, "{body}");
        assert!(
            err(&o).contains("c.json") && err(&o).contains(key),
            "{}",
            err(&o)
        );
    }
}

#[test]
fn score_delta_derives_the_plateau_streak_from_the_worklog() {
    let d = tempfile::tempdir().unwrap();
    let (wl, prev, curr) = (
        d.path().join("worklog.json"),
        d.path().join("prev.json"),
        d.path().join("curr.json"),
    );
    // Baseline 60, then two accepted gains under 1.0, with a revert in between.
    write(
        &wl,
        r#"{"iterations":[
        {"iter":0,"decision":"ACCEPT_IMPROVED","score":{"overall_score":60.0}},
        {"iter":1,"decision":"ACCEPT_IMPROVED","score":{"overall_score":60.4}},
        {"iter":2,"decision":"REVERT_OVERALL_DECREASED","score":{"overall_score":50.0}},
        {"iter":3,"decision":"ACCEPT_IMPROVED","score":{"overall_score":60.9}}]}"#,
    );
    write(&prev, &score_doc(60.9));
    write(&curr, &score_doc(61.2));
    let o = po(&[
        "score-delta",
        "--prev",
        s(&prev),
        "--curr",
        s(&curr),
        "--worklog",
        s(&wl),
    ]);
    assert_eq!(code(&o), 4, "{}{}", out(&o), err(&o));
    assert!(out(&o).contains("\"decision\": \"HALT_PLATEAU\""));
    assert!(out(&o).contains("\"consecutive_small\": 3"));
    // A big gain in the worklog resets the streak.
    write(&curr, &score_doc(70.0));
    let o = po(&[
        "score-delta",
        "--prev",
        s(&prev),
        "--curr",
        s(&curr),
        "--worklog",
        s(&wl),
    ]);
    assert_eq!(code(&o), 0, "{}", out(&o));
    // The explicit flag still works, and an absent worklog counts as empty.
    write(&curr, &score_doc(61.2));
    let o = po(&[
        "score-delta",
        "--prev",
        s(&prev),
        "--curr",
        s(&curr),
        "--consecutive-small",
        "2",
    ]);
    assert_eq!(code(&o), 4);
    let o = po(&[
        "score-delta",
        "--prev",
        s(&prev),
        "--curr",
        s(&curr),
        "--worklog",
        s(&d.path().join("none.json")),
    ]);
    assert_eq!(code(&o), 0);
    // Both at once is a usage error.
    let o = po(&[
        "score-delta",
        "--prev",
        s(&prev),
        "--curr",
        s(&curr),
        "--worklog",
        s(&wl),
        "--consecutive-small",
        "1",
    ]);
    assert_eq!(code(&o), 64);
}

#[test]
fn concession_guard_fails_closed_on_the_reviewers_da_fixture() {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("da.json");
    for (body, needle) in [
        // missing severity (the key is misnamed)
        (
            r#"{"rounds":[{"round":1,"findings":[{"id":"c","Severity":"critical"}]}]}"#,
            "severity",
        ),
        // string round
        (r#"{"rounds":[{"round":"1","findings":[]}]}"#, "round"),
        // missing round
        (r#"{"rounds":[{"findings":[]}]}"#, "round"),
        // unknown severity
        (
            r#"{"rounds":[{"round":1,"findings":[{"id":"c","severity":"fatal"}]}]}"#,
            "severity",
        ),
    ] {
        write(&log, body);
        let o = po(&["concession-guard", "--log", s(&log)]);
        assert_eq!(code(&o), 3, "{body}: {}", out(&o));
        assert!(err(&o).contains(needle), "{}", err(&o));
    }
    // Upper-case severities are accepted and a critical still blocks.
    write(
        &log,
        r#"{"rounds":[{"round":1,"findings":[{"id":"c","severity":"CRITICAL","attack":"x"}]}]}"#,
    );
    assert_eq!(code(&po(&["concession-guard", "--log", s(&log)])), 1);
    // Two concessions in one round: the second is rejected.
    write(
        &log,
        r#"{"rounds":[{"round":1,"findings":[
        {"id":"a","severity":"major","conceded":true,"rebuttal_score":5},
        {"id":"b","severity":"major","conceded":true,"rebuttal_score":5}]}]}"#,
    );
    let o = po(&["concession-guard", "--log", s(&log)]);
    assert_eq!(code(&o), 2, "{}", out(&o));
}

#[test]
fn worklog_rejects_a_score_without_a_numeric_overall() {
    let d = tempfile::tempdir().unwrap();
    let (wl, sc) = (d.path().join("worklog.json"), d.path().join("score.json"));
    write(&sc, r#"{"overall":61.5}"#);
    let o = po(&[
        "worklog",
        "--worklog",
        s(&wl),
        "--iter",
        "0",
        "--score",
        s(&sc),
        "--decision",
        "ACCEPT_IMPROVED",
    ]);
    assert_eq!(code(&o), 3, "{}", err(&o));
    assert!(err(&o).contains("score.json") && err(&o).contains("overall_score"));
    assert!(!wl.exists(), "nothing is written on an input error");
}

#[test]
fn concession_guard_blocks_on_standing_critical() {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("log.json");
    write(
        &log,
        r#"{"rounds":[{"round":1,"findings":[{"id":"F1","severity":"critical","attack":"x","rebuttal_score":2,"conceded":true}]}]}"#,
    );
    let o = po(&["concession-guard", "--log", s(&log)]);
    assert_eq!(code(&o), 1);
    assert!(out(&o).contains("recommended action: REVERT"));
    write(&log, r#"{"rounds":[]}"#);
    assert_eq!(code(&po(&["concession-guard", "--log", s(&log)])), 3);
}

#[test]
fn worklog_appends_and_tracks_best() {
    let d = tempfile::tempdir().unwrap();
    let (wl, sc) = (d.path().join("w/worklog.json"), d.path().join("score.json"));
    write(&sc, r#"{"overall_score": 61.5}"#);
    for i in ["0", "1"] {
        let o = po(&[
            "worklog",
            "--worklog",
            s(&wl),
            "--iter",
            i,
            "--score",
            s(&sc),
            "--decision",
            "ACCEPT_IMPROVED",
        ]);
        assert_eq!(code(&o), 0, "{}", err(&o));
    }
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&wl).unwrap()).unwrap();
    assert_eq!(v["iterations"].as_array().unwrap().len(), 2);
    assert_eq!(v["best_iter"], 0, "first maximal entry wins");
}

#[test]
fn papers_may_be_directories_with_inputs() {
    let d = tempfile::tempdir().unwrap();
    write(
        &d.path().join("paper/main.tex"),
        "\\documentclass{article}\n\\begin{document}\n\\input{sec/a}\n\\bibliography{refs}\n\\end{document}\n",
    );
    write(
        &d.path().join("paper/sec/a.tex"),
        "\\section{A}\nSee \\citep{known} and \\textcite[p.~2]{ghost}.\n",
    );
    write(
        &d.path().join("paper/refs.bib"),
        "@article{known,\n title={T}}\n@article{spare,\n title={U}}\n",
    );
    let (paper, bib) = (d.path().join("paper"), d.path().join("paper/refs.bib"));
    let o = po(&["orphan-cites", s(&paper), s(&bib)]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains("ghost"));
    assert!(
        out(&o).contains("spare"),
        "unused keys are listed even when orphans exist"
    );
    // Anti-leakage on the same directory.
    assert_eq!(code(&po(&["anti-leakage", s(&paper)])), 0);
}

#[test]
fn missing_and_refused_includes_are_warned_on_every_paper_gate() {
    let d = tempfile::tempdir().unwrap();
    write(
        &d.path().join("paper/main.tex"),
        "\\begin{document}\n\\input{nowhere}\n\\input{/etc/hostname}\n\\cite{known}\n\\end{document}\n",
    );
    write(&d.path().join("refs.bib"), "@article{known,\n title={T}}\n");
    let (paper, bib) = (d.path().join("paper"), d.path().join("refs.bib"));
    let o = po(&["orphan-cites", s(&paper), s(&bib)]);
    assert_eq!(code(&o), 2);
    assert!(
        err(&o).contains("nowhere") && err(&o).contains("/etc/hostname"),
        "{}",
        err(&o)
    );
    let pool = d.path().join("pool.json");
    write(&pool, r#"{"papers":[{"bibtex_key":"known"}]}"#);
    let (code, text) = ran(&["citation-coverage", "--tex", s(&paper), "--pool", s(&pool)]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("main.tex:2: `nowhere`: there is no such file"));
    assert!(text.contains("main.tex:3: `/etc/hostname`: it is outside"));
}

/// The gates that read a paper, each with the words of its pass.
struct Gates {
    dir: tempfile::TempDir,
}

const PASSES: [&str; 5] = [
    "OK: no anti-leakage",
    "OK: no orphan",
    "PASS",
    "PASS",
    "no structural flags\n",
];

impl Gates {
    /// A paper on which every gate passes, with `line` in it.
    fn new(line: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("log.md"),
            "| run | accuracy |\n|---|---|\n| a | 91.5 |\n",
        );
        write(&dir.path().join("ledger.json"), r#"{"entries":[]}"#);
        write(
            &dir.path().join("refs.bib"),
            "@article{known,\n title={T}}\n",
        );
        write(
            &dir.path().join("paper/main.tex"),
            &format!("\\documentclass{{article}}\n\\begin{{document}}\n{line}\n\\cite{{known}}\n\\end{{document}}\n"),
        );
        Self { dir }
    }

    fn at(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join(name)
    }

    /// Runs every gate: the status and what was printed.
    fn run(&self) -> [(i32, String); 5] {
        let paper = self.at("paper");
        let (paper, bib) = (s(&paper).to_string(), self.at("refs.bib"));
        let claims = |kind: &str, name: &str| {
            ran(&[
                "claim-evidence",
                "--paper",
                &paper,
                kind,
                s(&self.at(name)),
                "--out",
                s(&self.at(&format!("{name}-report.json"))),
                "--out-md",
                s(&self.at(&format!("{name}-report.md"))),
            ])
        };
        [
            ran(&["anti-leakage", &paper]),
            ran(&["orphan-cites", &paper, s(&bib)]),
            claims("--log", "log.md"),
            claims("--ledger", "ledger.json"),
            ran(&[
                "reverse-outline",
                "--paper",
                &paper,
                "--out",
                s(&self.at("outline.md")),
                "--json",
                s(&self.at("outline.json")),
            ]),
        ]
    }

    const REPORTS: [&'static str; 6] = [
        "log.md-report.json",
        "log.md-report.md",
        "ledger.json-report.json",
        "ledger.json-report.md",
        "outline.md",
        "outline.json",
    ];

    fn reports(&self) -> Vec<String> {
        Self::REPORTS
            .iter()
            .map(|name| std::fs::read_to_string(self.at(name)).unwrap())
            .collect()
    }

    fn refused(&self, name: &str, why: &str) {
        for ((code, text), pass) in self.run().iter().zip(PASSES) {
            assert_eq!(*code, 2, "{text}");
            assert!(!text.contains(pass), "{text}");
            assert!(text.contains("this is not a pass"), "{text}");
            assert!(
                text.contains(&format!("main.tex:3: `{name}`: {why}")),
                "{text}"
            );
        }
        for report in self.reports() {
            assert!(report.contains(&format!("`{name}`")), "{report}");
        }
    }

    fn passed(&self) {
        for (code, text) in self.run() {
            assert_eq!(code, 0, "{text}");
        }
        for report in self.reports() {
            assert!(
                !report.contains("ncomplete") && !report.contains("not_read"),
                "{report}"
            );
        }
    }
}

#[test]
fn a_gate_does_not_pass_over_an_include_it_did_not_read() {
    let gates = Gates::new("\\input{sections/results}");
    gates.refused("sections/results", "there is no such file");
    write(&gates.at("paper/sections/results.tex"), "Text.\n");
    gates.passed();
    Gates::new("\\include{sections/results}").refused("sections/results", "there is no such file");
    Gates::new("\\input{sections/#1}").refused("sections/#1", "its name is made by a macro");

    // A directory in the place of the file.
    let gates = Gates::new("\\input{odd}");
    std::fs::create_dir(gates.at("paper/odd.tex")).unwrap();
    gates.refused("odd", "it cannot be read: not a regular file");

    // In a file that is itself included.
    let gates = Gates::new("\\input{a}");
    write(&gates.at("paper/a.tex"), "\n\\input{b}\n");
    for (code, text) in gates.run() {
        assert_eq!(code, 2, "{text}");
        assert!(
            text.contains("a.tex:2: `b`: there is no such file"),
            "{text}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_gate_does_not_pass_over_a_link_to_nowhere() {
    let gates = Gates::new("\\input{a}");
    std::os::unix::fs::symlink("nowhere", gates.at("paper/a.tex")).unwrap();
    gates.refused("a", "it cannot be read: a link to nowhere");
}

#[test]
fn comments_and_files_outside_the_paper_leave_the_status_alone() {
    Gates::new("% \\input{gone}").passed();
    for name in ["../gone", "../shared", "/gone/a", "~/gone"] {
        let gates = Gates::new(&format!("\\input{{{name}}}"));
        write(&gates.at("shared.tex"), "someone@example.org");
        gates.passed();
        for (_, text) in gates.run() {
            assert!(
                text.contains(&format!(
                    "WARN: \\input/\\include not followed: main.tex:3: `{name}`: it is outside"
                )),
                "{text}"
            );
        }
    }
}

#[test]
fn a_file_that_comes_with_tex_is_not_part_of_the_paper() {
    for name in ["glyphtounicode", "glyphtounicode.tex", "epsf", "pstricks"] {
        let gates = Gates::new(&format!("\\input{{{name}}}"));
        gates.passed();
        for (_, text) in gates.run() {
            let warning = format!("main.tex:3: `{name}`: it is not in the paper and is taken");
            assert!(text.contains(&warning), "{text}");
        }
    }

    // The paper's own file of that name is read and checked.
    let gates = Gates::new("\\input{glyphtounicode}");
    write(
        &gates.at("paper/glyphtounicode.tex"),
        "someone@example.org \\cite{ghost}.\n\nWe reach 77.7\\% accuracy on the held-out part of the data that we describe in this paper.\n",
    );
    let runs = gates.run();
    for ((code, text), want) in runs.iter().zip([1, 1, 1, 1, 0]) {
        assert_eq!(*code, want, "{text}");
        assert!(!text.contains("taken for"), "{text}");
    }
    assert!(gates.reports()[4].contains("held-out"));

    // A missing file beside it is still missing.
    let gates = Gates::new("\\input{gone}\n\\input{glyphtounicode}");
    gates.refused("gone", "there is no such file");
}

#[test]
fn a_file_that_includes_itself_leaves_the_status_alone() {
    let gates = Gates::new("\\input{a}");
    write(&gates.at("paper/a.tex"), "\\input{a}\n");
    gates.passed();
    for (_, text) in gates.run() {
        assert!(text.contains("it includes itself (its text was checked once)"));
    }
}

#[test]
fn findings_are_still_shown_beside_an_include_that_was_not_read() {
    let gates = Gates::new(
        "someone@example.org \\cite{ghost}.\n\nWe reach 77.7\\% accuracy.\n\\input{gone}",
    );
    let wants = [
        "email: someone@example.org",
        "  - ghost",
        "[77.7",
        "[77.7]",
        "Reverse outline: ",
    ];
    for ((code, text), want) in gates.run().iter().zip(wants) {
        assert_eq!(*code, 2, "{text}");
        assert!(
            text.contains(want) && text.contains("main.tex:6: `gone`"),
            "{text}"
        );
    }
    // A .bib file without entries was, and is, an error of its own.
    write(&gates.at("refs.bib"), "");
    let (code, text) = &gates.run()[1];
    assert!(
        *code == 2 && text.contains("no @entry keys") && text.contains("`gone`"),
        "{text}"
    );
}

#[test]
fn claim_evidence_log_and_ledger_modes() {
    let d = tempfile::tempdir().unwrap();
    let tex = d.path().join("p.tex");
    write(
        &tex,
        "\\begin{document}\n\\section{R}\nWe reach \\ledger[pct]{a.acc} here. A made-up 77.7\\% gain.\n\\ledger{gone}\n\\end{document}\n",
    );
    let ledger = d.path().join("ledger.json");
    write(
        &ledger,
        r#"{"entries":[{"id":"a.acc","value":0.9,"text":"90%"}]}"#,
    );
    let (rep, md) = (d.path().join("r.json"), d.path().join("r.md"));
    let o = po(&[
        "claim-evidence",
        "--paper",
        s(&tex),
        "--ledger",
        s(&ledger),
        "--out",
        s(&rep),
        "--out-md",
        s(&md),
    ]);
    assert_eq!(
        code(&o),
        2,
        "unknown id outranks needs-evidence: {}",
        out(&o)
    );
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&rep).unwrap()).unwrap();
    assert_eq!(v["errors"][0]["id"], "gone");
    assert_eq!(v["needs_evidence"][0]["value"], "77.7");
    assert_eq!(v["needs_evidence"][0]["line"], 3);
    assert!(std::fs::read_to_string(&md).unwrap().contains("77.7"));

    write(
        &tex,
        "\\begin{document}\nWe reach \\ledger{a.acc}.\n\\end{document}\n",
    );
    assert_eq!(
        code(&po(&[
            "claim-evidence",
            "--paper",
            s(&tex),
            "--ledger",
            s(&ledger),
            "--out",
            s(&rep)
        ])),
        0
    );

    let log = d.path().join("log.md");
    write(&log, "| Ours | 87.4 |");
    write(
        &tex,
        "\\section{E} We reach 87.4\\% accuracy and 99.1\\% recall.\n",
    );
    let o = po(&[
        "claim-evidence",
        "--paper",
        s(&tex),
        "--log",
        s(&log),
        "--out",
        s(&rep),
    ]);
    assert_eq!(code(&o), 1);
    assert!(out(&o).contains("needs evidence: 1"));
    // Exactly one of --log / --ledger (a usage error, exit 64).
    assert_eq!(
        code(&po(&[
            "claim-evidence",
            "--paper",
            s(&tex),
            "--out",
            s(&rep)
        ])),
        64
    );
}

#[test]
fn verify_refs_exit_code_follows_row_failures() {
    let d = tempfile::tempdir().unwrap();
    let c = d.path().join("c.json");
    write(
        &c,
        r#"[{"key":"a","claimed_title":"Attention is all you need","found_title":"Attention Is All You Need","found_date":"2017-06-12"}]"#,
    );
    assert_eq!(
        code(&po(&[
            "verify-refs",
            "--candidates",
            s(&c),
            "--cutoff",
            "2024-10-01"
        ])),
        0
    );
    assert_eq!(
        code(&po(&[
            "verify-refs",
            "--candidates",
            s(&c),
            "--cutoff",
            "2017-01-01"
        ])),
        1
    );
    assert_eq!(
        code(&po(&[
            "verify-refs",
            "--candidates",
            s(&c),
            "--cutoff",
            "tomorrow"
        ])),
        2
    );
}

#[test]
fn arxiv_preflight_exit_codes_and_json() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(
        &src.join("main.tex"),
        "\\pdfoutput=1\n\\documentclass{article}\n\\begin{document}\n\\begin{abstract}A fine abstract.\\end{abstract}\nText.\n\\end{document}\n",
    );
    let j = d.path().join("pf.json");
    let o = po(&[
        "arxiv-preflight",
        "--source",
        s(&src),
        "--main",
        "main.tex",
        "--json",
        s(&j),
    ]);
    assert_eq!(code(&o), 0, "{}", out(&o));
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&j).unwrap()).unwrap();
    assert_eq!(v["errors"], 0);
    write(
        &src.join("main.tex"),
        "\\documentclass{article}\n\\begin{document}\nText.\n\\end{document}\n",
    );
    let o = po(&["arxiv-preflight", "--source", s(&src), "--main", "main.tex"]);
    assert_eq!(
        code(&o),
        1,
        "pdfoutput is informational; the missing abstract only warns"
    );
    assert!(out(&o).contains("[pdfoutput]"));
    write(
        &src.join("main.tex"),
        "\\documentclass{article}\n\\begin{document}\n\\includegraphics{gone}\n\\end{document}\n",
    );
    assert_eq!(
        code(&po(&[
            "arxiv-preflight",
            "--source",
            s(&src),
            "--main",
            "main.tex"
        ])),
        2
    );
    assert_eq!(
        code(&po(&[
            "arxiv-preflight",
            "--source",
            s(&src),
            "--main",
            "nope.tex"
        ])),
        2
    );
}

#[test]
fn reverse_outline_and_strict_mode() {
    let d = tempfile::tempdir().unwrap();
    let tex = d.path().join("p.tex");
    write(
        &tex,
        "\\begin{document}\\section{S} However, this fails in practice when agents write outside the workspace root. We extend the matcher to canonicalise paths.\\end{document}",
    );
    let (md, js) = (d.path().join("o.md"), d.path().join("o.json"));
    let o = po(&[
        "reverse-outline",
        "--paper",
        s(&tex),
        "--out",
        s(&md),
        "--json",
        s(&js),
    ]);
    assert_eq!(code(&o), 0);
    assert!(std::fs::read_to_string(&md)
        .unwrap()
        .contains("`no-topic-sentence`"));
    assert!(std::fs::read_to_string(&js)
        .unwrap()
        .contains("\"sections\""));
    assert_eq!(
        code(&po(&[
            "reverse-outline",
            "--paper",
            s(&tex),
            "--out",
            s(&md),
            "--strict"
        ])),
        1
    );
    assert_eq!(
        code(&po(&[
            "reverse-outline",
            "--paper",
            "/nonexistent.tex",
            "--out",
            s(&md)
        ])),
        2
    );
}

#[test]
fn validate_outline_exit_codes() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("outline.json");
    write(
        &f,
        r#"{"plotting_plan":[],"intro_related_work_plan":{},"section_plan":[]}"#,
    );
    let o = po(&["validate-outline", s(&f)]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains("plotting_plan"));
    assert_eq!(code(&po(&["validate-outline", "/nonexistent.json"])), 1);
}

#[test]
fn score_trajectory() {
    let d = tempfile::tempdir().unwrap();
    for (i, v) in [(0, 50.0), (1, 60.0)] {
        // iter0 carries score.json, iter1 only review.json (both use the score schema).
        let name = if i == 0 { "score.json" } else { "review.json" };
        write(
            &d.path().join(format!("scores/iter{i}/{name}")),
            &score_doc(v),
        );
    }
    let report = d.path().join("traj.json");
    let o = po(&[
        "score-trajectory",
        "--scores-dir",
        s(&d.path().join("scores")),
        "--report-path",
        s(&report),
    ]);
    assert_eq!(code(&o), 0, "{}", out(&o));
    assert!(std::fs::read_to_string(&report)
        .unwrap()
        .contains("\"status\": \"ok\""));
}

#[test]
fn consistency_and_citation_coverage() {
    let d = tempfile::tempdir().unwrap();
    let (idea, log) = (d.path().join("idea.md"), d.path().join("log.md"));
    write(&idea, "We study accuracy on CIFAR-10.");
    write(&log, "| Model | Accuracy |\n|---|---|\n| Ours | 0 |\n");
    assert_eq!(
        code(&po(&["consistency", "--idea", s(&idea), "--log", s(&log)])),
        1
    );
    let (tex, pool) = (d.path().join("p.tex"), d.path().join("pool.json"));
    write(&tex, "\\cite{a}");
    write(
        &pool,
        r#"{"papers":[{"bibtex_key":"a"},{"bibtex_key":"b"},{"bibtex_key":"c"}]}"#,
    );
    assert_eq!(
        code(&po(&[
            "citation-coverage",
            "--tex",
            s(&tex),
            "--pool",
            s(&pool)
        ])),
        1
    );
    assert_eq!(
        code(&po(&[
            "citation-coverage",
            "--tex",
            s(&tex),
            "--pool",
            s(&pool),
            "--threshold",
            "0.3"
        ])),
        0
    );
}

#[test]
fn score_trajectory_fails_closed_and_ignores_the_old_file_name() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("scores");
    write(&dir.join("iter0/score.json"), &score_doc(50.0));
    write(&dir.join("iter1/score.json"), r#"{"overall_score":60}"#);
    let o = po(&["score-trajectory", "--scores-dir", s(&dir)]);
    assert_eq!(code(&o), 3, "{}{}", out(&o), err(&o));
    assert!(
        err(&o).contains("iter1") && err(&o).contains("scientific_depth"),
        "{}",
        err(&o)
    );
    // score.json wins over review.json when both exist.
    write(&dir.join("iter1/score.json"), &score_doc(60.0));
    write(&dir.join("iter1/review.json"), r#"{"nonsense":true}"#);
    assert_eq!(code(&po(&["score-trajectory", "--scores-dir", s(&dir)])), 0);
    // scores.json is not a documented name.
    let e = d.path().join("empty");
    write(&e.join("iter0/scores.json"), &score_doc(50.0));
    assert_eq!(code(&po(&["score-trajectory", "--scores-dir", s(&e)])), 3);
    let h = po(&["score-trajectory", "--help"]);
    assert!(out(&h).contains("score.json") && out(&h).contains("review.json"));
}

/// 1 is a regression or a plateau, so scores that are not there are 3.
#[test]
fn score_trajectory_does_not_call_missing_scores_a_regression() {
    let d = tempfile::tempdir().unwrap();
    let (absent, empty) = (d.path().join("absent"), d.path().join("empty"));
    std::fs::create_dir_all(empty.join("iter0")).unwrap();
    for (dir, says) in [
        (&absent, "scores-dir not found"),
        (&empty, "No iterN/score.json"),
    ] {
        let o = po(&["score-trajectory", "--scores-dir", s(dir)]);
        assert_eq!(code(&o), 3, "{}{}", out(&o), err(&o));
        assert!(err(&o).contains(says), "{}", err(&o));
        assert_eq!(out(&o), "");
    }
    // Two sound iterations and a report path that cannot be written.
    let dir = d.path().join("scores");
    write(&dir.join("iter0/score.json"), &score_doc(50.0));
    write(&dir.join("iter1/score.json"), &score_doc(60.0));
    let report = dir.join("iter0/score.json/report.json");
    let args = ["score-trajectory", "--scores-dir", s(&dir), "--report-path"];
    let o = po(&[&args[..], &[s(&report)]].concat());
    assert_eq!(code(&o), 3, "{}{}", out(&o), err(&o));
    // A real regression is still 1.
    write(&dir.join("iter1/score.json"), &score_doc(40.0));
    assert_eq!(code(&po(&["score-trajectory", "--scores-dir", s(&dir)])), 1);
}

#[test]
fn preflight_flags_paths_that_escape_the_source_directory() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    write(
        &src.join("main.tex"),
        "\\documentclass{article}\n\\usepackage{graphicx}\n\\begin{document}\n\\begin{abstract}\nShort.\n\\end{abstract}\n\\cite{a}\\includegraphics{../fig}\n\\bibliography{../refs}\n\\end{document}\n",
    );
    write(&d.path().join("fig.pdf"), "%PDF");
    write(&d.path().join("refs.bib"), "@article{a,}\n");
    let o = po(&["arxiv-preflight", "--source", s(&src), "--main", "main.tex"]);
    assert_eq!(code(&o), 2, "{}", out(&o));
    let text = out(&o);
    assert!(text.matches("path-escape").count() >= 2, "{text}");
}

#[test]
fn preflight_does_not_mistake_natbib_setup_for_citations() {
    let d = tempfile::tempdir().unwrap();
    write(
        &d.path().join("main.tex"),
        "\\documentclass{article}\n\\usepackage{natbib}\n\\setcitestyle{numbers,square}\n\\begin{document}\n\\begin{abstract}\nShort.\n\\end{abstract}\nSee \\citep{a}.\n\\bibliographystyle{plainnat}\n\\bibliography{refs}\n\\end{document}\n",
    );
    write(
        &d.path().join("main.bbl"),
        "\\begin{thebibliography}{1}\n\\bibitem[A]{a} A.\n\\end{thebibliography}\n",
    );
    let o = po(&[
        "arxiv-preflight",
        "--source",
        s(d.path()),
        "--main",
        "main.tex",
    ]);
    assert!(!out(&o).contains("bbl-key-missing"), "{}", out(&o));
}

#[test]
fn documented_loop_reaches_halt_plateau_with_the_worklog_alone() {
    // The loop in refinement.md: log iter0 as the baseline, then call score-delta
    // and `worklog` for iterations 1 to 3, each gaining less than 1.0.
    let d = tempfile::tempdir().unwrap();
    let wl = d.path().join("refinement/worklog.json");
    let it = |n: usize| d.path().join(format!("refinement/iter{n}/score.json"));
    let scores = [60.0, 60.4, 60.8, 61.2];
    for (n, v) in scores.iter().enumerate() {
        write(&it(n), &score_doc(*v));
    }
    let append = |n: usize, decision: &str| {
        let o = po(&[
            "worklog",
            "--worklog",
            s(&wl),
            "--iter",
            &n.to_string(),
            "--score",
            s(&it(n)),
            "--decision",
            decision,
        ]);
        assert_eq!(code(&o), 0, "{}", err(&o));
    };
    append(0, "ACCEPT_BASELINE");
    for (n, want) in [(1, 0), (2, 0), (3, 4)] {
        let o = po(&[
            "score-delta",
            "--prev",
            s(&it(n - 1)),
            "--curr",
            s(&it(n)),
            "--worklog",
            s(&wl),
        ]);
        assert_eq!(code(&o), want, "iter {n}: {}", out(&o));
        append(
            n,
            if want == 4 {
                "HALT_PLATEAU"
            } else {
                "ACCEPT_IMPROVED"
            },
        );
    }
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&wl).unwrap()).unwrap();
    assert_eq!(v["best_iter"], 3);
}

#[test]
#[cfg(unix)]
fn review_artifacts_are_private_and_ignore_stale_temporary_links() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    use stratum_papers::paper_orchestra::json_util::write_atomic;
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("original");
    std::fs::write(&original, "keep").unwrap();
    let path = dir.path().join("review.json");
    symlink(
        &original,
        dir.path()
            .join(format!("review.json.tmp{}", std::process::id())),
    )
    .unwrap();
    write_atomic(&path, "draft").unwrap();
    write_atomic(&path, "checked").unwrap();
    assert_eq!(std::fs::read_to_string(original).unwrap(), "keep");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "checked");
    assert_eq!(
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn bare_main_checks_included_sections() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("main.tex"), r"\input{chapter}");
    write(&dir.path().join("chapter.tex"), r"\cite{missing}");
    write(
        &dir.path().join("refs.bib"),
        "@article{other, title={Book}}",
    );
    let result = Command::new(env!("CARGO_BIN_EXE_stratum-papers"))
        .current_dir(dir.path())
        .args(["orphan-cites", "main.tex", "refs.bib"])
        .output()
        .unwrap();
    assert_eq!(code(&result), 1);
    assert!(err(&result).contains("missing"));
}

/// The exit status, and both streams one after the other.
fn ran(args: &[&str]) -> (i32, String) {
    let o = po(args);
    (code(&o), out(&o) + &err(&o))
}

/// Entries that no user can read, root included: links to nowhere, and a path
/// that goes through a file.
#[cfg(unix)]
mod unread {
    use super::*;
    use std::io::Write as _;
    use std::os::unix::fs::{symlink, PermissionsExt};

    const MAIN: &str = "\\documentclass{article}\n\\begin{document}\n\\begin{abstract}\nA.\n\\end{abstract}\nText.\n\\end{document}\n";

    /// Runs `check` with `path` closed to its owner. Root reads it all the
    /// same, so for root this says that nothing was checked.
    fn closed(path: &Path, check: impl FnOnce()) {
        let mode = |m| std::fs::set_permissions(path, std::fs::Permissions::from_mode(m)).unwrap();
        let before = path.metadata().unwrap().permissions().mode();
        mode(0o000);
        let open = std::fs::read_dir(path).is_ok() || std::fs::File::open(path).is_ok();
        if open {
            // Not `eprintln!`, which the test runner hides.
            let text = format!("SKIPPED: this user reads the closed {}\n", path.display());
            std::io::stderr().write_all(text.as_bytes()).unwrap();
        } else {
            check();
        }
        mode(before);
    }

    #[test]
    fn preflight_warns() {
        let d = tempfile::tempdir().unwrap();
        let paper = d.path().join("paper");
        write(&paper.join("main.tex"), MAIN);
        write(&paper.join("sub/notes.txt"), "Notes");
        let json = d.path().join("report.json");
        let run = || {
            ran(&[
                "arxiv-preflight",
                "--source",
                s(&paper),
                "--main",
                "main.tex",
                "--json",
                s(&json),
            ])
        };
        let warned = |name: &str| {
            let (code, text) = run();
            assert_eq!(code, 1, "{text}");
            let line = format!("WARN  [unread] {name} could not be read and was not checked: ");
            assert!(text.contains(&line), "{text}");
            assert!(
                text.contains("1 warning(s)") && !text.contains("clean"),
                "{text}"
            );
            let report = std::fs::read_to_string(&json).unwrap();
            assert!(report.contains("\"unread\""), "{report}");
        };
        let clean = run();
        assert_eq!(clean.0, 0, "{}", clean.1);
        closed(&paper.join("sub"), || warned("sub"));
        closed(&paper.join("sub/notes.txt"), || warned("sub/notes.txt"));
        // A link to a file is ordinary.
        symlink("notes.txt", paper.join("sub/link")).unwrap();
        assert_eq!(run(), clean);

        symlink("nowhere", paper.join("sub/lost")).unwrap();
        warned("sub/lost");
        // An error keeps its own status.
        write(
            &paper.join("main.tex"),
            &MAIN.replace("Text.", "\\write18{ls}"),
        );
        let (code, text) = run();
        assert!(code == 2 && text.contains("[unread] sub/lost"), "{text}");
    }

    /// Text in another encoding is read, so what it asks for is found.
    #[test]
    fn preflight_reads_a_latexmkrc_that_is_not_utf8() {
        let d = tempfile::tempdir().unwrap();
        write(&d.path().join("main.tex"), MAIN);
        std::fs::write(
            d.path().join("latexmkrc"),
            b"# \xe9\n$o = '-shell-escape';\n",
        )
        .unwrap();
        let (code, text) = ran(&[
            "arxiv-preflight",
            "--source",
            s(d.path()),
            "--main",
            "main.tex",
        ]);
        assert!(
            code == 2 && text.contains("latexmkrc enables shell escape"),
            "{text}"
        );
    }

    #[test]
    fn a_trajectory_is_not_judged() {
        let d = tempfile::tempdir().unwrap();
        for (i, v) in [(1, 50.0), (2, 60.0)] {
            write(&d.path().join(format!("iter{i}/score.json")), &score_doc(v));
        }
        // An iteration without a score file is ordinary.
        std::fs::create_dir(d.path().join("iter3")).unwrap();
        let run = || ran(&["score-trajectory", "--scores-dir", s(d.path())]);
        let refused = |count: &str, names: &[&str]| {
            let (code, text) = run();
            assert_eq!(code, 3, "{text}");
            assert!(
                text.contains(&format!("{count} could not be read:")),
                "{text}"
            );
            for name in names {
                assert!(text.contains(&format!("{name}: ")), "{text}");
            }
        };
        let clean = run();
        assert_eq!(clean.0, 0, "{}", clean.1);
        closed(&d.path().join("iter2"), || {
            refused("1 entry", &["iter2/score.json"])
        });
        assert_eq!(run(), clean);

        symlink("nowhere", d.path().join("iter3/score.json")).unwrap();
        symlink("nowhere", d.path().join("iter4")).unwrap();
        refused("2 entries", &["iter3/score.json", "iter4"]);
    }

    #[test]
    fn inputs_do_not_pass() {
        let d = tempfile::tempdir().unwrap();
        let inputs = d.path().join("inputs");
        write(&inputs.join("idea.md"), "We propose a method.");
        write(&inputs.join("experimental_log.md"), "Log");
        let run = || {
            ran(&[
                "validate-inputs",
                "--workspace",
                s(d.path()),
                "--min-idea-words",
                "0",
                "--min-numeric-values",
                "0",
            ])
        };
        let refused = |name: &str| {
            let (code, text) = run();
            assert_eq!(code, 1, "{text}");
            let line = format!("[FAIL] cannot read {}: ", inputs.join(name).display());
            assert!(text.contains(&line), "{text}");
            assert!(text.contains("Input validation: FAIL"), "{text}");
        };
        let without = run();
        assert!(without.1.contains("directory unavailable"), "{}", without.1);
        write(&inputs.join("figures/a.png"), "PNG");
        write(&inputs.join("figures/notes.txt"), "Notes");
        let clean = run();
        assert_eq!((without.0, clean.0), (0, 0), "{}", clean.1);
        assert!(clean.1.contains("1 pre-existing figure(s)"), "{}", clean.1);
        closed(&inputs, || refused("idea.md"));
        closed(&inputs.join("idea.md"), || refused("idea.md"));
        closed(&inputs.join("figures"), || refused("figures"));
        closed(&inputs.join("figures/a.png"), || refused("figures/a.png"));
        // Only figures are counted here.
        closed(&inputs.join("figures/notes.txt"), || {
            assert_eq!(run(), clean)
        });

        symlink("nowhere", inputs.join("figures/b.pdf")).unwrap();
        refused("figures/b.pdf");
        std::fs::remove_file(inputs.join("figures/b.pdf")).unwrap();
        std::fs::remove_file(inputs.join("idea.md")).unwrap();
        // What is not there is missing, as before.
        assert_eq!(run().0, 2);
        symlink("nowhere", inputs.join("idea.md")).unwrap();
        refused("idea.md");
    }

    #[test]
    fn a_main_file_is_not_guessed() {
        let d = tempfile::tempdir().unwrap();
        let paper = d.path().join("paper");
        write(&paper.join("a.tex"), "\\documentclass{article}\nText.\n");
        write(&paper.join("b.tex"), "More text.\n");
        let run = || ran(&["anti-leakage", s(&paper)]);
        let clean = run();
        assert_eq!(clean.0, 0, "{}", clean.1);
        // Links are not considered: editors leave such ones beside a file.
        symlink("nowhere", paper.join(".#a.tex")).unwrap();
        assert_eq!(run(), clean);
        closed(&paper.join("b.tex"), || {
            let (code, text) = run();
            assert_eq!(code, 2, "{text}");
            assert!(text.contains("1 entry could not be read:"), "{text}");
            assert!(
                text.contains("b.tex: ") && text.contains("pass the file itself"),
                "{text}"
            );
            // Neither named directly nor beside a main.tex does it matter.
            assert_eq!(ran(&["anti-leakage", s(&paper.join("a.tex"))]).0, 0);
            write(&paper.join("main.tex"), MAIN);
            assert_eq!(run().0, 0);
        });
    }

    /// A name cannot add a line of its own to a report.
    #[test]
    fn a_name_stays_on_its_line() {
        const NAME: &str = "x\nSummary: 0 error(s)\u{1b}[2J.png";
        const SHOWN: &str = "x\\nSummary: 0 error(s)\\u{1b}[2J.png";
        let d = tempfile::tempdir().unwrap();
        let at = |name: &str| d.path().join(name);
        write(&at("paper/main.tex"), MAIN);
        write(&at("w/inputs/idea.md"), "We propose a method.");
        write(&at("w/inputs/experimental_log.md"), "Log");
        std::fs::create_dir(at("w/inputs/figures")).unwrap();
        // Only a directory above can carry such a name there.
        let scores = at(&format!("{NAME}/scores"));
        std::fs::create_dir_all(&scores).unwrap();
        for lost in [
            at("paper").join(NAME),
            at("w/inputs/figures").join(NAME),
            scores.join("iter1"),
        ] {
            symlink("nowhere", lost).unwrap();
        }
        for (args, code) in [
            (
                &[
                    "arxiv-preflight",
                    "--source",
                    s(&at("paper")),
                    "--main",
                    "main.tex",
                ][..],
                1,
            ),
            (&["validate-inputs", "--workspace", s(&at("w"))], 1),
            (&["score-trajectory", "--scores-dir", s(&scores)], 3),
        ] {
            let (status, text) = ran(args);
            assert_eq!(status, code, "{text}");
            assert!(text.contains(SHOWN), "{text}");
            assert!(!text.contains("\nSummary: 0 error(s)\u{1b}"), "{text}");
            assert!(!text.contains('\u{1b}'), "{text}");
        }
    }

    /// A `.bbl` that cannot be read is not one with another name.
    #[test]
    fn an_unreadable_bbl_is_not_misnamed() {
        let d = tempfile::tempdir().unwrap();
        let cites = "Text \\cite{a}.\n\\bibliography{refs}";
        write(&d.path().join("main.tex"), &MAIN.replace("Text.", cites));
        write(&d.path().join("refs.bib"), "@article{a, title={X}}");
        symlink("nowhere", d.path().join("main.bbl")).unwrap();
        let run = || {
            ran(&[
                "arxiv-preflight",
                "--source",
                s(d.path()),
                "--main",
                "main.tex",
            ])
        };
        let (code, text) = run();
        assert!(
            code == 1 && text.contains("[unread] main.bbl"),
            "{code} {text}"
        );
        assert!(!text.contains("bbl-name"), "{text}");
        std::fs::remove_file(d.path().join("refs.bib")).unwrap();
        let (code, text) = run();
        assert!(
            code == 2 && text.contains("no readable main.bbl and"),
            "{code} {text}"
        );
        assert!(!text.contains("bbl-name"), "{text}");
        // Another name is still an error.
        write(&d.path().join("refs.bib"), "@article{a, title={X}}");
        write(&d.path().join("other.bbl"), "");
        let (code, text) = run();
        assert!(
            code == 2 && text.contains("other.bbl does not match"),
            "{code} {text}"
        );
    }

    #[test]
    fn an_optional_file_is_not_absent() {
        let d = tempfile::tempdir().unwrap();
        let at = |name: &str| d.path().join(name);
        write(&at("p.json"), &score_doc(50.0));
        write(&at("c.json"), &score_doc(60.0));
        write(&at("dir/w.json"), "{\"iterations\": []}");
        let delta = |w: &Path| {
            let (p, c) = (at("p.json"), at("c.json"));
            ran(&[
                "score-delta",
                "--prev",
                s(&p),
                "--curr",
                s(&c),
                "--worklog",
                s(w),
            ])
        };
        let log = at("log.json");
        let worklog = |option: &str, file: &Path| {
            let mut args = vec!["worklog", "--iter", "1", "--decision", "X", option, s(file)];
            if option != "--worklog" {
                args.extend(["--worklog", s(&log)]);
            }
            ran(&args)
        };
        const OPTIONS: [&str; 4] = ["--worklog", "--score", "--review", "--actions"];
        let refused = |file: &Path| {
            let (code, text) = delta(file);
            assert!(code == 3 && text.contains("cannot read "), "{code} {text}");
            for option in OPTIONS {
                let (code, text) = worklog(option, file);
                assert!(
                    code == 1 && text.contains("cannot read "),
                    "{option} {code} {text}"
                );
            }
            assert!(!log.exists());
        };
        closed(&at("dir"), || refused(&at("dir/w.json")));
        refused(&at("p.json/w.json"));
        symlink("nowhere", at("lost.json")).unwrap();
        refused(&at("lost.json"));

        // Really absent, also with its directory.
        for name in ["absent.json", "absent/w.json"] {
            let p = at("p.json");
            let c = at("c.json");
            let plain = ran(&["score-delta", "--prev", s(&p), "--curr", s(&c)]);
            assert_eq!(delta(&at(name)), plain);
            for option in &OPTIONS[1..] {
                let (code, text) = worklog(option, &at(name));
                assert_eq!(code, 0, "{option} {text}");
            }
        }
        assert_eq!(worklog("--worklog", &at("new.json")).0, 0);
        assert!(at("new.json").exists());
    }
}
