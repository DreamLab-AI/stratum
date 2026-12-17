use std::fs;
use std::path::PathBuf;

use serde_json::json;

use super::*;
use crate::build::{self, Broken};
use crate::catalogue::{Action, Entry};
use crate::member::{self, Stores};

const ADDED: &str = "2026-12-08T10:00:00Z";
const NOTES: &str = "---\nname: notes\ndescription: take meeting notes\nrequires_tools: []\nrequires_credentials: []\n---\n# Notes\n";

struct Node {
    _tmp: tempfile::TempDir,
    reviewed: PathBuf,
    member: PathBuf,
    sidecars: PathBuf,
    work: PathBuf,
}

impl Node {
    fn add(&self, name: &str, skill_md: &str) {
        let dir = self.work.join(name);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(dir.join("SKILL.md"), skill_md).expect("write");
        member::add(
            &Stores {
                reviewed: &self.reviewed,
                member: &self.member,
            },
            &dir,
            None,
            ADDED,
            member::Limits::default(),
        )
        .expect("add");
    }

    fn server(&self, member: Option<&Path>) -> Server {
        Server::open(
            &self.reviewed,
            member,
            &self.sidecars,
            &self.sidecars,
            None,
            None,
        )
        .expect("open")
    }
}

/// A reviewed store carrying `alpha`; no member store yet.
fn node() -> Node {
    let tmp = tempfile::tempdir().expect("tempdir");
    let src = tmp.path().join("src");
    fs::create_dir_all(src.join("alpha")).expect("mkdir");
    fs::write(
        src.join("alpha/SKILL.md"),
        "---\nname: alpha\ndescription: draw wardley maps\n---\n# Alpha\n",
    )
    .expect("write");
    let reviewed = tmp.path().join("reviewed");
    let entry = Entry {
        name: "alpha".into(),
        action: Action::Keep,
        merge_into: String::new(),
        class: "prompt".into(),
        tier0: true,
        commands: vec![],
        sidecars: vec![],
        mcp: vec![],
        credentials: vec![],
        egress_hosts: vec![],
        rewrites: vec![],
    };
    build::build(&src, &[entry], &reviewed, Broken::Stop, None, None).expect("build");
    Node {
        reviewed,
        member: tmp.path().join("member"),
        sidecars: tmp.path().join("sidecars"),
        work: tmp.path().join("work"),
        _tmp: tmp,
    }
}

#[test]
fn without_a_member_store_reviewed_skills_are_served_as_before() {
    let n = node();
    let mut s = n.server(None);
    let stored = fs::read_to_string(n.reviewed.join("alpha/SKILL.md")).expect("read");
    let digest = s.corpus.docs[0].entry.digest.clone();
    assert_eq!(
        s.load("alpha", None).expect("load"),
        format!(
            "<!-- skill alpha · {digest} · node:alpha · /run/skills/alpha/SKILL.md -->\n{stored}"
        ),
        "the stamp and text are unchanged, with no notice"
    );
    let found = s.search("wardley", 8, Listing::AvailableOnly);
    let score = found["results"][0]["score"].clone();
    assert_eq!(
        found,
        json!({"query": "wardley", "results": [{
            "name": "alpha", "score": score, "available": true, "missing": [],
            "description": "draw wardley maps", "load": "skills_load(name=\"alpha\")",
            "origin": "reviewed",
        }]})
    );
    assert_eq!(
        s.list(Listing::All),
        json!({"skills": [{
            "name": "alpha", "tier0": true, "available": true, "missing": [], "origin": "reviewed",
        }]})
    );
}

#[test]
fn an_empty_member_store_serves_the_same_as_none() {
    let n = node();
    let mut with = n.server(Some(&n.member));
    let mut without = n.server(None);
    assert_eq!(with.list(Listing::All), without.list(Listing::All));
    assert_eq!(
        with.search("wardley", 8, Listing::All),
        without.search("wardley", 8, Listing::All)
    );
    assert_eq!(with.load("alpha", None), without.load("alpha", None));
}

/// A workspace image carries the variable's consumer whether or not the
/// node mounts a member store, so a path that names nothing, an empty
/// directory or something that is not a directory must each serve exactly
/// the reviewed skills.
#[test]
fn a_member_store_path_that_is_missing_empty_or_not_a_directory_serves_as_none() {
    let n = node();
    let mut without = n.server(None);
    let want = (
        without.list(Listing::All),
        without.search("wardley", 8, Listing::All),
        without.load("alpha", None),
    );
    let missing = n.member.join("never/made");
    assert!(!missing.exists());
    let empty = n.work.join("empty-store");
    fs::create_dir_all(&empty).expect("mkdir");
    let file = n.work.join("a-file");
    fs::write(&file, b"not a store").expect("write");
    for (what, path) in [("missing", &missing), ("empty", &empty), ("a file", &file)] {
        let mut with = n.server(Some(path));
        let got = (
            with.list(Listing::All),
            with.search("wardley", 8, Listing::All),
            with.load("alpha", None),
        );
        assert_eq!(got, want, "{what}");
        with.cache = None; // and after the next recompute
        assert_eq!(with.list(Listing::All), want.0, "{what}, recomputed");
    }
    assert!(!missing.exists(), "serving never creates the store");
}

#[test]
fn member_skills_are_found_marked_and_loaded_with_a_notice() {
    let n = node();
    n.add("notes", NOTES);
    let mut s = n.server(Some(&n.member));
    let found = s.search("meeting notes", 8, Listing::AvailableOnly);
    assert_eq!(found["results"][0]["name"], "notes");
    assert_eq!(found["results"][0]["origin"], "member");
    assert_eq!(found["results"][0]["added"], ADDED);
    let listed = s.list(Listing::All);
    assert_eq!(
        listed["skills"],
        json!([
            {"name": "alpha", "tier0": true, "available": true, "missing": [], "origin": "reviewed"},
            {"name": "notes", "tier0": false, "available": true, "missing": [], "origin": "member", "added": ADDED},
        ])
    );
    let text = s.load("notes", None).expect("load");
    let mut lines = text.lines();
    let notice = lines.next().expect("a first line");
    assert!(
        notice.contains("member-made") && notice.contains("not reviewed"),
        "notice: {notice}"
    );
    let stamp = lines.next().expect("a second line");
    assert!(
        stamp.starts_with("<!-- skill notes · sha256:"),
        "stamp: {stamp}"
    );
    assert!(stamp.contains("member:notes"), "stamp: {stamp}");
    assert!(
        stamp.contains(&n.member.join("notes/SKILL.md").display().to_string()),
        "the stamp names where the file really is: {stamp}"
    );
    assert!(text.ends_with("# Notes\n"));
}

#[test]
fn a_running_server_picks_up_added_and_removed_skills_on_its_next_recompute() {
    let n = node();
    let mut s = n.server(Some(&n.member));
    assert_eq!(s.search("meeting", 8, Listing::All)["results"], json!([]));
    n.add("notes", NOTES);
    assert_eq!(
        s.search("meeting", 8, Listing::All)["results"],
        json!([]),
        "not before the recompute is due"
    );
    s.cache = None; // the 30 seconds have passed
    assert_eq!(
        s.search("meeting", 8, Listing::All)["results"][0]["name"],
        "notes"
    );
    s.load("notes", None).expect("loadable without a restart");
    member::remove(&n.member, "notes").expect("remove");
    s.cache = None;
    assert_eq!(s.search("meeting", 8, Listing::All)["results"], json!([]));
    assert!(s.load("notes", None).is_err());
}

#[test]
fn a_member_skill_named_like_a_reviewed_one_is_hidden_and_the_clash_is_shown() {
    let n = node();
    n.add("notes", NOTES);
    // `add` refuses the name, so write the clash into the index by hand, as
    // a member with write access to the store could.
    let path = n.member.join("index.json");
    let text = fs::read_to_string(&path)
        .expect("read")
        .replace("\"notes\"", "\"alpha\"");
    fs::write(&path, text).expect("write");
    let mut s = n.server(Some(&n.member));
    let listed = s.list(Listing::All);
    assert_eq!(listed["skills"].as_array().expect("array").len(), 1);
    assert_eq!(listed["skills"][0]["origin"], "reviewed");
    let clashes = listed["clashes"].as_array().expect("clashes are listed");
    assert_eq!(clashes.len(), 1);
    assert!(clashes[0].as_str().expect("text").contains("alpha"));
    assert!(s.search("wardley", 8, Listing::All)["clashes"].is_array());
    let loaded = s.load("alpha", None).expect("load");
    assert!(
        loaded.starts_with("<!-- skill alpha"),
        "the reviewed text: {loaded}"
    );
}

/// S11. `skills_list` says what the member store holds; a search does not
/// carry it, and without a member store neither does the list (pinned by
/// the three "serves as none" tests above).
#[test]
fn s11_skills_list_says_what_the_member_store_holds_and_follows_it() {
    let n = node();
    let mut s = n.server(Some(&n.member));
    assert!(
        s.list(Listing::All).get("member_store").is_none(),
        "no store yet"
    );
    n.add("notes", NOTES);
    s.cache = None; // the 30 seconds have passed
    let usage = member::usage(&n.member).expect("usage");
    assert_eq!(usage.skills, 1);
    assert!(usage.bytes > 0);
    assert_eq!(
        s.list(Listing::All)["member_store"],
        json!({"skills": 1, "bytes": usage.bytes})
    );
    assert!(s
        .search("meeting", 8, Listing::All)
        .get("member_store")
        .is_none());
    member::remove(&n.member, "notes").expect("remove");
    s.cache = None;
    assert_eq!(
        s.list(Listing::All)["member_store"],
        json!({"skills": 0, "bytes": 0})
    );
}

#[test]
fn discovery_and_check_honour_a_bound_profiles_resident_requirements() {
    use std::os::unix::net::UnixListener;

    let n = node();
    let index = n.reviewed.join("index.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&index).expect("read")).expect("index");
    data["skills"][0]["mcp"] = json!(["perplexity"]);
    fs::write(index, data.to_string()).expect("skill needs resident");
    fs::write(
        n.reviewed.join("profile.toml"),
        concat!(
            include_str!("../../../../deploy/workhorse/profile.toml"),
            "\n",
            include_str!("../../../../deploy/examples/perplexity.profile.inc.toml")
        ),
    )
    .expect("profile");
    let registry = n.reviewed.join("mcp.json");
    fs::write(&registry, r#"{"mcpServers":{}}"#).expect("registry");
    let check = || {
        crate::check::check(
            &crate::check::Stores {
                reviewed: &n.reviewed,
                member: None,
            },
            &n.sidecars,
            &n.sidecars,
            &registry,
            None,
        )
        .expect("check")
    };
    let mut s = n.server(None);
    fs::create_dir_all(&n.sidecars).expect("sidecars");
    let listener = UnixListener::bind(n.sidecars.join("stratum-hub-9720.sock")).expect("bind");
    let responder = crate::hub::tests::respond(listener, 2);
    assert!(
        check().skills[0].available,
        "profile route missing from registry"
    );
    assert!(s.load("alpha", None).is_ok(), "healthy route unavailable");
    responder.join().expect("respond");
    let result = check();
    assert!(!result.skills[0].available, "disconnected route offered");
    assert!(
        result.mcp["perplexity"].detail.contains("hub health"),
        "hub status lost"
    );
    s.cache = None;
    assert!(
        s.load("alpha", None).is_err(),
        "load allowed after withdrawal"
    );
    assert_eq!(s.list(Listing::AvailableOnly)["skills"], json!([]));
}

#[test]
fn workspace_tools_need_their_command_and_all_profile_sockets() {
    let n = node();
    let index = n.reviewed.join("index.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&index).expect("read")).expect("index");
    data["skills"][0]["mcp"] = json!(["local-tool"]);
    fs::write(index, data.to_string()).expect("index");
    let registry = n.reviewed.join("mcp.json");
    fs::write(&registry, r#"{"mcpServers":{}}"#).expect("registry");
    for (cmd, extra, available) in [
        ("sh", "", true),
        ("absent-test-tool-091", "", false),
        ("sh", r#", "socket:/run/stratum-missing-test.sock""#, false),
    ] {
        fs::write(
            n.reviewed.join("profile.toml"),
            format!(
                r#"schema="stratum-profile/1"
[[feature]]
name="sample"
requires=["command:{cmd}"{extra}]
[feature.mcp.local-tool]
command="{cmd}"
"#
            ),
        )
        .expect("profile");
        let report = crate::check::check(
            &crate::check::Stores {
                reviewed: &n.reviewed,
                member: None,
            },
            &n.sidecars,
            &n.sidecars,
            &registry,
            None,
        )
        .expect("report");
        assert_eq!(report.skills[0].available, available);
        assert_eq!(n.server(None).load("alpha", None).is_ok(), available);
    }
}

#[test]
fn loading_a_pod_skill_rechecks_live_tools_without_waiting_for_the_listing_cache() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    let node = node();
    let mut server = node.server(None);
    let id = "ab".repeat(16);
    server.corpus.docs[0]
        .entry
        .mcp
        .push(format!("pod-{id}/echo"));
    let available = |s: &mut Server| s.list(Listing::All)["skills"][0]["available"].clone();
    assert_eq!(available(&mut server), false);
    let cached = server.cache.as_ref().unwrap().0;
    fs::create_dir_all(&node.sidecars).unwrap();
    let listener = UnixListener::bind(node.sidecars.join(format!("pod-{id}.sock"))).unwrap();
    listener.set_nonblocking(true).unwrap();
    let probe = |server: &mut Server, tool: &str| {
        std::thread::scope(|scope| {
            let load = scope.spawn(|| server.load("alpha", None));
            let mut peer = loop {
                match listener.accept() {
                    Ok((peer, _)) => break BufReader::new(peer),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(!load.is_finished(), "load used the stale negative result");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(e) => panic!("{e}"),
                }
            };
            peer.get_mut()
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut line = String::new();
            peer.read_line(&mut line).unwrap();
            writeln!(
                peer.get_mut(),
                "{}",
                json!({"id":1,"result":{"serverInfo":{"name":"stratum-app"}}})
            )
            .unwrap();
            peer.read_line(&mut line).unwrap();
            peer.read_line(&mut line).unwrap();
            assert!(line.contains("tools/list"));
            writeln!(
                peer.get_mut(),
                "{}",
                json!({"id":2,"result":{"tools":[{"name":tool}],"_meta":{"installation":id}}})
            )
            .unwrap();
            load.join().unwrap()
        })
    };
    assert!(probe(&mut server, "other")
        .unwrap_err()
        .contains("does not offer echo"));
    assert!(probe(&mut server, "echo").unwrap().contains("# Alpha"));
    assert_eq!(available(&mut server), true);
    assert!(probe(&mut server, "echo_other")
        .unwrap_err()
        .contains("does not offer echo"));
    assert_eq!(available(&mut server), false);
    assert!(probe(&mut server, "echo").is_ok());
    drop(listener);
    assert_eq!(available(&mut server), true);
    let reason = server.load("alpha", Some("SKILL.md")).unwrap_err();
    assert!(reason.contains("no live tools"));
    assert_eq!(available(&mut server), false);
    assert_eq!(server.cache.as_ref().unwrap().0, cached);
}

#[test]
fn purpose_outranks_incidental_mentions_in_a_short_guide() {
    let n = node();
    n.add(
        "notes",
        &format!("{NOTES}Explain handoff. {}", "example ".repeat(200)),
    );
    n.add("minutes", "---\nname: minutes\ndescription: record decisions\nrequires_tools: []\nrequires_credentials: []\n---\nFor notes see meeting notes. Take meeting notes elsewhere.\n");
    let mut s = n.server(Some(&n.member));
    let hits = s.search("meeting notes", 8, Listing::AvailableOnly);
    assert_eq!(hits["results"][0]["name"], "notes");
    assert_eq!(hits["results"][1]["name"], "minutes");
    let body = s.search("handoff", 8, Listing::AvailableOnly);
    assert_eq!(body["results"][0]["name"], "notes");
}

#[test]
fn missing_mcp_route_is_not_assumed_live_and_registry_needs_no_probe() {
    let n = node();
    let registry = n.reviewed.join("test-mcp.json");
    let profile = n.reviewed.join("profile.toml");
    let index = n.reviewed.join("index.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&index).unwrap()).unwrap();
    data["skills"][0]["mcp"] = json!(["consultant-deepseek"]);
    fs::write(index, data.to_string()).unwrap();
    let base = include_str!("../../../../deploy/workhorse/profile.toml");
    fs::write(&profile, base).unwrap();
    let open = || {
        Server::open(
            &n.reviewed,
            None,
            &n.sidecars,
            &n.sidecars,
            None,
            Some(&registry),
        )
    };
    assert!(open().is_err());
    fs::write(&registry, r#"{"mcpServers":{}}"#).unwrap();
    assert!(open().unwrap().load("alpha", None).is_err());
    fs::write(
        &registry,
        r#"{"mcpServers":{"consultant-deepseek":{"command":"unused-test-command"}}}"#,
    )
    .unwrap();
    assert!(open().unwrap().load("alpha", None).is_ok());
    let fragment = include_str!("../../../../deploy/examples/consultant-deepseek.profile.inc.toml");
    fs::write(profile, format!("{base}\n{fragment}")).unwrap();
    assert!(open().unwrap().load("alpha", None).is_err());
    let report = crate::check::check(
        &crate::check::Stores {
            reviewed: &n.reviewed,
            member: None,
        },
        &n.sidecars,
        &n.sidecars,
        &registry,
        None,
    )
    .unwrap();
    assert_eq!(
        report.mcp["consultant-deepseek"].detail,
        "conflicting MCP server definitions"
    );
}
