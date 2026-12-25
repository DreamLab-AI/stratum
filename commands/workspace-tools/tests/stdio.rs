//! Exercise the installed protocol with synthetic files and no remote calls.
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};

fn exercise(bin: &str, count: usize, calls: &[(&str, Value)]) {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(bin)
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut id = 0;
    let mut rpc = |method: &str, params: Value| {
        id += 1;
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
        loop {
            let msg: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            if msg["id"] == id {
                assert!(msg["error"].is_null(), "{msg}");
                if method == "initialize" {
                    writeln!(
                        stdin,
                        "{}",
                        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
                    )
                    .unwrap();
                }
                break msg["result"].clone();
            }
        }
    };
    rpc(
        "initialize",
        json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"offline","version":"1"}}),
    );
    assert_eq!(
        rpc("tools/list", json!({}))["tools"]
            .as_array()
            .unwrap()
            .len(),
        count
    );
    for (name, args) in calls {
        let reply = rpc("tools/call", json!({"name":name,"arguments":args}));
        assert_ne!(reply["isError"], true, "{reply}");
        let data: Value =
            serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
        match *name {
            "health_check" => assert_eq!(data["remote_checked"], false),
            "identify_image" => assert!(data["info"].as_str().unwrap().contains("8x8"), "{data}"),
            _ => assert_eq!(data["success"], true, "{name} {data}"),
        }
    }
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[test]
fn offline_health() {
    for (bin, n) in [
        (env!("CARGO_BIN_EXE_stratum-web-summary"), 4),
        (env!("CARGO_BIN_EXE_stratum-gemini-url-context"), 5),
    ] {
        exercise(bin, n, &[("health_check", json!({}))]);
    }
}

#[test]
#[ignore = "needs ImageMagick 7 (`magick`) on PATH"]
fn image_round_trip() {
    exercise(
        env!("CARGO_BIN_EXE_stratum-imagemagick"),
        7,
        &[
            (
                "create_image",
                json!({"output":"base.png","width":32,"height":32,"color":"blue"}),
            ),
            (
                "resize_image",
                json!({"input_path":"base.png","output_path":"small.png","width":16,"height":16}),
            ),
            (
                "crop_image",
                json!({"input_path":"small.png","output_path":"crop.png","width":8,"height":8}),
            ),
            (
                "composite_images",
                json!({"background":"base.png","overlay":"crop.png","output_path":"both.png"}),
            ),
            ("convert_image", json!({"args":["both.png","both.jpg"]})),
            (
                "batch_process",
                json!({"input_pattern":"*.png","output_dir":"out","operation":"convert","format":"jpg"}),
            ),
            ("identify_image", json!({"input_path":"out/crop.jpg"})),
        ],
    );
}

#[test]
fn reddit_glossary_is_local() {
    exercise(
        env!("CARGO_BIN_EXE_stratum-reddit"),
        6,
        &[
            ("health_check", json!({})),
            (
                "reddit_explain",
                json!({"term":"what is karma and how does it work"}),
            ),
        ],
    );
}
