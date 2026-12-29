//! Drive `stratum-uiux contrast` as a program, and hold it to the awk script
//! it replaces.
//!
//! `golden/contrast.pairs.txt` is 46 written lines, 42 of them pairs, and 320 pairs drawn here
//! from a fixed seed; a test makes it again and compares.
//! `golden/contrast.mawk.tsv` is what `contrast.awk` of the `design-audit`
//! skill printed for that file under mawk 1.3.4 (gawk 5.4.1 prints the
//! same), and the command's output must be the same bytes. That comparison needs no awk. The test that runs
//! awk itself is ignored by default, because no awk is promised where the
//! tests run:
//!
//! ```sh
//! cargo test --locked --test contrast -- --ignored
//! ```
use serde_json::Value;
use std::{
    env, fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

const BIN: &str = env!("CARGO_BIN_EXE_stratum-uiux");
const HEADER: &str = "ratio\ttext\tlarge\tnon-text\tfg\tbg\tlabel\n";
const NOTHING: &str = "nothing checked: no colour pair was read\n";
/// The limits of `src/contrast.rs`, written again so that a change there is
/// a change here.
const INPUT_LIMIT: usize = 1 << 20;
const PAIR_LIMIT: usize = 10_000;

/// Run `contrast` in an empty directory with an empty environment and the
/// given bytes on standard input. Nothing may be written to the directory.
fn piped(args: &[&str], input: &[u8]) -> Output {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut child = Command::new(BIN)
        .env_clear()
        .current_dir(dir.path())
        .arg("contrast")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run stratum-uiux");
    let mut stdin = child.stdin.take().expect("standard input");
    let bytes = input.to_vec();
    let writer = std::thread::spawn(move || {
        // The command may stop reading at its limit; that is not a failure.
        let _ = stdin.write_all(&bytes);
    });
    let out = child.wait_with_output().expect("wait for stratum-uiux");
    writer.join().expect("writer");
    assert_eq!(
        fs::read_dir(dir.path()).expect("read dir").count(),
        0,
        "{args:?} wrote a file"
    );
    out
}

/// Run `contrast` with arguments only; standard input is empty.
fn given(args: &[&str]) -> Output {
    piped(args, b"")
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).expect("UTF-8 output")
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).expect("UTF-8 errors")
}

fn golden(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name)
}

/// SplitMix64 (Steele, Lea and Flood, 2014): a few lines, no state beyond
/// one word, and the same numbers on every machine.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number below `bound`, which is small; the slight bias of the
    /// remainder does not matter here.
    fn below(&mut self, bound: u64) -> usize {
        usize::try_from(self.next() % bound).expect("a small number")
    }

    /// `#` and three or six hexadecimal digits, each in either case.
    fn colour(&mut self) -> String {
        let digits = if self.below(4) == 0 { 3 } else { 6 };
        let mut text = String::from("#");
        for _ in 0..digits {
            let digit = b"0123456789abcdef"[self.below(16)];
            let digit = if self.below(2) == 0 {
                digit.to_ascii_uppercase()
            } else {
                digit
            };
            text.push(char::from(digit));
        }
        text
    }
}

/// How many pairs are drawn, and from what seed.
const DRAWN: usize = 320;
const SEED: u64 = 0x5747_4341_4732_3032;

/// Written by hand: the skill's own example, the pairs either side of 4.5:1
/// and 3:1, both orders, both lengths, both cases, every way of dividing
/// the fields, and each kind of line that must not be computed. No line
/// holds a character that the command prints escaped: those are tested
/// apart, because there the command differs from the awk script on purpose.
const WRITTEN: &str = "\
; pairs for stratum-uiux contrast and for contrast.awk
#1b2a3a #ffffff body text on the page
#5f6b7a #ffffff muted caption
#ffffff #1d5fa8 label on the save button

#000 #fff black on white
#FFF #000 white on black, in capitals
#000000 #000000 black on black
#fff #ffffff white on white, both lengths
#777 #fff 4.47: under 4.5
#767676 #fff 4.54: over 4.5
#949494 #fff 3.03: over 3
#959595 #fff 2.99: under 3
#fff #777 the same pair, the other way round
#6B7280 #FfFfFf mixed case
#2563eb\t#ffffff\tdivided by tabs
  #0a0a0a   #0b0b0b    several   spaces\tand a tab
\t#010101 #000 the linear branch
#0a0a0a #0b0b0b either side of 0.04045
#abc #def
#123456 #654321 caf\u{e9} \u{2192} na\u{ef}ve label
#fff #000 ; a semicolon after the colours is a label
   ; an indented comment
;#000 #fff a pair that is commented out
#ffffff80 #000000 alpha, eight digits
#fff8 #000 alpha, four digits
#000 #ffffff80 alpha in the background
red #ffffff a colour name
#000 white a colour name in the background
transparent transparent
rgb(0,0,0) #fff a function
rgb(0, 0, 0) #ffffff a function with spaces
hsl(0,0%,0%) #fff
oklch(0.5 0.1 20) #fff
#12345g #fff a letter that is not a digit
#ggg #000
#12 #fff two digits
#12345 #fff five digits
#1234567 #fff seven digits
# #fff a hash alone
#fff, #000 a trailing comma
#fff,#000
#fff #000, a comma after the second
#fff
000000 ffffff no hash
0x000000 0xffffff
";

/// The whole pairs file: the written lines, then the drawn pairs, some
/// with a label and some divided by a tab.
fn pairs_file() -> String {
    let mut random = Random(SEED);
    let mut text = String::from(WRITTEN);
    text.push_str("; 320 pairs drawn with SplitMix64 from one seed\n");
    for number in 1..=DRAWN {
        let (one, other) = (random.colour(), random.colour());
        let gap = if random.below(5) == 0 { '\t' } else { ' ' };
        text.push_str(&one);
        text.push(gap);
        text.push_str(&other);
        if random.below(3) == 0 {
            text.push_str(&format!(" drawn {number}"));
        }
        text.push('\n');
    }
    text
}

/// The lines of the file that are pairs, comments and blank lines left out.
fn pair_lines(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|line| {
            let line = line.trim_start_matches([' ', '\t']);
            !line.is_empty() && !line.starts_with(';')
        })
        .collect()
}

#[test]
fn the_pairs_file_is_the_one_made_here() {
    let kept = fs::read_to_string(golden("contrast.pairs.txt")).expect("pairs file");
    assert_eq!(kept, pairs_file());
    let pairs = pair_lines(&kept);
    assert_eq!(pairs.len(), 42 + DRAWN);
    assert!(!kept
        .chars()
        .any(|c| c.is_control() && c != '\t' && c != '\n'));
}

#[test]
fn the_output_is_the_awk_script_s_byte_for_byte() {
    let pairs = fs::read(golden("contrast.pairs.txt")).expect("pairs file");
    let wanted = fs::read(golden("contrast.mawk.tsv")).expect("awk output");
    let out = piped(&[], &pairs);
    assert!(out.stdout == wanted, "the table differs from awk's");
    // 22 written lines are not computed, so the status is awk's 2.
    assert_eq!(out.status.code(), Some(2));
    let table = stdout(&out);
    assert_eq!(table.lines().count(), 1 + 42 + DRAWN);
    assert_eq!(
        table
            .lines()
            .filter(|line| line.starts_with("unchecked\t-\t-\t-\t"))
            .count(),
        22
    );
    assert!(
        stderr(&out).starts_with("22 of 362 pairs not checked (lines 25, 26, 27, "),
        "{}",
        stderr(&out)
    );
}

#[test]
fn the_drawn_pairs_alone_are_all_computed() {
    let file = pairs_file();
    let drawn: Vec<&str> = file.lines().rev().take(DRAWN).collect();
    let input: String = drawn.iter().rev().map(|line| format!("{line}\n")).collect();
    let out = piped(&[], input.as_bytes());
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(out.stderr.is_empty());
    let wanted = fs::read_to_string(golden("contrast.mawk.tsv")).expect("awk output");
    let wanted: Vec<&str> = wanted.lines().rev().take(DRAWN).collect();
    let table = stdout(&out);
    let got: Vec<&str> = table.lines().skip(1).collect();
    assert_eq!(got, wanted.into_iter().rev().collect::<Vec<_>>());
    // Both verdicts occur among them, and the ratios span the range.
    assert!(got.iter().any(|line| line.contains("\tFAIL\tFAIL\tFAIL\t")));
    assert!(got.iter().any(|line| line.contains("\tFAIL\tpass\tpass\t")));
    assert!(got.iter().any(|line| line.contains("\tpass\tpass\tpass\t")));
}

/// Runs `awk` itself, so it is ignored by default. `CONTRAST_AWK` names the
/// script when it is not in this repository's skills tree, and `AWK` another
/// awk than the one called `awk`, by name or by path. With `CONTRAST_GOLDEN_OUT=DIR` the pairs
/// and awk's output are also written to DIR, which is how the two golden
/// files were made.
#[test]
#[ignore = "runs awk and reads the design-audit skill's script"]
fn the_awk_script_itself_prints_the_same() {
    let script = env::var_os("CONTRAST_AWK").map_or_else(
        || {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../skills/design/design-audit/scripts/contrast.awk")
        },
        PathBuf::from,
    );
    assert!(script.is_file(), "no script at {}", script.display());
    let awk = env::var_os("AWK").unwrap_or_else(|| "awk".into());
    let dir = tempfile::tempdir().expect("tempdir");
    let all = pairs_file();
    let drawn: String = all
        .lines()
        .rev()
        .take(DRAWN)
        .map(|line| format!("{line}\n"))
        .collect();
    for (name, text, status) in [
        ("all", &all, 2),
        ("drawn", &drawn, 0),
        ("none", &String::new(), 2),
    ] {
        let file = dir.path().join(name);
        fs::write(&file, text).expect("write pairs");
        let theirs = Command::new(&awk)
            .arg("-f")
            .arg(&script)
            .arg(&file)
            .output()
            .expect("run awk");
        let ours = piped(&[], text.as_bytes());
        assert_eq!(theirs.status.code(), Some(status), "awk on {name}");
        assert_eq!(ours.status.code(), Some(status), "the command on {name}");
        assert!(ours.stdout == theirs.stdout, "{name}: the tables differ");
        if name == "all" {
            let kept = fs::read(golden("contrast.mawk.tsv")).expect("awk output");
            if let Some(out) = env::var_os("CONTRAST_GOLDEN_OUT") {
                let out = PathBuf::from(out);
                fs::write(out.join("contrast.pairs.txt"), text).expect("write pairs");
                fs::write(out.join("contrast.mawk.tsv"), &theirs.stdout).expect("write table");
            }
            assert!(kept == theirs.stdout, "the kept awk output is stale");
        }
    }
    // A NUL byte in a colour field. The script as first published used
    // tolower(), and under mawk 1.3.4 that computed a ratio for the first
    // of these lines. The command prints the byte escaped, so the first
    // four columns are compared and not the whole line.
    let file = dir.path().join("nul");
    let text = "#000 #f\0f first\n#f\0f #000\n#000 #ff\x0000\n#000\0 #fff\n#000 #fff a\0b\n";
    fs::write(&file, text).expect("write pairs");
    let theirs = Command::new(&awk)
        .arg("-f")
        .arg(&script)
        .arg(&file)
        .output()
        .expect("run awk");
    let ours = piped(&[], text.as_bytes());
    assert_eq!(theirs.status.code(), Some(2), "awk on a NUL byte");
    assert_eq!(ours.status.code(), Some(2));
    let columns = |out: &Output| -> Vec<String> {
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|line| line.split('\t').take(4).collect::<Vec<_>>().join(" "))
            .collect()
    };
    assert_eq!(
        columns(&theirs),
        [
            "ratio text large non-text",
            "unchecked - - -",
            "unchecked - - -",
            "unchecked - - -",
            "unchecked - - -",
            "21.00 pass pass pass",
        ]
    );
    assert_eq!(columns(&ours), columns(&theirs));
}

#[test]
fn the_skill_s_example_prints_what_its_reference_shows() {
    let input = "#1b2a3a #ffffff body text on the page\n\
                 #5f6b7a #ffffff muted caption\n\
                 #ffffff #1d5fa8 label on the save button\n";
    let wanted = format!(
        "{HEADER}14.59\tpass\tpass\tpass\t#1b2a3a\t#ffffff\tbody text on the page\n\
         5.42\tpass\tpass\tpass\t#5f6b7a\t#ffffff\tmuted caption\n\
         6.45\tpass\tpass\tpass\t#ffffff\t#1d5fa8\tlabel on the save button\n"
    );
    let out = piped(&[], input.as_bytes());
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), wanted);
    assert!(out.stderr.is_empty());
    // The same lines as arguments, one line to an argument.
    let lines: Vec<&str> = input.lines().collect();
    let out = given(&lines);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), wanted);
}

#[test]
fn pairs_either_side_of_a_threshold_fall_on_the_right_side() {
    let out = given(&[
        "#777 #fff",
        "#767676 #fff",
        "#949494 #fff",
        "#959595 #fff",
        "#000 #fff",
        "#abc #ABC",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        format!(
            "{HEADER}4.47\tFAIL\tpass\tpass\t#777\t#fff\t\n\
             4.54\tpass\tpass\tpass\t#767676\t#fff\t\n\
             3.03\tFAIL\tpass\tpass\t#949494\t#fff\t\n\
             2.99\tFAIL\tFAIL\tFAIL\t#959595\t#fff\t\n\
             21.00\tpass\tpass\tpass\t#000\t#fff\t\n\
             1.00\tFAIL\tFAIL\tFAIL\t#abc\t#ABC\t\n"
        )
    );
}

#[test]
fn an_input_with_no_pair_says_so_and_fails() {
    for input in ["", "\n", "; only a comment\n\n   \n"] {
        let out = piped(&[], input.as_bytes());
        assert_eq!(out.status.code(), Some(2), "{input:?}");
        assert_eq!(stdout(&out), format!("{HEADER}{NOTHING}"), "{input:?}");
        assert!(out.stderr.is_empty(), "{input:?}: {}", stderr(&out));
    }
    let out = given(&["; a comment as an argument"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(stdout(&out), format!("{HEADER}{NOTHING}"));
    let out = given(&["--json"]);
    assert_eq!(out.status.code(), Some(2));
    let report: Value = serde_json::from_str(&stdout(&out)).expect("JSON report");
    assert_eq!(report["checked"], 0);
    assert_eq!(report["unchecked"], 0);
    assert_eq!(report["pairs"], Value::Array(Vec::new()));
    assert_eq!(stderr(&out), NOTHING);
}

#[test]
fn a_malformed_line_is_unchecked_with_status_two_and_never_a_pass() {
    for line in [
        "#ffffff80 #000000",
        "#fff8 #000",
        "red #fff",
        "#000 white",
        "rgb(0,0,0) #fff",
        "rgb(0, 0, 0) #fff",
        "#ggg #000",
        "#12 #fff",
        "#fff",
        "#fff, #000",
        "#fff #000,",
        "\u{feff}#fff #000",
        "#fff #000\r",
        "pairs.txt",
    ] {
        let input = format!("{line}\n");
        for out in [piped(&[], input.as_bytes()), given(&[line])] {
            assert_eq!(out.status.code(), Some(2), "{line:?}");
            let table = stdout(&out);
            assert!(table.starts_with(HEADER), "{line:?}");
            assert!(
                table[HEADER.len()..].starts_with("unchecked\t-\t-\t-\t"),
                "{line:?}: {table}"
            );
            assert_eq!(table.lines().count(), 2, "{line:?}");
            assert!(!table.contains("pass"), "{line:?}: {table}");
            assert_eq!(
                stderr(&out),
                "1 of 1 pairs not checked (line 1): only #rgb and #rrggbb are computed\n"
            );
        }
        let out = given(&[line, "--json"]);
        assert_eq!(out.status.code(), Some(2), "{line:?}");
        let report: Value = serde_json::from_str(&stdout(&out)).expect("JSON report");
        assert_eq!(report["checked"], 0, "{line:?}");
        assert_eq!(report["unchecked"], 1, "{line:?}");
        for key in ["ratio", "text", "large_text", "non_text"] {
            assert_eq!(report["pairs"][0][key], Value::Null, "{line:?} {key}");
        }
        assert!(report["pairs"][0]["reason"].is_string(), "{line:?}");
    }
}

#[test]
fn computed_pairs_are_kept_when_another_line_is_not() {
    let out = piped(
        &[],
        b"#000 #fff first\n\n#fff rgb(0,0,0) second\n; note\n#777 #fff third\n",
    );
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        stdout(&out),
        format!(
            "{HEADER}21.00\tpass\tpass\tpass\t#000\t#fff\tfirst\n\
             unchecked\t-\t-\t-\t#fff\trgb(0,0,0)\tsecond\n\
             4.47\tFAIL\tpass\tpass\t#777\t#fff\tthird\n"
        )
    );
    assert_eq!(
        stderr(&out),
        "1 of 3 pairs not checked (line 3): only #rgb and #rrggbb are computed\n"
    );
}

#[test]
fn what_cannot_be_seen_is_printed_escaped_where_awk_prints_it_raw() {
    let out = piped(
        &[],
        "\u{feff}#fff #000 a byte order mark\r\n#000 #fff clear\u{1b}[2J \u{202e}reversed\r\n"
            .as_bytes(),
    );
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        stdout(&out),
        format!(
            "{HEADER}unchecked\t-\t-\t-\t\\u{{feff}}#fff\t#000\ta byte order mark\\u{{d}}\n\
             21.00\tpass\tpass\tpass\t#000\t#fff\tclear\\u{{1b}}[2J \\u{{202e}}reversed\\u{{d}}\n"
        )
    );
}

/// The characters this command never prints as they are, one of each kind:
/// C0, DEL, C1, hidden, direction, separators, the byte order mark, tags,
/// and the blank ones.
const UNSEEN: &[char] = &[
    '\u{1}',
    '\u{1b}',
    '\u{7f}',
    '\u{85}',
    '\u{9b}',
    '\u{9c}',
    '\u{9d}',
    '\u{a0}',
    '\u{ad}',
    '\u{34f}',
    '\u{115f}',
    '\u{1160}',
    '\u{2003}',
    '\u{200b}',
    '\u{202e}',
    '\u{2028}',
    '\u{2029}',
    '\u{2066}',
    '\u{2800}',
    '\u{3164}',
    '\u{fe0f}',
    '\u{feff}',
    '\u{e0001}',
    '\u{e0041}',
    '\u{e007f}',
    '\u{e0100}',
];

#[test]
fn the_json_report_prints_no_unseen_character_and_parses_back() {
    // The reader's own example: three C1 controls that a terminal obeys.
    let out = piped(
        &["--json"],
        b"#000 #001 x\xc2\x9b2J\xc2\x9d0;title\xc2\x9c\n",
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains(r#""label": "x\u009b2J\u009d0;title\u009c""#),
        "{text}"
    );
    let report: Value = serde_json::from_str(&text).expect("JSON report");
    assert_eq!(report["pairs"][0]["label"], "x\u{9b}2J\u{9d}0;title\u{9c}");

    for &c in UNSEEN {
        let code = u32::from(c);
        // In the label of a pair that is computed, and in both colour
        // fields of one that is not.
        let label = format!("a{c}b{c}");
        let input = format!("#000 #fff {label}\n#0{c}0 #f{c}f\n");
        let out = piped(&["--json"], input.as_bytes());
        assert_eq!(out.status.code(), Some(2), "U+{code:04X}");
        for stream in [stdout(&out), stderr(&out)] {
            assert!(
                stream.chars().all(|c| c == '\n' || !UNSEEN.contains(&c)),
                "U+{code:04X} is printed as it is: {stream:?}"
            );
            assert!(
                stream.chars().all(|c| c == '\n' || !c.is_control()),
                "U+{code:04X}: a control character is printed"
            );
        }
        let report: Value = serde_json::from_str(&stdout(&out)).expect("JSON report");
        assert_eq!(report["pairs"][0]["label"], label.as_str(), "U+{code:04X}");
        assert_eq!(report["pairs"][0]["ratio"], 21.0, "U+{code:04X}");
        assert_eq!(
            report["pairs"][1]["foreground"],
            format!("#0{c}0").as_str(),
            "U+{code:04X}"
        );
        assert_eq!(
            report["pairs"][1]["background"],
            format!("#f{c}f").as_str(),
            "U+{code:04X}"
        );
        assert_eq!(report["pairs"][1]["ratio"], Value::Null, "U+{code:04X}");
        // The table, for the same input, shows the code point.
        let out = piped(&[], input.as_bytes());
        let table = stdout(&out);
        assert!(
            table
                .chars()
                .all(|c| c == '\n' || c == '\t' || !UNSEEN.contains(&c)),
            "U+{code:04X} is printed as it is in the table"
        );
        assert!(
            table.contains(&format!("\ta\\u{{{code:x}}}b\\u{{{code:x}}}\n")),
            "U+{code:04X}: {table:?}"
        );
    }
    // All of them at once.
    let every: String = UNSEEN.iter().collect();
    let out = given(&["--json", &format!("#000 #fff {every}")]);
    let text = stdout(&out);
    assert!(text.chars().all(|c| c == '\n' || !UNSEEN.contains(&c)));
    let report: Value = serde_json::from_str(&text).expect("JSON report");
    // None of them divides the label: only the ASCII space and the tab
    // are separators, so a no-break space stays inside its word.
    assert_eq!(report["pairs"][0]["label"], every.as_str());
}

#[test]
fn a_line_that_begins_with_a_hyphen_follows_two_hyphens() {
    let out = given(&["--", "-x #fff", "#000 #fff after"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        stdout(&out),
        format!(
            "{HEADER}unchecked\t-\t-\t-\t-x\t#fff\t\n\
             21.00\tpass\tpass\tpass\t#000\t#fff\tafter\n"
        )
    );
    // Without them it is an option the command does not have.
    let out = given(&["-x #fff"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}

#[test]
fn arguments_are_held_to_the_same_megabyte() {
    // One pair with a long label: 120,000 bytes to an argument.
    let argument = format!("#000 #fff {}", "x".repeat(120_000 - 10));
    assert_eq!(argument.len(), 120_000);
    let eight: Vec<&str> = vec![&argument; 8];
    let out = given(&eight);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out).lines().count(), 1 + 8);
    let nine: Vec<&str> = vec![&argument; 9];
    refused(&given(&nine), "larger than 1048576 bytes");
    // Exactly at the limit, counting the line feeds between arguments.
    let rest = INPUT_LIMIT - 8 * 120_000 - 8;
    let last = format!("#000 #fff {}", "y".repeat(rest - 10));
    let mut at: Vec<&str> = vec![&argument; 8];
    at.push(&last);
    assert_eq!(given(&at).status.code(), Some(0));
    let longer = format!("{last}z");
    at.pop();
    at.push(&longer);
    refused(&given(&at), "larger than 1048576 bytes");
}

#[test]
fn the_report_gives_each_pair_its_ratio_and_three_answers() {
    let out = given(&[
        "--json",
        "#5f6b7a #ffffff muted caption",
        "#959595 #fff",
        "#fff",
    ]);
    assert_eq!(out.status.code(), Some(2));
    let report: Value = serde_json::from_str(&stdout(&out)).expect("JSON report");
    assert_eq!(
        report["thresholds"],
        serde_json::json!({"text": 4.5, "large_text": 3.0, "non_text": 3.0})
    );
    assert_eq!(report["checked"], 2);
    assert_eq!(report["unchecked"], 1);
    assert_eq!(
        report["pairs"][0],
        serde_json::json!({
            "line": 1, "foreground": "#5f6b7a", "background": "#ffffff",
            "label": "muted caption", "ratio": 5.42,
            "text": true, "large_text": true, "non_text": true, "reason": null,
        })
    );
    assert_eq!(report["pairs"][1]["ratio"], 2.99);
    assert_eq!(report["pairs"][1]["large_text"], false);
    assert_eq!(report["pairs"][2]["line"], 3);
    assert_eq!(report["pairs"][2]["background"], "");
    assert_eq!(
        report["pairs"][2]["reason"],
        "the line has no background colour"
    );
}

fn refused(out: &Output, message: &str) {
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty(), "a refusal printed a result");
    assert!(stderr(out).contains(message), "{}", stderr(out));
}

#[test]
fn input_beyond_the_limits_is_refused_whole() {
    let line = "#000 #fff\n";
    let most = line.repeat(PAIR_LIMIT);
    let out = piped(&[], most.as_bytes());
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out).lines().count(), 1 + PAIR_LIMIT);
    let over = format!("{most}{line}");
    refused(&piped(&[], over.as_bytes()), "more than 10000 pairs");

    let mut bytes = vec![b'\n'; INPUT_LIMIT - line.len()];
    bytes.extend_from_slice(line.as_bytes());
    let out = piped(&[], &bytes);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    bytes.insert(0, b'\n');
    refused(&piped(&[], &bytes), "larger than 1048576 bytes");

    refused(&piped(&[], b"#000 #fff caf\xe9\n"), "not UTF-8");
}

#[test]
fn arguments_are_read_and_standard_input_is_then_left_alone() {
    let out = piped(
        &["#000 #fff from an argument"],
        b"#777 #fff from the pipe\n",
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        stdout(&out),
        format!("{HEADER}21.00\tpass\tpass\tpass\t#000\t#fff\tfrom an argument\n")
    );
    // An unknown option is a usage error, as for the other subcommands.
    let out = given(&["--file", "pairs.txt"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}

#[test]
fn help_states_the_format_the_thresholds_and_the_statuses() {
    let out = given(&["--help"]);
    assert_eq!(out.status.code(), Some(0));
    let help = stdout(&out);
    for words in [
        "FOREGROUND BACKGROUND [LABEL...]",
        "stratum-uiux contrast < pairs.txt",
        "semicolon",
        "4.5:1",
        "1.4.3",
        "1.4.11",
        "never rounded up",
        "unchecked",
        "Exit status: 0",
        "1 MiB or 10,000 pairs",
        "--json",
    ] {
        assert!(help.contains(words), "help lacks {words:?}:\n{help}");
    }
}
