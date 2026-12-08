use super::*;

const GROUPS: &str = r#"
schema = "stratum-tool-groups/1"

[group.read]
tools = ["look", "list"]

[group.write]
tools = ["save"]
"#;

fn filter(grants: &[&str]) -> Filter {
    let grants: Vec<String> = grants.iter().map(|g| (*g).to_owned()).collect();
    Filter::new(
        Groups::parse(GROUPS)
            .expect("groups")
            .grant(&grants)
            .expect("grant"),
    )
}

fn value(line: &str) -> Value {
    serde_json::from_str(line).expect("a JSON line")
}

/// Passes a `tools/list` with this id through, so its answer is expected.
fn ask_for_listing(f: &Filter, id: &Value) {
    let ask = json!({"jsonrpc": "2.0", "id": id, "method": "tools/list"}).to_string();
    assert!(
        matches!(f.client_line(&ask), FromClient::Forward(_)),
        "a listing request passes"
    );
}

fn listing(id: &Value, names: &[&str]) -> String {
    let tools: Vec<Value> = names
        .iter()
        .map(|n| json!({"name": n, "description": format!("does {n}"), "inputSchema": {}}))
        .collect();
    json!({"jsonrpc": "2.0", "id": id, "result": {"tools": tools, "_meta": {"kept": true}}})
        .to_string()
}

fn names(answer: &Value) -> Vec<&str> {
    answer["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect()
}

/// MR1.
#[test]
fn mr1_a_listing_reaches_the_client_with_only_the_granted_tools() {
    let f = filter(&["read"]);
    let id = json!(7);
    ask_for_listing(&f, &id);
    let mut answer = value(&listing(&id, &["look", "save", "list"]));
    answer["result"]["tools"]
        .as_array_mut()
        .expect("tools")
        .push(json!({"description": "an entry with no name"}));
    let out = f.server_line(&answer.to_string());
    let got = value(&out.line);
    assert_eq!(names(&got), ["look", "list"], "granted tools, in order");
    assert_eq!(
        got["result"]["tools"][0],
        json!({"name": "look", "description": "does look", "inputSchema": {}}),
        "a passed entry is untouched"
    );
    assert_eq!(got["result"]["_meta"], json!({"kept": true}));
    assert_eq!(got["id"], id);
    assert_eq!(out.notes, Vec::<String>::new(), "nothing differs");

    // A string id is another request than the same digits as a number.
    let f = filter(&["read"]);
    ask_for_listing(&f, &json!("7"));
    let untouched = listing(&json!(7), &["look", "save"]);
    assert_eq!(
        f.server_line(&untouched).line,
        untouched,
        "id 7 was never asked"
    );
    let out = f.server_line(&listing(&json!("7"), &["look", "save"]));
    assert_eq!(names(&value(&out.line)), ["look"]);
}

/// MR1: only the answer to a listing is rewritten.
#[test]
fn mr1_every_other_line_from_the_server_passes_as_it_came() {
    let f = filter(&["read"]);
    assert!(!f.expects_listing(), "nothing asked yet");
    for line in [
        r#"{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"save"}]}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#,
        "not json at all",
        r#"{"jsonrpc": "2.0",   "id": 4, "result": {"content": []}}"#,
    ] {
        let out = f.server_line(line);
        assert_eq!(out.line, line, "byte for byte");
        assert!(out.notes.is_empty(), "{:?}", out.notes);
    }
    // A request of the server's own with the id of a pending listing is not
    // that listing's answer, and an error answer has no tools to hide.
    ask_for_listing(&f, &json!(5));
    assert!(f.expects_listing(), "one answer outstanding");
    let own = r#"{"jsonrpc":"2.0","id":5,"method":"roots/list"}"#;
    assert_eq!(f.server_line(own).line, own);
    assert!(f.expects_listing(), "still outstanding");
    let error = r#"{"jsonrpc":"2.0","id":5,"error":{"code":-32603,"message":"x"}}"#;
    assert_eq!(f.server_line(error).line, error);
    assert!(!f.expects_listing(), "the error settled it");
}

/// MR2.
#[test]
fn mr2_a_call_that_is_not_granted_is_answered_here_and_a_granted_one_passes() {
    let f = filter(&["read"]);
    let call = |id: Value, name: &str| {
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
               "params": {"name": name, "arguments": {"x": 1}}})
        .to_string()
    };
    let FromClient::Forward(line) = f.client_line(&call(json!(1), "look")) else {
        panic!("a granted call passes");
    };
    assert_eq!(value(&line), value(&call(json!(1), "look")));

    for (name, why) in [
        ("save", "it is in the group `write`"),
        ("format_disk", "it is in no group"),
    ] {
        let FromClient::Reply(line) = f.client_line(&call(json!("a"), name)) else {
            panic!("{name} is answered by the filter");
        };
        let answer = value(&line);
        assert_eq!(answer["id"], "a");
        assert_eq!(answer["result"]["isError"], true);
        let text = answer["result"]["content"][0]["text"]
            .as_str()
            .expect("text");
        assert!(
            text.contains(&format!("`{name}`")) && text.contains(why) && text.contains("read"),
            "{text}"
        );
    }
    // No tool name at all is refused, not passed for the server to guess at.
    let nameless = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{}}"#;
    assert!(matches!(f.client_line(nameless), FromClient::Reply(_)));
    let number = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":5}}"#;
    assert!(matches!(f.client_line(number), FromClient::Reply(_)));
    // A refused call that asks for no answer gets none and goes nowhere.
    let silent = r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"save"}}"#;
    assert_eq!(f.client_line(silent), FromClient::Drop);
}

/// MR3.
#[test]
fn mr3_the_server_gets_what_the_filter_judged_never_the_clients_bytes() {
    let f = filter(&["read"]);
    // Two `name` keys: the filter reads the last, and so must the server.
    let twice =
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"save","name":"look"}}"#;
    let FromClient::Forward(line) = f.client_line(twice) else {
        panic!("the last name is granted");
    };
    assert_eq!(line.matches("\"name\"").count(), 1, "{line}");
    assert!(line.contains(r#""name":"look""#), "{line}");
    let twice =
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"look","name":"save"}}"#;
    assert!(
        matches!(f.client_line(twice), FromClient::Reply(_)),
        "the last name is not granted"
    );
    // Two `method` keys likewise.
    let hidden = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","method":"ping","params":{"name":"save"}}"#;
    let FromClient::Forward(line) = f.client_line(hidden) else {
        panic!("a ping passes");
    };
    assert!(!line.contains("tools/call"), "{line}");
    // A passed line is one line.
    let spaced = "{\"jsonrpc\":\"2.0\",\n \"id\":1,\t\"method\":\"ping\"}";
    let FromClient::Forward(line) = f.client_line(spaced) else {
        panic!("a ping passes");
    };
    assert!(!line.contains('\n'), "{line:?}");

    for (line, code) in [
        ("{not json", PARSE_ERROR),
        ("", PARSE_ERROR),
        (
            r#"[{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"save"}}]"#,
            INVALID_REQUEST,
        ),
        ("7", INVALID_REQUEST),
    ] {
        let FromClient::Reply(answer) = f.client_line(line) else {
            panic!("{line:?} is answered, not passed");
        };
        let answer = value(&answer);
        assert_eq!(answer["error"]["code"], code, "{line:?}");
        assert!(answer["id"].is_null(), "{line:?}");
    }
}

/// MR4: the file and the grants.
#[test]
fn mr4_a_bad_groups_file_or_grant_is_refused() {
    let parse = |text: &str| format!("{:#}", Groups::parse(text).expect_err(text));
    for (from, to, want) in [
        ("[group.read]", "[group.read]\nnote = 1", "unknown field"),
        (
            "stratum-tool-groups/1",
            "stratum-tool-groups/2",
            "this build reads",
        ),
        ("[group.read]", "[group.Read]", "not [a-z0-9]"),
        ("\"look\"", "\"lo ok\"", "not a plain tool name"),
        ("\"look\"", "\"\"", "not a plain tool name"),
        (
            "\"save\"",
            "\"look\"",
            "in group `read` and in group `write`",
        ),
        ("schema", "shcema", "unknown field"),
    ] {
        let text = GROUPS.replacen(from, to, 1);
        assert_ne!(text, GROUPS, "case {from} did not change the text");
        let e = parse(&text);
        assert!(e.contains(want), "{from} -> {e}");
    }
    let groups = Groups::parse(GROUPS).expect("groups");
    let e = format!(
        "{:#}",
        groups.grant(&["raed".to_owned()]).expect_err("a typo")
    );
    assert!(
        e.contains("`--grant raed`") && e.contains("read, write"),
        "{e}"
    );
    assert!(
        groups
            .grant(&["read".to_owned(), "read".to_owned()])
            .is_ok(),
        "naming a group twice is harmless"
    );
}

/// MR5.
#[test]
fn mr5_a_tool_in_no_group_and_a_listed_tool_not_offered_are_both_named() {
    let f = filter(&["read", "write"]);
    ask_for_listing(&f, &json!(1));
    let out = f.server_line(&listing(&json!(1), &["look", "save", "brand_new"]));
    assert_eq!(
        names(&value(&out.line)),
        ["look", "save"],
        "the new one is hidden"
    );
    assert_eq!(out.notes.len(), 2, "{:?}", out.notes);
    assert!(
        out.notes[0].contains("no group names") && out.notes[0].contains("brand_new"),
        "{:?}",
        out.notes
    );
    assert!(
        out.notes[1].contains("does not offer") && out.notes[1].contains("list"),
        "{:?}",
        out.notes
    );

    // A page of a longer listing says nothing about what the server lacks.
    let paged = |id: u64, cursor: Option<&str>, next: Option<&str>| {
        let f = filter(&["read"]);
        let mut ask = json!({"jsonrpc": "2.0", "id": id, "method": "tools/list"});
        if let Some(c) = cursor {
            ask["params"] = json!({"cursor": c});
        }
        assert!(matches!(
            f.client_line(&ask.to_string()),
            FromClient::Forward(_)
        ));
        let mut answer = value(&listing(&json!(id), &["look"]));
        if let Some(n) = next {
            answer["result"]["nextCursor"] = json!(n);
        }
        f.server_line(&answer.to_string()).notes
    };
    assert!(paged(1, None, Some("more")).is_empty(), "a first page");
    assert!(paged(2, Some("more"), None).is_empty(), "a last page");
    assert_eq!(paged(3, None, None).len(), 1, "a whole listing");
}

/// MR6: no grant, no tool.
#[test]
fn mr6_with_no_group_granted_every_tool_is_hidden_and_every_call_refused() {
    let f = filter(&[]);
    ask_for_listing(&f, &json!(1));
    let out = f.server_line(&listing(&json!(1), &["look", "list", "save"]));
    assert!(
        names(&value(&out.line)).is_empty(),
        "no tool passes: {}",
        out.line
    );
    let call = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"look"}}"#;
    let FromClient::Reply(answer) = f.client_line(call) else {
        panic!("refused");
    };
    assert!(answer.contains("grants none"), "{answer}");
}

/// MR7: the groups file the workhorse image ships for meta's server.
#[test]
fn mr7_the_shipped_meta_groups_grant_nothing_that_writes_or_runs_under_read() {
    const SHIPPED: &str = include_str!("../../../../deploy/workhorse/meta-tools.toml");
    let groups = Groups::parse(SHIPPED).expect("the shipped file");
    let listed = groups.listed();
    assert_eq!(listed.len(), 26, "the 26 tools the trial counted");
    assert!(
        listed.keys().all(|t| t.starts_with("meta_")),
        "every tool is one of meta's"
    );
    assert_eq!(
        groups.groups.keys().map(String::as_str).collect::<Vec<_>>(),
        ["build", "commit", "exec", "push", "read", "sync"]
    );
    let read = &groups.groups["read"];
    assert_eq!(read.len(), 14, "{read:?}");
    // Every tool that stages, commits, checks out, fetches, pulls, pushes,
    // builds, tests, cleans or runs a caller's command, with its group.
    // `read` is the rest, so none of these is in it.
    let outside_read = [
        ("meta_git_fetch", "sync"),
        ("meta_git_pull", "sync"),
        ("meta_git_add", "commit"),
        ("meta_git_checkout", "commit"),
        ("meta_git_commit", "commit"),
        ("meta_git_multi_commit", "commit"),
        ("meta_git_push", "push"),
        ("meta_build", "build"),
        ("meta_clean", "build"),
        ("meta_run_tests", "build"),
        ("meta_batch_execute", "exec"),
        ("meta_exec", "exec"),
    ];
    for (tool, group) in outside_read {
        assert_eq!(listed[tool], group, "{tool}");
        assert!(!read.contains(tool), "`read` holds {tool}");
    }
    assert_eq!(
        read.len() + outside_read.len(),
        listed.len(),
        "every tool is in `read` or named above"
    );
    let grant = groups.grant(&["read".to_owned()]).expect("grant");
    assert_eq!(grant.allowed_count(), 14);
    assert!(grant.allows("meta_git_status") && !grant.allows("meta_git_push"));
}
