//! Drive `stratum-uiux tokens` as a program: files the format allows, files
//! it forbids, the pairs it hands to `contrast`, and the bounds.
use serde_json::{json, Value};
use std::{
    fmt::Write as _,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

const BIN: &str = env!("CARGO_BIN_EXE_stratum-uiux");

/// Run with an empty environment in `dir`.
fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .env_clear()
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run stratum-uiux")
}

/// Run `tokens` on a file of the given text; the status and both outputs.
fn tokens(text: &str, args: &[&str]) -> (i32, String, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("t.json"), text).expect("write the file");
    let out = run(dir.path(), &[&["tokens", "t.json"], args].concat());
    parts(&out)
}

fn parts(out: &Output) -> (i32, String, String) {
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).expect("UTF-8");
    (
        out.status.code().expect("exit status"),
        text(&out.stdout),
        text(&out.stderr),
    )
}

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/design/design-specification/examples")
}

/// A token of a type and a value, alone in its file.
fn one(kind: &str, value: &str) -> String {
    format!(r#"{{"t":{{"$type":"{kind}","$value":{value}}}}}"#)
}

const RED: &str = r#"{"colorSpace":"srgb","components":[1,0,0]}"#;

/// The file is sound: no error, no note.
fn clean(text: &str) {
    let (code, _, err) = tokens(text, &[]);
    assert_eq!(code, 0, "{text}\n{err}");
    assert!(err.contains(" 0 errors, 0 notes"), "{text}\n{err}");
}

/// Exactly one error, in this section, with these words.
fn wrong(text: &str, section: &str, says: &str) {
    let (code, _, err) = tokens(text, &[]);
    assert_eq!(code, 1, "{text}\n{err}");
    let errors: Vec<&str> = err.lines().filter(|l| l.starts_with("error: ")).collect();
    assert_eq!(errors.len(), 1, "{text}\n{err}");
    assert!(errors[0].ends_with(&format!("[{section}]")), "{err}");
    assert!(errors[0].contains(says), "{says:?} in {err}");
}

/// Refused whole: nothing on standard output.
fn refused(text: &str, says: &str) {
    let (code, out, err) = tokens(text, &[]);
    assert_eq!((code, out.as_str()), (2, ""), "{err}");
    assert!(err.contains(says), "{says:?} in {err}");
}

#[test]
fn the_skills_example_gives_the_pairs_printed_in_its_gate() {
    let file = example().join("brand.tokens.json");
    let list = example().join("brand.pairs.txt");
    let dir = tempfile::tempdir().expect("tempdir");
    let (file, list) = (file.to_str().expect("path"), list.to_str().expect("path"));
    let (code, out, err) = parts(&run(dir.path(), &["tokens", file]));
    assert_eq!((code, err.as_str()), (0, "30 tokens, 0 errors, 0 notes\n"));
    assert_eq!(out.lines().count(), 31);
    assert!(out.contains("role.focus.gap\tcolor\t#ffffff\trole.surface.page\n"));
    assert!(out.contains("role.control.min-size\tdimension\t2.75rem\t-\n"));

    let (code, pairs, err) = parts(&run(dir.path(), &["tokens", file, "--pairs", list]));
    assert_eq!(code, 0, "{err}");
    let mut child = Command::new(BIN)
        .arg("contrast")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("run contrast");
    child
        .stdin
        .take()
        .expect("standard input")
        .write_all(pairs.as_bytes())
        .expect("send the pairs");
    let (code, table, _) = parts(&child.wait_with_output().expect("contrast"));
    assert_eq!(code, 0);
    // The figures that references/gate.md prints for the same roles.
    let ratios: Vec<&str> = table
        .lines()
        .skip(1)
        .filter_map(|line| line.split('\t').next())
        .collect();
    assert_eq!(
        ratios,
        [
            "16.51", "15.37", "7.40", "6.89", "6.53", "6.08", "7.43", "3.67", "3.41", "16.51",
            "7.43", "15.37"
        ]
    );
    assert!(table.contains("\trole.text.default on role.surface.page\n"));
}

#[test]
fn every_type_of_the_format_is_accepted() {
    for (kind, value) in [
        ("color", RED),
        (
            "color",
            r##"{"colorSpace":"hsl","components":["none",0,100],"alpha":0.5,"hex":"#ffffff"}"##,
        ),
        ("color", r#"{"colorSpace":"lab","components":[50,-120,99]}"#),
        (
            "color",
            r#"{"colorSpace":"oklch","components":[0.5,0.7,359.9]}"#,
        ),
        ("dimension", r#"{"value":-1.5,"unit":"px"}"#),
        ("fontFamily", r#""Comic Sans MS""#),
        ("fontFamily", r#"["Helvetica","sans-serif"]"#),
        ("fontWeight", "1"),
        ("fontWeight", r#""ultra-black""#),
        ("duration", r#"{"value":1.5,"unit":"s"}"#),
        ("cubicBezier", "[0,-9,1,9]"),
        ("number", "-2.5"),
        ("strokeStyle", r#""dashed""#),
        (
            "strokeStyle",
            r#"{"dashArray":[{"value":1,"unit":"px"}],"lineCap":"butt"}"#,
        ),
        (
            "transition",
            r#"{"duration":{"value":2,"unit":"ms"},"delay":{"value":0,"unit":"ms"},"timingFunction":[0,0,1,1]}"#,
        ),
        (
            "typography",
            r#"{"fontFamily":"A","fontSize":{"value":1,"unit":"rem"},"fontWeight":700,"letterSpacing":{"value":0,"unit":"px"},"lineHeight":1.2}"#,
        ),
    ] {
        clean(&one(kind, value));
    }
    // Parts of a composite value may be references, one layer of a shadow
    // or one stop of a gradient too.
    clean(&format!(
        r#"{{
          "red":{{"$type":"color","$value":{RED}}},
          "thin":{{"$type":"dimension","$value":{{"value":1,"unit":"px"}}}},
          "dash":{{"$type":"strokeStyle","$value":{{"dashArray":["{{thin}}"],"lineCap":"round"}}}},
          "edge":{{"$type":"border","$value":{{"color":"{{red}}","width":"{{thin}}","style":"{{dash}}"}}}},
          "low":{{"$type":"shadow","$value":{{"color":"{{red}}","offsetX":"{{thin}}","offsetY":"{{thin}}","blur":"{{thin}}","spread":"{{thin}}","inset":true}}}},
          "both":{{"$type":"shadow","$value":["{{low}}","{{low}}"]}},
          "end":{{"$type":"number","$value":1}},
          "stops":{{"$type":"gradient","$value":[{{"color":"{{red}}","position":0}},{{"color":"{{red}}","position":"{{end}}"}}]}},
          "more":{{"$type":"gradient","$value":["{{stops}}"]}},
          "alias":{{"$value":"{{both}}"}}
        }}"#
    ));
}

#[test]
fn a_value_that_breaks_its_type_is_an_error() {
    for (kind, value, section, says) in [
        ("color", r##""#ff0000""##, "Color 4.1", "not an object"),
        (
            "color",
            r#"{"colorSpace":"cmyk","components":[0,0,0]}"#,
            "Color 4.2",
            "not a colour space",
        ),
        (
            "color",
            r#"{"colorSpace":"srgb","components":[0,0]}"#,
            "Color 4.1",
            "not a list of three",
        ),
        (
            "color",
            r#"{"colorSpace":"srgb","components":[0,255,0]}"#,
            "Color 4.2",
            "components[1]: 255 is out of range",
        ),
        (
            "color",
            r#"{"colorSpace":"hsl","components":[360,0,0]}"#,
            "Color 4.2",
            "360 is out of range",
        ),
        (
            "color",
            r#"{"colorSpace":"srgb","components":[0,"0",0]}"#,
            "Color 4.1",
            "not a number or",
        ),
        (
            "color",
            r#"{"colorSpace":"srgb","components":[0,0,0],"alpha":2}"#,
            "Color 4.1",
            "alpha",
        ),
        (
            "color",
            r##"{"colorSpace":"srgb","components":[0,0,0],"hex":"#000"}"##,
            "Color 4.1",
            "six digits",
        ),
        (
            "color",
            r##"{"colorSpace":"srgb","components":[0,0,0],"hex":"#00000g"}"##,
            "Color 4.1",
            "six digits",
        ),
        // One of the three files that Terrazzo 2.11.0 passed.
        (
            "dimension",
            r#"{"value":1,"unit":"em"}"#,
            "Format 8.2",
            "not px or rem",
        ),
        ("dimension", r#""1px""#, "Format 8.2", "not an object"),
        (
            "dimension",
            r#"{"value":"1","unit":"px"}"#,
            "Format 8.2",
            "not a number",
        ),
        ("dimension", r#"{"value":0}"#, "Format 8.2", "unit"),
        (
            "duration",
            r#"{"value":1,"unit":"min"}"#,
            "Format 8.5",
            "not ms or s",
        ),
        ("fontFamily", "[]", "Format 8.3", "font name"),
        ("fontFamily", "[1]", "Format 8.3", "font name"),
        ("fontWeight", "0", "Format 8.4", "1 to 1000"),
        ("fontWeight", r#""Bold""#, "Format 8.4", "1 to 1000"),
        ("cubicBezier", "[0,0,1]", "Format 8.6", "four numbers"),
        ("cubicBezier", "[0,0,1.1,0]", "Format 8.6", "four numbers"),
        ("number", r#""1""#, "Format 8.7", "not a number"),
        ("strokeStyle", r#""wavy""#, "Format 9.3", "line style"),
        (
            "strokeStyle",
            r#"{"dashArray":[],"lineCap":"flat"}"#,
            "Format 9.3",
            "lineCap",
        ),
        (
            "gradient",
            r#"{"color":1}"#,
            "Format 9.7",
            "not a list of stops",
        ),
        (
            "gradient",
            r#"[{"position":1}]"#,
            "Format 9.7",
            "[0]: has no color",
        ),
        ("number", r#""{a""#, "Format 7.4.5", "well-formed"),
        ("number", r#""{}""#, "Format 7.4.5", "well-formed"),
        ("fontFamily", r#""{a}{b}""#, "Format 7.4.5", "well-formed"),
        ("colour", "1", "Format 5.2.2", "not a type"),
    ] {
        wrong(&one(kind, value), section, says);
    }
    let border = |more: &str| {
        one(
            "border",
            &format!(r#"{{"color":{RED},"width":{{"value":1,"unit":"px"}}{more}}}"#),
        )
    };
    clean(&border(r#","style":"solid""#));
    wrong(&border(""), "Format 9.4", "has no style");
    wrong(
        &border(r#","style":"solid","radius":1"#),
        "Format 9.2",
        "\"radius\" is not a part",
    );
}

#[test]
fn a_file_that_breaks_the_structure_is_an_error() {
    // A value with no name is no token either, so nothing was checked.
    let (code, _, err) = tokens(r#"{"$value":1,"$type":"number"}"#, &[]);
    assert_eq!(code, 2);
    assert!(err.contains("a token needs a name [Format 5.1]"), "{err}");
    // The other two files that Terrazzo 2.11.0 passed: a token with no
    // type, and a name with a full stop in it.
    wrong(r#"{"t":{"$value":1}}"#, "Format 5.2.2", "has no type");
    wrong(
        r#"{"a.b":{"$type":"number","$value":1}}"#,
        "Format 5.1.1",
        "full stop",
    );
    for (text, section, says) in [
        (
            r#"{"$t":{"$type":"number","$value":1}}"#,
            "Format 5.1.1",
            "begins with $",
        ),
        (
            r#"{"n":{"$type":"number","$value":1},"g":{"t":3}}"#,
            "Format 6.1",
            "neither a token nor a group",
        ),
        (
            r#"{"g":{"$type":"number","$value":1,"t":{"$value":2}}}"#,
            "Format 6.1",
            "also holds \"t\"",
        ),
        (
            r#"{"g":{"$root":{"x":{"$type":"number","$value":1}}}}"#,
            "Format 6.2",
            "$root is not a token",
        ),
        (
            r#"{"t":{"$type":7,"$value":1}}"#,
            "Format 5.2.2",
            "not a string",
        ),
        (
            r#"{"t":{"$type":"number","$value":1,"$description":7}}"#,
            "Format 5.2.1",
            "$description",
        ),
        (
            r#"{"t":{"$type":"number","$value":1,"$deprecated":7}}"#,
            "Format 5.2.4",
            "$deprecated",
        ),
        (
            r#"{"t":{"$type":"number","$value":1,"$extensions":7}}"#,
            "Format 5.2.3",
            "$extensions",
        ),
    ] {
        wrong(text, section, says);
    }
}

#[test]
fn a_type_comes_from_the_token_then_its_target_then_its_group() {
    clean(
        r#"{"g":{"$type":"dimension","n":{"$type":"number","$value":1},"in":{"d":{"$value":{"value":1,"unit":"px"}}}}}"#,
    );
    // The target's type wins over the group's: section 5.2.2.
    let text =
        r#"{"n":{"$type":"number","$value":1},"g":{"$type":"dimension","a":{"$value":"{n}"}}}"#;
    clean(text);
    let (_, out, _) = tokens(text, &[]);
    assert!(out.contains("g.a\tnumber\t1\tn\n"), "{out}");
    wrong(
        r#"{"n":{"$type":"number","$value":1},"a":{"$type":"dimension","$value":"{n}"}}"#,
        "Format 7.4.5",
        "its $type is dimension and it refers to a number",
    );
    wrong(
        r#"{"n":{"$type":"number","$value":1},"f":{"$type":"gradient","$value":[{"color":"{n}","position":0}]}}"#,
        "Format 7.4.5",
        "$value[0].color: needs a color and refers to a number",
    );
}

#[test]
fn a_reference_that_leads_nowhere_is_an_error_once() {
    let text =
        r#"{"g":{"t":{"$type":"number","$value":1}},"a":{"$value":"{b}"},"b":{"$value":"{gone}"}}"#;
    wrong(text, "Format 7.4.5", "\"gone\", which is not in the file");
    let (_, out, _) = tokens(text, &[]);
    assert!(out.contains("a\t-\t-\tb\n"), "{out}");
    wrong(
        r#"{"g":{"t":{"$type":"number","$value":1}},"a":{"$value":"{g}"}}"#,
        "Format 7.4.5",
        "\"g\", which is a group",
    );
    // Names are case-sensitive.
    wrong(
        r#"{"t":{"$type":"number","$value":1},"a":{"$value":"{T}"}}"#,
        "Format 7.4.5",
        "\"T\"",
    );
    clean(r#"{"g":{"$root":{"$type":"number","$value":1}},"a":{"$value":"{g.$root}"}}"#);
}

#[test]
fn a_circle_is_found_and_what_leads_into_it_has_no_value() {
    let circle = |text: &str, of: usize| {
        let (code, _, err) = tokens(text, &[]);
        assert_eq!(code, 1, "{err}");
        assert_eq!(err.matches("into a circle").count(), of, "{err}");
    };
    circle(r#"{"a":{"$value":"{a}"}}"#, 1);
    circle(
        r#"{"a":{"$value":"{b}"},"b":{"$value":"{c}"},"c":{"$value":"{a}"},"d":{"$value":"{a}"},"n":{"$type":"number","$value":1}}"#,
        4,
    );
    // Through a part of a composite value, which has a type of its own.
    circle(r#"{"s":{"$type":"shadow","$value":["{s}"]}}"#, 1);
}

#[test]
fn a_long_chain_is_followed_without_recursion() {
    // As many as a file may hold, on a stack too small for a call for each.
    let links = 20_000;
    let mut text = String::from(r#"{"t0":{"$type":"number","$value":7}"#);
    for link in 1..links {
        let _ = write!(text, r#","t{link}":{{"$value":"{{t{}}}"}}"#, link - 1);
    }
    text.push('}');
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("t.json"), text).expect("write the file");
    let out = Command::new("/bin/sh")
        .args(["-c", "ulimit -s 256 && exec \"$0\" tokens t.json", BIN])
        .current_dir(dir.path())
        .output()
        .expect("run stratum-uiux with a small stack");
    let (code, out, err) = parts(&out);
    assert_eq!(code, 0, "{err}");
    assert!(out.ends_with("t19999\tnumber\t7\tt19998\n"));
}

#[test]
fn tokens_and_groups_are_limited_together() {
    // A group, the tokens in it, and as many groups with nothing in them.
    let file = |tokens: usize| {
        let mut text = String::from(r#"{"g":{"$description":"d""#);
        for n in 0..tokens {
            let _ = write!(text, r#","t{n}":{{"$type":"number","$value":1}}"#);
        }
        text.push('}');
        for n in 0..9_999 {
            let _ = write!(text, r#","e{n}":{{}}"#);
        }
        text.push('}');
        text
    };
    let (code, _, err) = tokens(&file(10_000), &[]);
    assert_eq!(
        (code, err.as_str()),
        (0, "10000 tokens, 0 errors, 0 notes\n")
    );
    let over = file(10_001);
    refused(&over, "the file holds more than 20000 tokens and groups");
    let (code, out, _) = tokens(&over, &["--json"]);
    assert_eq!((code, out.as_str()), (2, ""));
}

#[test]
fn one_long_value_is_not_repeated_for_each_reference() {
    let long = "x".repeat(200_000);
    let mut text = format!(r#"{{"v":{{"$type":"fontFamily","$value":"{long}"}}"#);
    for user in 0..5_000 {
        let _ = write!(text, r#","u{user}":{{"$value":"{{v}}"}}"#);
    }
    text.push('}');
    let (code, out, _) = tokens(&text, &[]);
    assert_eq!(code, 0);
    assert!(out.len() < 1_000_000, "{}", out.len());
    let (code, out, _) = tokens(&text, &["--json"]);
    assert_eq!(code, 0);
    assert!(out.len() < 2_000_000, "{}", out.len());
    assert_eq!(out.matches(long.as_str()).count(), 1);
}

#[test]
fn what_is_not_read_is_refused_and_never_passed() {
    let base = r#""b":{"t":{"$type":"number","$value":1}}"#;
    for use_ in [
        r##""x":{"$extends":"{b}"}"##,
        r##""x":{"$ref":"#/b"}"##,
        r##""x":{"t":{"$type":"number","$value":1,"$ref":"#/b/t"}}"##,
        r##""x":{"$type":"color","$value":{"colorSpace":"srgb","components":[{"$ref":"#/b/t/$value"},0,0]}}"##,
        r##""x":{"$root":{"$ref":"#/b/t"}}"##,
    ] {
        refused(
            &format!("{{{base},{use_}}}"),
            "which this command does not read; nothing was checked",
        );
    }
    // Another tool's data may hold the word.
    clean(&format!(
        r##"{{{base},"$extensions":{{"org.example":{{"$ref":"#/b"}}}}}}"##
    ));
}

#[test]
fn a_file_that_cannot_be_read_strictly_is_refused() {
    refused("", "not a JSON file");
    refused("[]", "not a JSON object");
    refused("{\"a\":1,}", "not a JSON file");
    refused("\u{feff}{}", "not a JSON file");
    refused(
        r#"{"t":{"$type":"number","$value":1},"t":{"$type":"number","$value":2}}"#,
        "\"t\" is given twice",
    );
    refused(
        r#"{"t":{"$type":"number","$value":1,"\u0024value":2}}"#,
        "\"$value\" is given twice",
    );
    refused(&one("number", "1e999"), "not a JSON file");
    let deep = format!("{}{}", r#"{"g":"#.repeat(200), "1") + &"}".repeat(200);
    refused(&deep, "recursion limit");
    refused(
        &format!(r#"{{"{}":{{}}}}"#, "n".repeat(513)),
        "more than 512 bytes",
    );
}

#[test]
fn an_empty_file_is_not_a_clean_one() {
    let (code, _, err) = tokens("{}", &[]);
    assert_eq!(code, 2);
    assert_eq!(err, "nothing checked: the file holds no token\n");
}

#[test]
fn the_limits_hold_on_size_and_on_the_kind_of_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("big.json");
    let body = one("number", "1");
    let mut text = body.clone();
    text.push_str(&" ".repeat((4 << 20) - body.len()));
    fs::write(&path, &text).expect("write");
    assert_eq!(
        run(dir.path(), &["tokens", "big.json"]).status.code(),
        Some(0)
    );
    text.push(' ');
    fs::write(&path, &text).expect("write");
    let (code, out, err) = parts(&run(dir.path(), &["tokens", "big.json"]));
    assert_eq!((code, out.as_str()), (2, ""));
    assert!(err.contains("larger than 4194304 bytes"), "{err}");
    fs::write(&path, b"{\"\xff\":1}").expect("write");
    let (code, _, err) = parts(&run(dir.path(), &["tokens", "big.json"]));
    assert_eq!(code, 2);
    assert!(err.contains("not UTF-8"), "{err}");
}

#[test]
fn a_pipe_is_refused_and_not_waited_for() {
    use stratum_safe_io::probe;
    let fifo = probe::Fifo::new("t.json");
    probe::refuses(
        Command::new(BIN).arg("tokens").arg(fifo.path()),
        2,
        "not a regular file",
    );
    let good = example().join("brand.tokens.json");
    probe::refuses(
        Command::new(BIN)
            .arg("tokens")
            .arg(good)
            .arg("--pairs")
            .arg(fifo.path()),
        2,
        "not a regular file",
    );
}

#[test]
fn a_note_is_said_and_is_not_an_error() {
    for (text, says) in [
        (
            r#"{"$schema":"x","t":{"$type":"number","$value":1}}"#.to_owned(),
            "\"$schema\" is not a property of the format",
        ),
        (
            r#"{"t":{"$type":"number","$value":1},"T":{"$type":"number","$value":1}}"#.to_owned(),
            "differs only in case from \"t\"",
        ),
        (
            r#"{"t":{"$type":"number","$value":1},"u":{"$type":"number"}}"#.to_owned(),
            "lacks its $value",
        ),
        (
            one(
                "color",
                r##"{"colorSpace":"srgb","components":[1,0,0],"hex":"#fe0000"}"##,
            ),
            "is #fe0000 and the components are #ff0000",
        ),
        (
            one(
                "color",
                r#"{"colorSpace":"srgb","components":[1,"none",0]}"#,
            ),
            "$value.components[1]: \"none\" is read as 0 [Color 4.1.1]",
        ),
        (
            one("gradient", &format!(r#"[{{"color":{RED},"position":42}}]"#)),
            "read as the nearer end",
        ),
        (
            one("dimension", r#"{"value":1,"unit":"px","note":1}"#),
            "\"note\" is not defined",
        ),
    ] {
        let (code, _, err) = tokens(&text, &[]);
        assert_eq!(code, 0, "{err}");
        assert!(err.contains(says), "{says:?} in {err}");
        assert!(err.contains("0 errors, 1 notes"), "{err}");
    }
}

/// Colours that can and cannot be paired.
const COLOURS: &str = r##"{
  "Button background":{"$type":"color","$value":{"colorSpace":"srgb","components":[0,0,0]}},
  "c":{"$type":"color",
    "veil":{"$value":{"colorSpace":"srgb","components":[0,0,0],"alpha":0.5,"hex":"#000000"}},
    "wide":{"$value":{"colorSpace":"display-p3","components":[1,1,1],"hex":"#ffffff"}},
    "bare":{"$value":{"colorSpace":"display-p3","components":[1,1,1]}},
    "old":{"$deprecated":"gone soon","$value":"{c.wide}"},
    "off":{"$value":{"colorSpace":"srgb","components":[1,1,1],"hex":"#000000"}}
  },
  "n":{"$type":"number","$value":1}
}"##;

#[test]
fn a_pair_without_two_colours_is_kept_and_is_no_pass() {
    let (code, out, err) = tokens(
        COLOURS,
        &[
            "{Button background} {c.wide}",
            "{c.veil} {c.wide}",
            "{c.bare} {n}",
            "{c} {c.gone}\tits  own label",
            "{c.old} {c.off}",
        ],
    );
    assert_eq!(code, 2, "{err}");
    assert_eq!(
        out,
        "#000000 #ffffff Button background on c.wide\n\
         uncomputed #ffffff c.veil on c.wide (\"c.veil\" has alpha 0.5)\n\
         uncomputed uncomputed c.bare on n (\"c.bare\" is not in srgb and has no hex; \"n\" is a \
         number, not a color)\n\
         uncomputed uncomputed its own label (\"c\" is a group; \"c.gone\" is not in the file)\n\
         #ffffff #ffffff c.old on c.off\n"
    );
    // The components are what is measured, not a fallback that disagrees.
    assert!(err.contains("note: c.off: $value.hex"), "{err}");
    assert_eq!(err.matches("note: c.wide: is not in srgb").count(), 1);
    assert!(err.contains("note: c.old: is deprecated and is in a pair"));
    assert!(err.ends_with("3 of 5 pairs have no two colours to compare\n"));
}

#[test]
fn a_colour_with_an_error_is_not_paired() {
    let text = r#"{"$type":"color","a":{"$value":{"colorSpace":"srgb","components":[0,0,9]}},"b":{"$value":"{a}"},"c":{"$value":{"colorSpace":"srgb","components":[0,0,0]}}}"#;
    let (code, out, err) = tokens(text, &["{b} {c}"]);
    assert_eq!(code, 2);
    assert!(out.starts_with("uncomputed #000000 b on c (\"b\" has an error"));
    assert_eq!(err.matches("error: ").count(), 1, "{err}");
    // A pair that is sound is printed, and the file's error still counts.
    let (code, out, _) = tokens(text, &["{c} {c}"]);
    assert_eq!((code, out.as_str()), (1, "#000000 #000000 c on c\n"));
}

#[test]
fn an_empty_name_never_takes_the_place_of_another_token() {
    // `a` in a group with no name would have the path of the first `a`.
    let black = r#""a":{"$value":{"colorSpace":"srgb","components":[0,0,0]}}"#;
    let hidden = r#""":{"a":{"$value":{"colorSpace":"srgb","components":[1,1,1]}}}"#;
    let white = r#""b":{"$value":{"colorSpace":"srgb","components":[1,1,1]}}"#;
    for (first, second) in [(black, hidden), (hidden, black)] {
        let text = format!(r#"{{"$type":"color",{first},{second},{white}}}"#);
        wrong(&text, "Format 5.1", "whose name is empty");
        let (code, out, err) = tokens(&text, &["{a} {b}"]);
        assert_eq!(
            (code, out.as_str()),
            (1, "#000000 #ffffff a on b\n"),
            "{err}"
        );
    }
}

#[test]
fn pairs_are_read_from_a_list_or_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("t.json"), COLOURS).expect("write");
    let list = |text: &str| {
        fs::write(dir.path().join("l.txt"), text).expect("write");
        parts(&run(dir.path(), &["tokens", "t.json", "--pairs", "l.txt"]))
    };
    let (code, out, _) = list("; a comment\r\n\r\n  {c.wide}{c.wide} same\r\n");
    assert_eq!((code, out.as_str()), (0, "#ffffff #ffffff same\n"));
    let (code, out, err) = list("; nothing\n");
    assert_eq!((code, out.as_str()), (2, ""));
    assert!(err.ends_with("no pair was named\n"), "{err}");
    for bad in [
        "c.wide c.wide",
        "{c.wide}",
        "{c.wide} #ffffff",
        "{} {c.wide}",
        "{c.wide {c.wide}",
    ] {
        let (code, out, err) = list(&format!("{{c.wide}} {{c.wide}}\n{bad}\n"));
        assert_eq!((code, out.as_str()), (2, ""), "{bad}");
        assert!(err.contains("pair 2: "), "{err}");
    }
    let (code, _, err) = list(&"{c.wide} {c.wide}\n".repeat(10_001));
    assert_eq!(code, 2);
    assert!(err.contains("more than 10000 pairs"), "{err}");
}

#[test]
fn the_json_report_holds_everything() {
    let (code, out, err) = tokens(COLOURS, &["--json", "{c.old} {c.veil}"]);
    assert_eq!(code, 2);
    assert_eq!(err, "1 of 1 pairs have no two colours to compare\n");
    let report: Value = serde_json::from_str(&out).expect("JSON");
    assert_eq!(
        report["pairs"],
        json!([{
            "foreground_token": "c.old",
            "background_token": "c.veil",
            "foreground": "#ffffff",
            "background": null,
            "label": "c.old on c.veil",
            "reason": "\"c.veil\" has alpha 0.5",
        }])
    );
    assert_eq!(report["error_count"], 0);
    let old = &report["tokens"][4];
    assert_eq!(
        *old,
        json!({
            "name": "c.old",
            "type": "color",
            "value": null,
            "value_from": "c.wide",
            "refers_to": "c.wide",
            "deprecated": true,
        })
    );
    assert_eq!(report["tokens"][6]["value"], 1);
}

#[test]
fn what_cannot_be_seen_is_written_out() {
    let text = "{\"a\\u001b[31m\\nb\u{202e}\":{\"$type\":\"fontFamily\",\"$value\":\"x\\ty\u{a0}\"},\"e\":{\"$value\":\"{\\u001b}\"}}";
    let (code, out, err) = tokens(text, &[]);
    assert_eq!(code, 1);
    assert_eq!(out.lines().count(), 3, "{out}");
    assert!(
        out.contains("a\\u{1b}[31m\\u{a}b\\u{202e}\tfontFamily\tx\\u{9}y\\u{a0}\t-\n"),
        "{out}"
    );
    assert!(!err.contains('\u{1b}'), "{err}");
}

#[test]
fn many_errors_are_counted_and_the_first_are_printed() {
    let mut text = String::from("{");
    for id in 0..1_500 {
        let comma = if id == 0 { "" } else { "," };
        let _ = write!(text, r#"{comma}"t{id}":{{"$value":1}}"#);
    }
    text.push('}');
    let (code, _, err) = tokens(&text, &[]);
    assert_eq!(code, 1);
    assert_eq!(err.matches("has no type").count(), 1_000);
    assert!(err.contains("error: 500 more not shown\n"));
    assert!(err.contains("1500 tokens, 1500 errors"));
}
