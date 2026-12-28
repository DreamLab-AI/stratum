//! Compatibility with generation-cache 0.1.0.
//!
//! `tests/fixtures/v0.1.0/` was written by the 0.1.0 binary as published on crates.io:
//! `root/` holds its inputs, two cache entries and its ledger, and `keys.txt` the keys it
//! printed. These tests prove that this version derives the same keys, reads those entries
//! and that ledger, and writes entries and receipt lines that are byte-for-byte what 0.1.0
//! wrote.

mod common;

use common::{Scratch, copy_tree, listing, stdout};
use generation_cache::{Cache, Lookup, ReceiptLine, Request, ledger_spend, sha256_hex};
use std::{fs, path::PathBuf};

const SIMPLE: &str = "4904c336ff1f57fc863c82a66db1b852783857656257c5c8d76e4e87c1319b42";
const FULL: &str = "b3ebfe0d544d090a4d04ece5f59dbde099d29574aa588d5297e25bd8c166a66e";
const BARE: &str = "1f326225a936ce6442da6119abcd315ccf9644c45a81e28e8504a7314f37f43d";
const WEIGHT: &str = "ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789";

const SIMPLE_ARGS: [&str; 6] = ["--provider", "pocket", "--model", "m", "--text", "hi"];
const FULL_ARGS: [&str; 14] = [
    "--provider",
    "comfyui",
    "--model",
    "sdxl-1.0",
    "--params",
    "params.json",
    "--input",
    "shot.png",
    "--weight",
    "weights.bin",
    "--weight",
    WEIGHT,
    "--text",
    "a prompt",
];

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v0.1.0")
}

/// A scratch root holding a copy of the 0.1.0 fixture root.
fn fixture_copy(tag: &str) -> Scratch {
    let s = Scratch::new(tag);
    fs::remove_file(s.root.join("out.wav")).unwrap();
    copy_tree(&fixture().join("root"), &s.root);
    s
}

fn simple_request() -> Request {
    let mut request = Request::new("pocket", "m", serde_json::json!({}));
    request.text = Some("hi".to_owned());
    request
}

fn full_request() -> Request {
    let mut request = Request::new(
        "comfyui",
        "sdxl-1.0",
        serde_json::json!({"seed": 7, "graph": {"b": 1, "a": [2.5, null, "é"]}}),
    );
    request.input_sha256.push(sha256_hex(b"screenshot-v1"));
    request.weights.push(sha256_hex(b"weights"));
    request.weights.push(WEIGHT.to_ascii_lowercase());
    request.text = Some("a prompt".to_owned());
    request
}

fn with<'a>(verb: &'a str, request: &[&'a str], extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec![verb];
    args.extend(request);
    args.extend(extra);
    args
}

#[test]
fn keys_are_the_keys_0_1_0_printed() {
    let recorded = fs::read_to_string(fixture().join("keys.txt")).unwrap();
    assert_eq!(
        recorded,
        format!("simple {SIMPLE}\nfull {FULL}\nbare {BARE}\n"),
        "the fixture itself has changed"
    );
    // The library.
    assert_eq!(simple_request().hash(), SIMPLE);
    assert_eq!(full_request().hash(), FULL);
    assert_eq!(Request::new("p", "", serde_json::json!({})).hash(), BARE);
    // The command line, hashing the fixture's own input files.
    let s = fixture_copy("compat-keys");
    for (args, key) in [
        (with("key", &SIMPLE_ARGS, &[]), SIMPLE),
        (with("key", &FULL_ARGS, &[]), FULL),
        (with("key", &["--provider", "p"], &[]), BARE),
    ] {
        let output = s.run(&args);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(stdout(&output), format!("{key}\n"));
    }
}

#[test]
fn entries_and_the_ledger_written_by_0_1_0_are_read() {
    let s = fixture_copy("compat-read");
    let before = listing(&s.root);
    // The command line.
    for (request, key) in [(&SIMPLE_ARGS[..], SIMPLE), (&FULL_ARGS[..], FULL)] {
        let output = s.run(&with("lookup", request, &[]));
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(
            stdout(&output),
            format!("cache/generation/{}/{key}\n", &key[..2])
        );
    }
    // The library.
    let cache = Cache::in_root(&s.root);
    let Lookup::Hit(simple) = cache.lookup(&simple_request()).unwrap() else {
        panic!("the 0.1.0 entry must be a hit")
    };
    assert_eq!(simple.request_sha256, SIMPLE);
    assert_eq!(simple.outputs.keys().collect::<Vec<_>>(), ["speech.wav"]);
    assert_eq!(
        fs::read(simple.path("speech.wav")).unwrap(),
        b"RIFF\x00\x01fixture"
    );
    let Lookup::Hit(full) = cache.lookup(&full_request()).unwrap() else {
        panic!("the 0.1.0 entry must be a hit")
    };
    assert_eq!(
        full.outputs.keys().collect::<Vec<_>>(),
        ["speech.txt", "speech.wav"]
    );
    // The ledger.
    let ledger = s.root.join("generation-receipt.jsonl");
    assert_eq!(ledger_spend(&ledger, "comfyui").unwrap(), 0.0);
    let lines: Vec<ReceiptLine> = fs::read_to_string(&ledger)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1].cost_usd, 0.25);
    assert_eq!(lines[1].gpu_seconds, Some(1.5));
    assert_eq!(listing(&s.root), before, "reading changed the root");
}

#[test]
fn a_0_1_0_ledger_is_appended_to_and_a_0_1_0_entry_is_kept() {
    let s = fixture_copy("compat-append");
    let ledger = s.root.join("generation-receipt.jsonl");
    let original = fs::read_to_string(&ledger).unwrap();
    let marker = s
        .root
        .join(format!("cache/generation/49/{SIMPLE}/complete.json"));
    let marker_before = fs::read(&marker).unwrap();

    // Storing a request 0.1.0 already cached keeps its take and appends a miss line whose
    // output hash is the kept take's, exactly as 0.1.0 did.
    fs::write(s.root.join("speech2.wav"), b"a different take").unwrap();
    let output = s.run(&with("store", &SIMPLE_ARGS, &["--output", "speech2.wav"]));
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(fs::read(&marker).unwrap(), marker_before);
    assert!(!marker.with_file_name("speech2.wav").exists());

    // A new request is stored beside the old entries.
    let output = s.run(&with(
        "store",
        &["--provider", "p"],
        &["--output", "speech.wav", "--cost-usd", "0.125"],
    ));
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout(&output), format!("cache/generation/1f/{BARE}\n"));

    let text = fs::read_to_string(&ledger).unwrap();
    assert!(
        text.starts_with(&original),
        "the lines 0.1.0 wrote must be untouched"
    );
    let first = original.lines().next().unwrap();
    let wav = sha256_hex(b"RIFF\x00\x01fixture");
    assert_eq!(
        &text[original.len()..],
        format!(
            "{first}\n{{\"request_sha256\":\"{BARE}\",\"provider\":\"p\",\"model\":\"\",\"tier\":\"local\",\"cache\":\"miss\",\"cost_usd\":0.125,\"gpu_seconds\":null,\"output_sha256\":\"{wav}\",\"data_classes\":[]}}\n"
        )
    );
}

#[test]
fn what_this_version_writes_is_byte_for_byte_what_0_1_0_wrote() {
    // Replay the two stores that made the fixture, into a root holding only its inputs.
    let s = Scratch::new("compat-write");
    fs::remove_file(s.root.join("out.wav")).unwrap();
    for name in [
        "params.json",
        "shot.png",
        "weights.bin",
        "speech.wav",
        "speech.txt",
    ] {
        fs::copy(fixture().join("root").join(name), s.root.join(name)).unwrap();
    }
    for args in [
        with("store", &SIMPLE_ARGS, &["--output", "speech.wav"]),
        with(
            "store",
            &FULL_ARGS,
            &[
                "--output",
                "speech.wav",
                "--output",
                "speech.txt",
                "--cost-usd",
                "0.25",
                "--gpu-seconds",
                "1.5",
            ],
        ),
    ] {
        let output = s.run(&args);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
    }
    let expected = fixture().join("root");
    let files = listing(&expected);
    assert_eq!(listing(&s.root), files, "the on-disk layout differs");
    for file in files {
        if expected.join(&file).is_file() {
            assert_eq!(
                fs::read(s.root.join(&file)).unwrap(),
                fs::read(expected.join(&file)).unwrap(),
                "{file} differs from what 0.1.0 wrote"
            );
        }
    }
}
