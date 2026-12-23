use std::collections::BTreeSet;
use std::os::unix::net::UnixListener;

use super::*;
use crate::edit::Desired;

// ---- fixture -----------------------------------------------------------------

const REGISTRY: &str = r#"{"mcpServers":{
  "skills":{"command":"stratum-skills","args":["serve"]},
  "email-gateway":{"type":"http","url":"http://email-mcp-gateway:8765/mcp","headers":{"Authorization":"Bearer x"}},
  "browser-gpu":{"type":"sse","url":"http://browsercontainer:8931/sse"}
}}"#;

const ALPHA_SOCK: &str = "socket:/run/sidecars/alpha.sock";

const TWO_FEATURES: &str = r#"
schema = "stratum-profile/1"

[[feature]]
name = "alpha"
requires = ["socket:/run/sidecars/alpha.sock"]
env = ["STRATUM_TEST_SURELY_UNSET_VARIABLE"]

[feature.mcp.alpha-memory]
command = "/usr/local/bin/alpha-bridge"
args = ["stdio", "--socket", "/run/sidecars/alpha.sock"]

[[feature.instruction]]
text = "Durable memory goes through the alpha tools."

[[feature.hook]]
harness = "claude"
event = "Stop"
command = "/usr/local/bin/alpha-stop"
timeout = 10

[[feature.setting]]
harness = "codex"
key = "notify"
value = ["/usr/local/bin/alpha-notify"]

[[feature.setting]]
harness = "claude"
key = "statusLine"
value = { type = "command", command = "/usr/local/bin/alpha-status" }

[[feature]]
name = "beta"

[feature.mcp.beta-http]
type = "http"
url = "https://beta.example.org/mcp"
headers = { X-Key = "${STRATUM_TEST_SURELY_UNSET_BETA_KEY}" }

[[feature.instruction]]
harness = "codex"
text = "Beta is for codex only."

[[feature.hook]]
harness = "claude"
event = "PreToolUse"
matcher = "Bash"
command = "/usr/local/bin/beta-guard"

[[feature.setting]]
harness = "antigravity"
key = "ui.theme"
value = "dark"

[[feature.setting]]
harness = "opencode"
key = "theme"
value = "beta"
"#;

/// The owner's own files, present before the first projection.
const OWNER_FILES: [(&str, &str); 7] = [
    (
        ".claude.json",
        r#"{"mcpServers":{"mine":{"command":"theirs"}},"numStartups":3}"#,
    ),
    (
        ".claude/settings.json",
        r#"{"model":"theirs","hooks":{"Stop":[{"hooks":[{"type":"command","command":"theirs-stop"}]}]}}"#,
    ),
    (
        ".codex/config.toml",
        "model = \"theirs\"\n\n[mcp_servers.mine]\ncommand = \"theirs\"\n",
    ),
    (
        ".gemini/settings.json",
        r#"{"mcpServers":{"mine":{"command":"theirs"}},"ui":{"hideBanner":true}}"#,
    ),
    (
        ".gemini/config/mcp_config.json",
        r#"{"mcpServers":{"mine":{"command":"theirs","disabled":false}}}"#,
    ),
    (
        ".config/opencode/opencode.json",
        r#"{"mcp":{"servers":{"mine":{"type":"local","command":["theirs"]}}},"autoupdate":true}"#,
    ),
    (".claude/CLAUDE.md", "# Mine\n\nMy own notes."),
];

/// Everything the projector can write, in a fixed order.
const WRITTEN: [&str; 10] = [
    ".claude.json",
    ".mcp.json",
    ".claude/settings.json",
    ".codex/config.toml",
    ".gemini/settings.json",
    ".gemini/config/mcp_config.json",
    ".config/opencode/opencode.json",
    ".claude/CLAUDE.md",
    ".codex/AGENTS.md",
    "ledger.json",
];

struct Fx {
    dir: tempfile::TempDir,
    home: PathBuf,
    /// The member store handed to the projector, when a test configures one.
    member: Option<PathBuf>,
}

impl Fx {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        fs::create_dir_all(&home).expect("home");
        fs::write(dir.path().join("registry.json"), REGISTRY).expect("registry");
        fs::create_dir_all(dir.path().join("store")).expect("store");
        fs::write(
            dir.path().join("store/index.json"),
            r#"{"version":1,"skills":[]}"#,
        )
        .expect("index");
        Self {
            dir,
            home,
            member: None,
        }
    }

    fn seeded() -> Self {
        let fx = Self::new();
        for (rel, text) in OWNER_FILES {
            fx.put(rel, text);
        }
        fx
    }

    fn path(&self, rel: &str) -> PathBuf {
        if rel == "ledger.json" {
            self.dir.path().join("ledger.json")
        } else {
            self.home.join(rel)
        }
    }

    fn put(&self, rel: &str, text: &str) {
        let p = self.path(rel);
        fs::create_dir_all(p.parent().expect("parent")).expect("dirs");
        fs::write(p, text).expect("put");
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.path(rel)).unwrap_or_default()
    }

    fn json(&self, rel: &str) -> Value {
        serde_json::from_str(&self.read(rel)).expect("json")
    }

    fn snapshot(&self) -> Vec<(String, String)> {
        WRITTEN
            .iter()
            .map(|r| ((*r).to_owned(), self.read(r)))
            .collect()
    }

    fn run_with(&self, profile: Option<&str>, reach: Reach<'_>) -> Result<Outcome> {
        let profile_path = self.dir.path().join("profile.toml");
        if let Some(text) = profile {
            fs::write(&profile_path, text).expect("profile");
        }
        let report = self.dir.path().join("report.json");
        project(&Inputs {
            paths: &Paths {
                home: &self.home,
                registry: &self.dir.path().join("registry.json"),
                profile: profile.map(|_| profile_path.as_path()),
                store: &self.dir.path().join("store"),
                member_store: self.member.as_deref(),
                ledger: &self.dir.path().join("ledger.json"),
                report: Some(&report),
            },
            usable: &|skill| !skill.commands.iter().any(|c| c == "absent-tool"),
            reach,
            // Every hook program is there unless its name says otherwise, so
            // that no result depends on what this machine has installed.
            runnable: &|program| !program.contains("absent"),
        })
    }

    /// Runs with exactly the named requirements answering.
    fn run(&self, profile: Option<&str>, up: &[&str]) -> Outcome {
        let up: BTreeSet<String> = up.iter().map(|s| (*s).to_owned()).collect();
        let reach = move |r: &Requirement| {
            if up.contains(&r.to_string()) {
                Ok(())
            } else {
                Err("no answer".to_owned())
            }
        };
        self.run_with(profile, &reach).expect("project")
    }

    fn report(&self) -> Value {
        serde_json::from_str(
            &fs::read_to_string(self.dir.path().join("report.json")).expect("report"),
        )
        .expect("report json")
    }
}

fn assert_golden(name: &str, actual: &str) {
    let path = format!("{}/testdata/golden/{name}", env!("CARGO_MANIFEST_DIR"));
    if std::env::var_os("STRATUM_BLESS").is_some() {
        fs::write(&path, actual).expect("bless");
    }
    let want = fs::read_to_string(&path).unwrap_or_else(|_| panic!("golden {path} is missing"));
    assert_eq!(actual, want, "golden {name}");
}

// ---- golden files and idempotence ------------------------------------------------

#[test]
fn every_harness_file_matches_its_golden_and_a_second_run_changes_nothing() {
    let fx = Fx::seeded();
    let out = fx.run(Some(TWO_FEATURES), &[ALPHA_SOCK]);
    assert!(
        out.report.clashes.is_empty() && out.report.refused.is_empty(),
        "{:?}",
        out.report
    );
    for (rel, golden) in [
        (".claude.json", "claude.json"),
        (".mcp.json", "mcp.json"),
        (".claude/settings.json", "claude-settings.json"),
        (".codex/config.toml", "codex.toml"),
        (".gemini/settings.json", "gemini.json"),
        (".gemini/config/mcp_config.json", "gemini-mcp-config.json"),
        (".config/opencode/opencode.json", "opencode.json"),
        (".claude/CLAUDE.md", "CLAUDE.md"),
        (".codex/AGENTS.md", "AGENTS.md"),
        ("ledger.json", "ledger.json"),
    ] {
        assert_golden(golden, &fx.read(rel));
    }
    assert_golden("report.json", &fx.read("../report.json"));
    let first = fx.snapshot();
    let report = fx.read("../report.json");
    fx.run(Some(TWO_FEATURES), &[ALPHA_SOCK]);
    assert_eq!(
        fx.snapshot(),
        first,
        "a second run is byte-identical, ledger included"
    );
    assert_eq!(fx.read("../report.json"), report);
    // And a third, for a run that began from the second's state.
    fx.run(Some(TWO_FEATURES), &[ALPHA_SOCK]);
    assert_eq!(fx.snapshot(), first);
}

#[test]
fn the_owners_entries_survive_untouched_in_every_file() {
    let fx = Fx::seeded();
    fx.run(Some(TWO_FEATURES), &[ALPHA_SOCK]);
    assert_eq!(fx.json(".claude.json")["numStartups"], 3);
    assert_eq!(
        fx.json(".claude.json")["mcpServers"]["mine"]["command"],
        "theirs"
    );
    let settings = fx.json(".claude/settings.json");
    assert_eq!(settings["model"], "theirs");
    assert_eq!(
        settings["hooks"]["Stop"][0],
        serde_json::from_str::<Value>(r#"{"hooks":[{"type":"command","command":"theirs-stop"}]}"#)
            .expect("json"),
        "the owner's hook is first and unchanged"
    );
    assert_eq!(settings["hooks"]["Stop"].as_array().map(Vec::len), Some(2));
    assert_eq!(fx.json(".gemini/settings.json")["ui"]["hideBanner"], true);
    assert_eq!(fx.json(".gemini/settings.json")["ui"]["theme"], "dark");
    assert!(fx
        .read(".codex/config.toml")
        .starts_with("model = \"theirs\""));
    assert!(fx
        .read(".claude/CLAUDE.md")
        .starts_with("# Mine\n\nMy own notes."));
}

// ---- removal ------------------------------------------------------------------------

const ALPHA_ONLY: &str = r#"
schema = "stratum-profile/1"

[[feature]]
name = "alpha"
requires = ["socket:/run/sidecars/alpha.sock"]

[feature.mcp.alpha-memory]
command = "/usr/local/bin/alpha-bridge"
args = ["stdio", "--socket", "/run/sidecars/alpha.sock"]

[[feature.instruction]]
text = "Durable memory goes through the alpha tools."

[[feature.hook]]
harness = "claude"
event = "Stop"
command = "/usr/local/bin/alpha-stop"
timeout = 10

[[feature.setting]]
harness = "codex"
key = "notify"
value = ["/usr/local/bin/alpha-notify"]

[[feature.setting]]
harness = "claude"
key = "statusLine"
value = { type = "command", command = "/usr/local/bin/alpha-status" }
"#;

#[test]
fn removing_a_feature_removes_exactly_its_entries() {
    let fx = Fx::seeded();
    fx.run(Some(TWO_FEATURES), &[ALPHA_SOCK]);
    let both = fx.snapshot();
    fx.run(Some(ALPHA_ONLY), &[ALPHA_SOCK]);
    // The result is what a fresh workspace with only alpha would hold, the
    // ledger included.
    let fresh = Fx::seeded();
    fresh.run(Some(ALPHA_ONLY), &[ALPHA_SOCK]);
    for ((rel, got), (_, want)) in fx.snapshot().iter().zip(fresh.snapshot()) {
        // The ledger too: the same files and the same record of them.
        if rel == ".gemini/settings.json" {
            // A fresh workspace never touches this file (nothing to write
            // into it), so it keeps the owner's layout; the other was edited
            // and rewritten. The same content.
            let parse = |t: &str| serde_json::from_str::<Value>(t).expect("json");
            assert_eq!(parse(got), parse(&want), "{rel}");
        } else {
            assert_eq!(got, &want, "{rel}");
        }
    }
    // Beta's marks are gone; alpha's and the owner's are not.
    let ours = fx.read(".claude/settings.json");
    assert!(
        !ours.contains("beta-guard") && ours.contains("alpha-stop") && ours.contains("theirs-stop")
    );
    assert!(!fx
        .read(".codex/AGENTS.md")
        .contains("Beta is for codex only"));
    assert!(fx.read(".codex/AGENTS.md").contains("stratum:skills:begin"));
    assert!(fx.json(".gemini/settings.json")["ui"]
        .get("theme")
        .is_none());
    assert_eq!(fx.json(".gemini/settings.json")["ui"]["hideBanner"], true);
    assert_eq!(
        fx.json(".config/opencode/opencode.json")["autoupdate"],
        true
    );
    assert!(fx
        .json(".config/opencode/opencode.json")
        .get("theme")
        .is_none());
    assert!(!fx.read(".claude.json").contains("beta-http"));
    assert_ne!(both, fx.snapshot());
    // Dropping the profile altogether leaves the owner's files as they began.
    fx.run(None, &[]);
    let bare = Fx::seeded();
    bare.run(None, &[]);
    // JSON the projector has rewritten comes back with sorted keys and
    // indentation, so compare it as values; everything else as bytes.
    for ((rel, got), (_, want)) in fx.snapshot().iter().zip(bare.snapshot()) {
        if rel == "ledger.json" {
            assert_eq!(got, &want, "the ledger after the profile is dropped");
        } else if std::path::Path::new(rel)
            .extension()
            .is_some_and(|e| e == "json")
        {
            let got: Value = serde_json::from_str(got).expect("json");
            let want: Value = serde_json::from_str(&want).expect("json");
            assert_eq!(got, want, "{rel} after the profile is dropped");
        } else {
            assert_eq!(got, &want, "{rel} after the profile is dropped");
        }
    }
}

#[test]
fn a_file_the_projector_made_goes_when_nothing_of_the_owners_is_in_it() {
    let fx = Fx::new();
    fx.run(Some(ALPHA_ONLY), &[ALPHA_SOCK]);
    assert!(fx.path(".claude/settings.json").exists());
    fx.run(None, &[]);
    assert!(!fx.path(".claude/settings.json").exists());
    // But an owner's file stays, however empty the projector leaves it.
    let owned = Fx::new();
    owned.put(".claude/settings.json", "{}");
    owned.run(Some(ALPHA_ONLY), &[ALPHA_SOCK]);
    owned.run(None, &[]);
    assert!(owned.path(".claude/settings.json").exists());
}

// ---- single slots -----------------------------------------------------------------------

fn clash_profile(resolve: &str) -> String {
    format!(
        r#"
schema = "stratum-profile/1"

[[feature]]
name = "alpha"

[feature.mcp.alpha-mcp]
command = "/bin/a"

[[feature.setting]]
harness = "codex"
key = "notify"
value = ["/bin/alpha-notify", "--a"]

[[feature.setting]]
harness = "claude"
key = "permissions.allow"
value = ["Read(a)"]

[[feature]]
name = "beta"

[[feature.setting]]
harness = "codex"
key = "notify"
value = ["/bin/beta-notify"]

[[feature.setting]]
harness = "claude"
key = "permissions.allow"
value = ["Read(b)"]
{resolve}"#
    )
}

#[test]
fn an_unresolved_clash_names_both_features_and_writes_nothing_for_the_slot() {
    let fx = Fx::seeded();
    let out = fx.run(Some(&clash_profile("")), &[]);
    let messages: Vec<String> = out.report.clashes.iter().map(ToString::to_string).collect();
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(messages
        .iter()
        .any(|m| m.contains("codex:notify") && m.contains("`alpha` and `beta`")));
    assert!(!fx.read(".codex/config.toml").contains("notify"));
    assert!(fx
        .json(".claude/settings.json")
        .get("permissions")
        .is_none());
    // Everything not in the clash is still projected.
    assert!(fx.read(".codex/config.toml").contains("alpha-mcp"));
    assert_eq!(fx.report()["clashes"].as_array().map(Vec::len), Some(2));
}

#[test]
fn a_clash_removes_what_the_slot_held_before() {
    let fx = Fx::seeded();
    let resolved = clash_profile(
        "\n[[resolve]]\nharness = \"codex\"\nkey = \"notify\"\nowner = \"alpha\"\n\n[[resolve]]\nharness = \"claude\"\nkey = \"permissions.allow\"\nowner = \"alpha\"\n",
    );
    fx.run(Some(&resolved), &[]);
    assert!(fx.read(".codex/config.toml").contains("alpha-notify"));
    fx.run(Some(&clash_profile("")), &[]);
    assert!(!fx.read(".codex/config.toml").contains("notify"));
}

#[test]
fn a_resolved_slot_takes_the_owners_value_or_the_chain_in_order() {
    let fx = Fx::seeded();
    let owner = clash_profile(
        "\n[[resolve]]\nharness = \"codex\"\nkey = \"notify\"\nowner = \"beta\"\n\n[[resolve]]\nharness = \"claude\"\nkey = \"permissions.allow\"\nchain = [\"beta\", \"alpha\"]\n",
    );
    let out = fx.run(Some(&owner), &[]);
    assert!(out.report.clashes.is_empty(), "{:?}", out.report.clashes);
    let codex: toml_edit::DocumentMut = fx.read(".codex/config.toml").parse().expect("toml");
    assert_eq!(codex["notify"][0].as_str(), Some("/bin/beta-notify"));
    assert_eq!(
        codex["notify"].as_array().map(toml_edit::Array::len),
        Some(1)
    );
    assert_eq!(
        fx.json(".claude/settings.json")["permissions"]["allow"],
        serde_json::json!(["Read(b)", "Read(a)"])
    );
    let before = fx.snapshot();
    fx.run(Some(&owner), &[]);
    assert_eq!(fx.snapshot(), before);
}

#[test]
fn an_omitted_owner_leaves_the_slot_empty_and_says_so() {
    let fx = Fx::seeded();
    let text = clash_profile(
        "\n[[resolve]]\nharness = \"codex\"\nkey = \"notify\"\nowner = \"beta\"\n\n[[resolve]]\nharness = \"claude\"\nkey = \"permissions.allow\"\nowner = \"beta\"\n",
    )
    .replace("name = \"beta\"\n", "name = \"beta\"\nrequires = [\"command:surely-not-a-command-xyz\"]\n");
    let out = fx.run(Some(&text), &[]);
    assert!(
        !fx.read(".codex/config.toml").contains("notify"),
        "alpha does not inherit the slot"
    );
    assert!(out
        .report
        .notes
        .iter()
        .any(|n| n.contains("codex:notify") && n.contains("beta")));
}

// ---- requirements -----------------------------------------------------------------------

#[test]
fn a_feature_whose_service_does_not_answer_is_omitted_whole_and_returns_when_it_does() {
    let fx = Fx::seeded();
    let sock = fx.dir.path().join("alpha.sock");
    // A real value for a variable the omitted feature's server references.
    let secret = "t1-surely-set-secret-9f3a7c";
    std::env::set_var("STRATUM_TEST_T1_SECRET", secret);
    let profile = TWO_FEATURES
        .replace("/run/sidecars/alpha.sock", &sock.display().to_string())
        .replace(
            "[feature.mcp.alpha-memory]\n",
            "[feature.mcp.alpha-memory]\nenv = { TOKEN = \"${STRATUM_TEST_T1_SECRET}\" }\n",
        );
    let reach = |r: &Requirement| crate::reach::probe(&fx.dir.path().join("sidecars"), r);
    let out = fx.run_with(Some(&profile), &reach).expect("project");
    let alpha = out
        .report
        .features
        .iter()
        .find(|f| f.name == "alpha")
        .expect("alpha");
    assert_eq!(alpha.status, Status::Omitted);
    assert!(
        alpha.reasons[0].contains("alpha.sock"),
        "{:?}",
        alpha.reasons
    );
    assert!(alpha
        .env_missing
        .contains(&"STRATUM_TEST_SURELY_UNSET_VARIABLE".to_owned()));
    for rel in WRITTEN {
        let text = fx.read(rel);
        assert!(
            !text.contains("alpha"),
            "{rel} carries something of the omitted feature: {text}"
        );
    }
    assert!(
        fx.read(".codex/AGENTS.md").contains("feature:beta")
            || fx
                .read(".codex/AGENTS.md")
                .contains("Beta is for codex only")
    );
    let report = fx.report();
    assert_eq!(report["features"][1]["name"], "alpha");
    assert_eq!(report["features"][1]["status"], "omitted");
    assert!(report["features"][1]["reasons"][0]
        .as_str()
        .expect("reason")
        .contains("alpha.sock"));
    assert!(out
        .advisories()
        .iter()
        .any(|l| l.contains("feature `alpha` omitted")));
    for rel in WRITTEN {
        assert!(!fx.read(rel).contains(secret), "{rel} holds the value");
    }
    assert!(!fx.read("../report.json").contains(secret));
    assert!(!out.advisories().join("\n").contains(secret));

    let _listener = UnixListener::bind(&sock).expect("bind");
    let out = fx.run_with(Some(&profile), &reach).expect("project");
    assert!(out
        .report
        .features
        .iter()
        .all(|f| f.status == Status::Applied));
    assert!(fx.read(".claude.json").contains("alpha-memory"));
    assert!(fx.read(".claude/settings.json").contains("alpha-stop"));
    // Once applied the value is projected into the server's own entry, which
    // shows the check above could have failed; the report and ledger still
    // hold names only.
    assert!(fx.read(".claude.json").contains(secret));
    assert!(!fx.read("../report.json").contains(secret));
    assert!(!fx.read("ledger.json").contains(secret));
    assert!(!out.advisories().join("\n").contains(secret));
}

#[test]
fn losing_the_service_again_takes_the_feature_away_again() {
    let fx = Fx::seeded();
    fx.run(Some(TWO_FEATURES), &[ALPHA_SOCK]);
    assert!(fx.read(".claude.json").contains("alpha-memory"));
    fx.run(Some(TWO_FEATURES), &[]);
    assert!(!fx.read(".claude.json").contains("alpha-memory"));
    assert!(fx.read(".claude.json").contains("beta-http"));
}

// ---- the owner's things -----------------------------------------------------------------

#[test]
fn an_owner_defined_server_or_settings_key_is_left_alone_and_reported() {
    let fx = Fx::new();
    fx.put(
        ".claude.json",
        r#"{"mcpServers":{"alpha-memory":{"command":"theirs"}}}"#,
    );
    fx.put(".codex/config.toml", "notify = [\"theirs\"]\n");
    fx.put(
        ".claude/settings.json",
        r#"{"statusLine":{"type":"command","command":"theirs"}}"#,
    );
    let out = fx.run(Some(ALPHA_ONLY), &[ALPHA_SOCK]);
    assert_eq!(
        fx.json(".claude.json")["mcpServers"]["alpha-memory"]["command"],
        "theirs"
    );
    assert_eq!(
        fx.json(".claude/settings.json")["statusLine"]["command"],
        "theirs"
    );
    assert!(fx.read(".codex/config.toml").contains("theirs"));
    assert!(!fx.read(".codex/config.toml").contains("alpha-notify"));
    let what: Vec<&str> = out.report.refused.iter().map(|r| r.what.as_str()).collect();
    assert!(
        what.contains(&"server alpha-memory")
            && what.contains(&"setting notify")
            && what.contains(&"setting statusLine"),
        "{what:?}"
    );
    assert!(out.advisories().iter().any(|l| l.contains("left alone")));
    // And it stays theirs on every later run, and is never claimed in the ledger.
    let before = fx.snapshot();
    fx.run(Some(ALPHA_ONLY), &[ALPHA_SOCK]);
    assert_eq!(fx.snapshot(), before);
    assert!(!fx.read("ledger.json").contains("statusLine"));
    fx.run(None, &[]);
    assert_eq!(
        fx.json(".claude/settings.json")["statusLine"]["command"],
        "theirs"
    );
    assert_eq!(
        fx.json(".claude.json")["mcpServers"]["alpha-memory"]["command"],
        "theirs"
    );
}

#[test]
fn a_key_the_owner_edits_after_it_was_written_is_theirs_from_then_on() {
    let fx = Fx::seeded();
    fx.run(Some(ALPHA_ONLY), &[ALPHA_SOCK]);
    let edited = fx
        .read(".codex/config.toml")
        .replace("alpha-notify", "my-notify");
    fx.put(".codex/config.toml", &edited);
    let out = fx.run(Some(ALPHA_ONLY), &[ALPHA_SOCK]);
    assert!(fx.read(".codex/config.toml").contains("my-notify"));
    assert_eq!(out.report.refused.len(), 1);
    fx.run(None, &[]);
    assert!(
        fx.read(".codex/config.toml").contains("my-notify"),
        "never removed once the owner took it"
    );
}

// ---- migration and the registry -------------------------------------------------------------

#[test]
fn the_old_state_file_is_migrated_without_losing_ownership() {
    let fx = Fx::new();
    // What the previous version had written: registry servers, and one the
    // registry has since dropped.
    fx.put(
        ".claude.json",
        r#"{"mcpServers":{"skills":{"command":"old-endpoint"},"dropped":{"command":"x"},"mine":{"command":"theirs"}}}"#,
    );
    fx.put(
        ".config/opencode/opencode.json",
        r#"{"mcp":{"skills":{"type":"local","command":["flat"]},"mine":{"type":"local","command":["theirs"]}}}"#,
    );
    fx.put(
        ".codex/config.toml",
        "[mcp_servers.browser-gpu]\ncommand = \"theirs\"\n",
    );
    // `browser-gpu` is SSE in the registry: the old state file listed it, but
    // Codex never received it.
    fx.put(
        "ledger.json",
        r#"{"servers":["skills","dropped","email-gateway","browser-gpu"]}"#,
    );
    let out = fx.run(None, &[]);
    assert!(out.report.refused.is_empty(), "{:?}", out.report.refused);
    let servers = &fx.json(".claude.json")["mcpServers"];
    assert_eq!(
        servers["skills"]["command"], "stratum-skills",
        "replaced, not refused"
    );
    assert!(
        servers.get("dropped").is_none(),
        "a name the registry dropped goes"
    );
    assert_eq!(servers["mine"]["command"], "theirs");
    assert!(fx.json(".config/opencode/opencode.json")["mcp"]
        .get("skills")
        .is_none());
    assert_eq!(
        fx.json(".config/opencode/opencode.json")["mcp"]["mine"]["command"][0],
        "theirs"
    );
    let ledger = fx.json("ledger.json");
    assert_eq!(ledger["schema"], "stratum-ledger/1");
    assert_eq!(
        ledger["files"][".claude.json"]["servers"]["skills"],
        "registry"
    );
    assert!(
        ledger["files"][".codex/config.toml"]["servers"]
            .get("browser-gpu")
            .is_none(),
        "codex never got the SSE server"
    );
    assert_eq!(
        ledger["files"][".claude.json"]["servers"]["browser-gpu"], "registry",
        "the files that did get it still own it"
    );
    assert!(
        fx.read(".codex/config.toml")
            .contains("command = \"theirs\""),
        "the owner's Codex table of that name survives the migration"
    );
}

#[test]
fn a_profile_server_that_shares_a_name_with_the_registry_is_a_clash_and_neither_is_written() {
    let fx = Fx::seeded();
    let profile = r#"
schema = "stratum-profile/1"

[[feature]]
name = "alpha"

[feature.mcp.skills]
command = "/bin/other-skills"
"#;
    let out = fx.run(Some(profile), &[]);
    assert_eq!(out.report.clashes.len(), 1);
    let msg = out.report.clashes[0].to_string();
    assert!(
        msg.contains("`alpha` and `registry`") && msg.contains("mcp:skills"),
        "{msg}"
    );
    assert!(!fx.read(".claude.json").contains("\"skills\""));
    assert!(
        fx.read(".claude.json").contains("email-gateway"),
        "the registry's other servers stay"
    );
}

#[test]
fn an_unreadable_ledger_stops_the_run_before_anything_is_written() {
    let fx = Fx::seeded();
    fx.put("ledger.json", "this is not json");
    let before = fx.snapshot();
    let up = |_: &Requirement| Ok(());
    assert!(fx.run_with(None, &up).is_err());
    assert_eq!(fx.snapshot(), before);
}

// ---- the existing server and block behaviour, kept ---------------------------------------------

fn registry() -> BTreeMap<String, Server> {
    BTreeMap::from([
        (
            "skills".to_owned(),
            Server::Stdio {
                command: "stratum-skills".into(),
                args: vec!["serve".into()],
                env: BTreeMap::new(),
            },
        ),
        (
            "email-gateway".to_owned(),
            Server::Http {
                url: "http://email-mcp-gateway:8765/mcp".into(),
                headers: BTreeMap::from([("Authorization".into(), "Bearer x".into())]),
            },
        ),
        (
            "browser-gpu".to_owned(),
            Server::Sse {
                url: "http://browsercontainer:8931/sse".into(),
            },
        ),
    ])
}

/// Writes the registry into one harness file, given the names a previous run
/// projected.
fn write_servers(path: &Path, target: Target, previous: &[String]) {
    let servers = registry()
        .into_iter()
        .map(|(n, s)| (n, (REGISTRY_FEATURE.to_owned(), s)))
        .collect();
    let desired = Desired {
        servers,
        ..Desired::default()
    };
    let old = Entries {
        servers: previous
            .iter()
            .map(|n| (n.clone(), REGISTRY_FEATURE.to_owned()))
            .collect(),
        ..Entries::default()
    };
    let text = fs::read_to_string(path).unwrap_or_default();
    let edited = if target == Target::CodexConfig {
        edit_codex(&text, &desired, &old)
    } else {
        edit_json(target, &text, &desired, &old)
    }
    .expect("edit");
    fs::write(path, edited.text).expect("write");
}

#[test]
fn claude_config_keeps_owner_servers_and_replaces_its_own() {
    let dir = tempfile::tempdir().expect("tempdir");
    let p = dir.path().join(".claude.json");
    fs::write(
        &p,
        r#"{"mcpServers":{"mine":{"command":"x"},"old":{"command":"y"}},"other":1}"#,
    )
    .expect("write");
    write_servers(&p, Target::ClaudeJson, &["old".to_owned()]);
    let v: Value = serde_json::from_str(&fs::read_to_string(&p).expect("read")).expect("json");
    let s = v["mcpServers"].as_object().expect("servers");
    assert!(s.contains_key("mine"), "the owner's server stays");
    assert!(!s.contains_key("old"), "a server the registry dropped goes");
    assert_eq!(s["email-gateway"]["type"], "http");
    assert_eq!(s["browser-gpu"]["type"], "sse");
    assert_eq!(v["other"], 1, "unrelated settings stay");
}

#[test]
fn codex_config_skips_sse_and_keeps_owner_tables() {
    let dir = tempfile::tempdir().expect("tempdir");
    let p = dir.path().join("config.toml");
    fs::write(&p, "model = \"o\"\n[mcp_servers.mine]\ncommand = \"x\"\n").expect("write");
    write_servers(&p, Target::CodexConfig, &[]);
    let owned: Vec<String> = registry().keys().cloned().collect();
    write_servers(&p, Target::CodexConfig, &owned);
    let doc: toml_edit::DocumentMut = fs::read_to_string(&p).expect("read").parse().expect("toml");
    assert_eq!(doc["model"].as_str(), Some("o"));
    assert!(doc["mcp_servers"]["mine"].is_table());
    assert_eq!(
        doc["mcp_servers"]["skills"]["command"].as_str(),
        Some("stratum-skills")
    );
    assert_eq!(
        doc["mcp_servers"]["email-gateway"]["url"].as_str(),
        Some("http://email-mcp-gateway:8765/mcp")
    );
    assert!(
        doc["mcp_servers"].get("browser-gpu").is_none(),
        "no SSE in Codex"
    );
}

#[test]
fn codex_keeps_an_owner_entry_that_shares_a_name_with_an_sse_registry_server() {
    let dir = tempfile::tempdir().expect("tempdir");
    let p = dir.path().join("config.toml");
    fs::write(&p, "[mcp_servers.browser-gpu]\ncommand = \"theirs\"\n").expect("write");
    // The old state listed `browser-gpu`; what migration gives Codex is the
    // ledger there, not a hand-made list.
    let old_state: Value =
        serde_json::from_str(r#"{"servers":["skills","browser-gpu"]}"#).expect("json");
    let sse = BTreeSet::from(["browser-gpu".to_owned()]);
    let migrated = crate::ledger::Ledger::migrate(&old_state, &sse).expect("migrate");
    let previous: Vec<String> = migrated
        .entries(Target::CodexConfig)
        .servers
        .into_keys()
        .collect();
    assert_eq!(previous, ["skills"]);
    write_servers(&p, Target::CodexConfig, &previous);
    assert!(fs::read_to_string(&p).expect("read").contains("theirs"));
}

#[test]
fn opencode_entries_carry_no_unknown_keys() {
    let dir = tempfile::tempdir().expect("tempdir");
    let p = dir.path().join("opencode.json");
    write_servers(&p, Target::OpenCodeConfig, &[]);
    let v: Value = serde_json::from_str(&fs::read_to_string(&p).expect("read")).expect("json");
    assert_eq!(v["mcp"]["servers"]["skills"]["type"], "local");
    assert_eq!(
        v.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()),
        Some(vec!["mcp".to_owned()]),
        "no key of ours at the top level"
    );
    // The shape `opencode mcp add` writes (OpenCode 2): no enabled or
    // disabled flag, and no empty environment.
    let keys: Vec<&String> = v["mcp"]["servers"]["skills"]
        .as_object()
        .expect("entry")
        .keys()
        .collect();
    assert_eq!(keys, ["command", "type"], "only OpenCode's own keys");
}

#[test]
fn opencode_drops_entries_it_projected_in_the_old_flat_shape() {
    let dir = tempfile::tempdir().expect("tempdir");
    let p = dir.path().join("opencode.json");
    fs::write(
        &p,
        r#"{"mcp":{"skills":{"type":"local","command":["x"],"enabled":true},"mine":{"type":"local","command":["y"]}}}"#,
    )
    .expect("seed");
    // Only a migrated ledger knows which flat entries were ours.
    let old_state: Value = serde_json::from_str(r#"{"servers":["skills"]}"#).expect("json");
    let old = crate::ledger::Ledger::migrate(&old_state, &BTreeSet::new())
        .expect("migrate")
        .entries(Target::OpenCodeConfig);
    let desired = Desired {
        servers: registry()
            .into_iter()
            .map(|(n, s)| (n, (REGISTRY_FEATURE.to_owned(), s)))
            .collect(),
        ..Desired::default()
    };
    let edited = edit_json(
        Target::OpenCodeConfig,
        &fs::read_to_string(&p).expect("read"),
        &desired,
        &old,
    )
    .expect("edit");
    assert!(
        edited.entries.legacy_flat.is_empty(),
        "the settled entries carry none"
    );
    fs::write(&p, edited.text).expect("write");
    let v: Value = serde_json::from_str(&fs::read_to_string(&p).expect("read")).expect("json");
    assert!(v["mcp"].get("skills").is_none(), "old flat entry removed");
    assert_eq!(
        v["mcp"]["mine"]["command"][0], "y",
        "operator's own entry kept"
    );
    assert_eq!(
        v["mcp"]["servers"]["skills"]["command"][0],
        "stratum-skills"
    );
}

#[test]
fn the_managed_block_is_replaced_not_repeated() {
    let (begin, end) = (SKILLS_BEGIN, SKILLS_END);
    let first = format!("{begin}\none\n{end}\n");
    let second = format!("{begin}\ntwo\n{end}\n");
    let (t, _) = blocks::upsert("# Mine\n", begin, end, &first);
    let (t, _) = blocks::upsert(&t, begin, end, &second);
    assert!(t.starts_with("# Mine\n"));
    assert_eq!(t.matches(begin).count(), 1);
    assert!(t.contains("two") && !t.contains("one"));
}

#[test]
fn the_shipped_example_profile_is_valid() {
    let text = include_str!("../../../../deploy/examples/profile.example.toml");
    let profile = crate::profile::Profile::parse(text).expect("example parses");
    assert_eq!(profile.analyse(&BTreeSet::new()).clashes, []);
    assert_eq!(profile.features.len(), 2);
}

/// Contract case D14: the shipped workhorse profile projects the decline
/// recorder's three hooks, the ledger owns them, they need no service, and
/// taking the feature out of the profile removes exactly them.
#[test]
fn d14_the_shipped_profile_projects_the_decline_recorder_and_can_take_it_away() {
    const SHIPPED: &str = include_str!("../../../../deploy/workhorse/profile.toml");
    const EVENTS: [&str; 3] = ["Stop", "SubagentStop", "UserPromptSubmit"];
    let without = {
        let mut doc: toml_edit::DocumentMut = SHIPPED.parse().expect("the shipped profile");
        let features = doc["feature"]
            .as_array_of_tables_mut()
            .expect("an array of features");
        let before = features.len();
        features.retain(|f| f["name"].as_str() != Some("floor-recorder"));
        assert_eq!(features.len(), before - 1, "one feature has that name");
        doc.to_string()
    };

    // An owner with a Stop hook of their own, and no service answering.
    let fx = Fx::seeded();
    let out = fx.run(Some(SHIPPED), &[]);
    let applied: Vec<&str> = out
        .report
        .features
        .iter()
        .filter(|f| f.status == Status::Applied)
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(
        applied,
        ["registry", "floor-recorder"],
        "applied beside the registry, with the hub and the shared memory down"
    );
    let settings = fx.json(".claude/settings.json");
    for event in EVENTS {
        let groups = settings["hooks"][event].as_array().expect("hook groups");
        let ours = groups.last().expect("a group");
        assert_eq!(
            ours["hooks"][0]["command"],
            format!("/usr/local/bin/stratum-floor hook {event}"),
            "after the owner's, for {event}"
        );
        assert!(ours.get("matcher").is_none(), "no matcher on {event}");
    }
    let ledger = fx.json("ledger.json").to_string();
    for event in EVENTS {
        assert!(
            ledger.contains(&format!(
                r#"{{"event":"{event}","feature":"floor-recorder","hash":""#
            )),
            "the ledger records {event} under the feature: {ledger}"
        );
    }
    assert_eq!(
        ledger.matches(r#""feature":"floor-recorder""#).count(),
        6,
        "three entries for Claude Code, three for Codex, and no more"
    );

    // Without the feature, the workspace holds what it would had the
    // recorder never been projected, and the ledger is the same byte for byte.
    fx.run(Some(&without), &[]);
    let never = Fx::seeded();
    never.run(Some(&without), &[]);
    // JSON the projector has rewritten comes back with sorted keys and
    // indentation, so compare it as values; everything else as bytes.
    for ((rel, got), (_, want)) in fx.snapshot().iter().zip(never.snapshot()) {
        let json = Path::new(rel).extension().is_some_and(|e| e == "json");
        if json && rel != "ledger.json" {
            let got: Value = serde_json::from_str(got).expect("json");
            let want: Value = serde_json::from_str(&want).expect("json");
            assert_eq!(got, want, "{rel} after the feature is removed");
        } else {
            assert_eq!(got, &want, "{rel} after the feature is removed");
        }
    }
    assert!(!fx.read(".claude/settings.json").contains("stratum-floor"));
    assert!(
        fx.read(".claude/settings.json").contains("theirs-stop"),
        "the owner's hook stays"
    );
}

// ---- review fixes ---------------------------------------------------------------------------

#[test]
fn h1_an_owner_file_that_cannot_be_read_stops_its_projection_and_is_left_as_it_was() {
    // Not UTF-8: a Latin-1 byte in the owner's notes.
    let fx = Fx::new();
    let notes: &[u8] = b"# Notes caf\xe9\n";
    fs::create_dir_all(fx.path(".claude")).expect("dir");
    fs::write(fx.path(".claude/CLAUDE.md"), notes).expect("write");
    let up = |_: &Requirement| Ok(());
    let err = fx
        .run_with(None, &up)
        .expect_err("an unreadable file stops the run");
    assert!(format!("{err:#}").contains("CLAUDE.md"), "{err:#}");
    assert_eq!(fs::read(fx.path(".claude/CLAUDE.md")).expect("read"), notes);

    // Not a file at all: the read fails with something other than NotFound.
    let fx = Fx::new();
    fs::create_dir(fx.path(".claude.json")).expect("dir");
    assert!(fx.run_with(None, &up).is_err());
    assert!(fx.path(".claude.json").is_dir(), "left as it was");
}

#[test]
fn l5_an_owner_files_mode_is_kept_and_a_new_file_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fx::new();
    fx.put(".claude/CLAUDE.md", "# Mine\n");
    fs::set_permissions(
        fx.path(".claude/CLAUDE.md"),
        fs::Permissions::from_mode(0o644),
    )
    .expect("chmod");
    fx.run(None, &[]);
    let mode = |rel: &str| {
        fs::metadata(fx.path(rel))
            .expect("meta")
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode(".claude/CLAUDE.md"), 0o644, "the owner's mode is kept");
    assert!(fx.read(".claude/CLAUDE.md").contains("stratum:skills"));
    assert_eq!(
        mode(".codex/AGENTS.md"),
        0o600,
        "a file we create is private"
    );
    assert_eq!(mode("ledger.json"), 0o600);
}

#[test]
fn m2_the_temporary_name_is_not_a_fixed_one_another_run_could_share() {
    let fx = Fx::new();
    // Where the old code put its temporary file for `.claude.json` and the ledger.
    fs::create_dir(fx.path(".claude.stratum-tmp")).expect("dir");
    fs::create_dir(fx.dir.path().join("ledger.stratum-tmp")).expect("dir");
    fx.run(None, &[]);
    assert!(fx.read(".claude.json").contains("skills"));
    assert!(
        fx.path(".claude.stratum-tmp").is_dir(),
        "not used, not removed"
    );
}

#[test]
fn m2_a_second_run_waits_for_the_first_to_release_the_lock() {
    use rustix::fs::{flock, FlockOperation};
    let fx = Fx::new();
    let lock_path = fx.dir.path().join("ledger.json.lock");
    let held = fs::File::create(&lock_path).expect("lock file");
    flock(&held, FlockOperation::LockExclusive).expect("take the lock");
    std::thread::scope(|s| {
        let run = s.spawn(|| {
            let up = |_: &Requirement| Ok(());
            fx.run_with(None, &up).map(|_| ())
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(
            !run.is_finished(),
            "the run goes on while another holds the lock"
        );
        assert!(!fx.path(".claude.json").exists(), "and has written nothing");
        flock(&held, FlockOperation::Unlock).expect("release");
        run.join().expect("thread").expect("project");
    });
    assert!(fx.read(".claude.json").contains("skills"));
}

#[test]
fn m3_the_first_run_after_migration_keeps_an_owner_codex_table_that_shares_an_sse_name() {
    let fx = Fx::new();
    // The old code listed every registry name, the SSE one too, in its state
    // file, but never wrote the SSE one into Codex.
    fx.put("ledger.json", r#"{"servers":["skills","browser-gpu"]}"#);
    fx.put(
        ".codex/config.toml",
        "[mcp_servers.browser-gpu]\ncommand = \"theirs\"\n",
    );
    fx.run(None, &[]);
    assert!(
        fx.read(".codex/config.toml")
            .contains("command = \"theirs\""),
        "{}",
        fx.read(".codex/config.toml")
    );
    fx.run(None, &[]);
    assert!(fx
        .read(".codex/config.toml")
        .contains("command = \"theirs\""));
}

const OPENCODE_OWNER_SERVERS: &str =
    r#"{"mcp":{"servers":{"mine":{"type":"local","command":["theirs"]}}}}"#;

fn one_server_profile(name: &str) -> String {
    format!(
        "schema = \"stratum-profile/1\"\n\n[[feature]]\nname = \"alpha\"\n\n[feature.mcp.{name}]\ncommand = \"/bin/x\"\n"
    )
}

#[test]
fn h2_a_server_named_servers_is_rejected_so_it_cannot_delete_the_owners_table() {
    let fx = Fx::new();
    fx.put(".config/opencode/opencode.json", OPENCODE_OWNER_SERVERS);
    let up = |_: &Requirement| Ok(());
    let err = fx
        .run_with(Some(&one_server_profile("servers")), &up)
        .expect_err("`servers` is reserved");
    assert!(format!("{err:#}").contains("servers"), "{err:#}");
    assert_eq!(
        fx.read(".config/opencode/opencode.json"),
        OPENCODE_OWNER_SERVERS,
        "nothing was written"
    );
    // The registry may not use the name either.
    fs::write(
        fx.dir.path().join("registry.json"),
        r#"{"mcpServers":{"servers":{"command":"x"}}}"#,
    )
    .expect("registry");
    assert!(fx.run_with(None, &up).is_err());
    assert_eq!(
        fx.read(".config/opencode/opencode.json"),
        OPENCODE_OWNER_SERVERS
    );
}

#[test]
fn h2_an_owner_flat_opencode_entry_is_a_conflict_and_survives_every_run() {
    let fx = Fx::new();
    let owner = r#"{"mcp":{"foo":{"type":"local","command":["theirs"]}}}"#;
    fx.put(".config/opencode/opencode.json", owner);
    let out = fx.run(Some(&one_server_profile("foo")), &[]);
    assert!(
        out.report
            .refused
            .iter()
            .any(|r| r.what == "server foo" && r.file.contains("opencode")),
        "{:?}",
        out.report.refused
    );
    let first = fx.snapshot();
    fx.run(Some(&one_server_profile("foo")), &[]);
    assert_eq!(fx.snapshot(), first, "run 2 equals run 1");
    let mcp = &fx.json(".config/opencode/opencode.json")["mcp"];
    assert_eq!(mcp["foo"]["command"][0], "theirs");
    assert!(
        mcp["servers"].get("foo").is_none(),
        "nothing shadows theirs"
    );
    fx.run(None, &[]);
    assert_eq!(
        fx.json(".config/opencode/opencode.json")["mcp"]["foo"]["command"][0],
        "theirs",
        "still theirs once the feature is gone"
    );
}

#[test]
fn h2_a_ledger_that_lists_servers_never_removes_the_owners_table() {
    // An old state file from before the name was reserved.
    let fx = Fx::new();
    fx.put(".config/opencode/opencode.json", OPENCODE_OWNER_SERVERS);
    fx.put("ledger.json", r#"{"servers":["servers"]}"#);
    fx.run(None, &[]);
    assert_eq!(
        fx.json(".config/opencode/opencode.json")["mcp"]["servers"]["mine"]["command"][0],
        "theirs"
    );
}

fn hook_profile(features: &[(&str, &str, &str)]) -> String {
    let mut out = String::from("schema = \"stratum-profile/1\"\n");
    for (name, event, command) in features {
        let _ = write!(
            out,
            "\n[[feature]]\nname = \"{name}\"\n\n[[feature.hook]]\nharness = \"claude\"\nevent = \"{event}\"\ncommand = \"{command}\"\ntimeout = 5\n"
        );
    }
    out
}

const OWNER_STOP: &str =
    r#"{"hooks":{"Stop":[{"hooks":[{"command":"/bin/h","timeout":5,"type":"command"}]}]}}"#;
const OWNER_PRE: &str =
    r#"{"hooks":{"PreToolUse":[{"hooks":[{"command":"/bin/h","timeout":5,"type":"command"}]}]}}"#;

fn hook_count(fx: &Fx, event: &str) -> usize {
    fx.json(".claude/settings.json")["hooks"][event]
        .as_array()
        .map_or(0, Vec::len)
}

#[test]
fn h3_a_hook_group_the_owner_already_has_is_left_to_them_reported_and_never_duplicated() {
    let fx = Fx::new();
    fx.put(".claude/settings.json", OWNER_STOP);
    let profile = hook_profile(&[("alpha", "Stop", "/bin/h")]);
    let out = fx.run(Some(&profile), &[]);
    assert!(
        out.report.refused.iter().any(|r| r.what == "hook Stop"),
        "{:?}",
        out.report.refused
    );
    assert_eq!(hook_count(&fx, "Stop"), 1);
    let first = fx.snapshot();
    fx.run(Some(&profile), &[]);
    assert_eq!(fx.snapshot(), first, "run 2 is byte-identical to run 1");
    fx.run(None, &[]);
    assert_eq!(
        hook_count(&fx, "Stop"),
        1,
        "the owner's hook survives the feature"
    );
    assert_eq!(
        fx.json(".claude/settings.json")["hooks"]["Stop"][0]["hooks"][0]["command"],
        "/bin/h"
    );
}

#[test]
fn h3_an_identical_group_under_another_event_is_not_ours() {
    let fx = Fx::new();
    fx.put(".claude/settings.json", OWNER_PRE);
    // alpha's Stop group is byte-identical to the owner's PreToolUse group,
    // and alpha also has a PreToolUse hook, so that event is visited.
    let profile = hook_profile(&[
        ("alpha", "Stop", "/bin/h"),
        ("beta", "PreToolUse", "/bin/x"),
    ]);
    fx.run(Some(&profile), &[]);
    assert_eq!(hook_count(&fx, "Stop"), 1);
    assert_eq!(hook_count(&fx, "PreToolUse"), 2);
    let first = fx.snapshot();
    fx.run(Some(&profile), &[]);
    assert_eq!(fx.snapshot(), first);
    assert_eq!(
        hook_count(&fx, "PreToolUse"),
        2,
        "the owner's PreToolUse hook stays"
    );
    fx.run(None, &[]);
    assert_eq!(hook_count(&fx, "PreToolUse"), 1);
    assert_eq!(hook_count(&fx, "Stop"), 0);
}

#[test]
fn h3_dropping_one_of_two_identical_declarations_removes_exactly_one_copy() {
    let fx = Fx::new();
    fx.put(".claude/settings.json", "{}");
    let both = hook_profile(&[("alpha", "Stop", "/bin/h"), ("beta", "Stop", "/bin/h")]);
    fx.run(Some(&both), &[]);
    assert_eq!(hook_count(&fx, "Stop"), 2);
    fx.run(Some(&hook_profile(&[("alpha", "Stop", "/bin/h")])), &[]);
    assert_eq!(hook_count(&fx, "Stop"), 1, "one copy goes, one stays");
    fx.run(None, &[]);
    assert_eq!(hook_count(&fx, "Stop"), 0);
}

#[test]
fn m1_names_referenced_by_a_servers_headers_and_env_are_reported_when_unset() {
    let fx = Fx::new();
    let profile = r#"
schema = "stratum-profile/1"

[[feature]]
name = "gamma"
env = ["STRATUM_TEST_GAMMA_DECLARED", "STRATUM_TEST_GAMMA_BOTH"]

[feature.mcp.gamma-http]
type = "http"
url = "https://gamma.example.org/mcp"
headers = { Authorization = "Bearer ${STRATUM_TEST_GAMMA_HEADER}", X = "${STRATUM_TEST_GAMMA_BOTH}" }

[feature.mcp.gamma-local]
command = "/bin/gamma"
env = { TOKEN = "${STRATUM_TEST_GAMMA_ENV}" }
"#;
    let out = fx.run(Some(profile), &[]);
    let gamma = out
        .report
        .features
        .iter()
        .find(|f| f.name == "gamma")
        .expect("gamma");
    assert_eq!(
        gamma.env_missing,
        [
            "STRATUM_TEST_GAMMA_DECLARED",
            "STRATUM_TEST_GAMMA_BOTH",
            "STRATUM_TEST_GAMMA_ENV",
            "STRATUM_TEST_GAMMA_HEADER"
        ]
    );
}

#[test]
fn h4_the_parents_we_made_are_recorded_in_the_ledger_and_survive_a_second_run() {
    let fx = Fx::new();
    fx.put(".claude/settings.json", "{}");
    let profile = "schema = \"stratum-profile/1\"\n\n[[feature]]\nname = \"a\"\n\n[[feature.setting]]\nharness = \"claude\"\nkey = \"permissions.defaultMode\"\nvalue = \"plan\"\n";
    fx.run(Some(profile), &[]);
    let created = &fx.json("ledger.json")["files"][".claude/settings.json"]["settings"]
        ["permissions.defaultMode"]["created_parents"];
    assert_eq!(created, &serde_json::json!(["permissions"]));
    let first = fx.snapshot();
    fx.run(Some(profile), &[]);
    assert_eq!(fx.snapshot(), first, "run 2 equals run 1, parents recorded");
    fx.run(None, &[]);
    assert_eq!(
        fx.read(".claude/settings.json").replace([' ', '\n'], ""),
        "{}"
    );
}

// ---- member skills (S6, S7, S8) ------------------------------------------------

const LINK_PROFILE: &str = "schema = \"stratum-profile/1\"\n\n[skills]\nmember = \"link\"\n";
const PLAIN_PROFILE: &str = "schema = \"stratum-profile/1\"\n";
const NOTHING_NEEDED: &str =
    "requires_tools: []\nrequires_sidecars: []\nrequires_mcp: []\nrequires_credentials: []\n";
/// The fixture's `usable` answers "no" for a skill that needs this command.
const NEEDS_ABSENT: &str = "requires_tools: [\"absent-tool\"]\nrequires_sidecars: []\nrequires_mcp: []\nrequires_credentials: []\n";

impl Fx {
    /// A fixture whose reviewed store carries `pinned` (Tier 0) and `alpha`.
    fn with_reviewed_skills() -> Self {
        use crate::build::{self, Broken};
        use crate::catalogue::{Action, Entry};
        let fx = Self::new();
        let src = fx.dir.path().join("src");
        let entries: Vec<Entry> = [("pinned", true), ("alpha", false)]
            .into_iter()
            .map(|(name, tier0)| {
                fs::create_dir_all(src.join(name)).expect("mkdir");
                fs::write(
                    src.join(name).join("SKILL.md"),
                    format!("---\nname: {name}\ndescription: reviewed\n---\n"),
                )
                .expect("write");
                Entry {
                    name: name.into(),
                    action: Action::Keep,
                    merge_into: String::new(),
                    class: "prompt".into(),
                    tier0,
                    commands: vec![],
                    sidecars: vec![],
                    mcp: vec![],
                    credentials: vec![],
                    egress_hosts: vec![],
                    rewrites: vec![],
                }
            })
            .collect();
        build::build(
            &src,
            &entries,
            &fx.dir.path().join("store"),
            Broken::Stop,
            None,
            None,
        )
        .expect("build");
        fx
    }

    fn member_dir(&self) -> PathBuf {
        self.dir.path().join("member")
    }

    /// Adds a member skill, as `stratum-skills add` would.
    fn add_member(&self, name: &str, front_matter: &str) {
        let dir = self.dir.path().join("work").join(name);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: made here\n{front_matter}---\n"),
        )
        .expect("write");
        member::add(
            &member::Stores {
                reviewed: &self.dir.path().join("store"),
                member: &self.member_dir(),
            },
            &dir,
            None,
            "2026-12-08T10:00:00Z",
            member::Limits::default(),
        )
        .expect("add");
    }

    /// Everything in the four skill directories: `<dir>/<name> -> <target>`
    /// for a link, `<dir>/<name>/` for a real directory.
    fn skill_dirs(&self) -> Vec<String> {
        let mut out = Vec::new();
        for rel in SKILL_DIRS {
            let Ok(entries) = fs::read_dir(self.home.join(rel)) else {
                continue;
            };
            for e in entries.filter_map(Result::ok) {
                let name = e.file_name().to_string_lossy().into_owned();
                out.push(match fs::read_link(e.path()) {
                    Ok(to) => format!("{rel}/{name} -> {}", to.display()),
                    Err(_) => format!("{rel}/{name}/"),
                });
            }
        }
        out.sort();
        out
    }

    /// The managed skills block, as written into `CLAUDE.md`.
    fn skills_block(&self) -> String {
        let text = self.read(".claude/CLAUDE.md");
        let from = text.find(SKILLS_BEGIN).expect("block begins");
        let to = text.find(SKILLS_END).expect("block ends") + SKILLS_END.len();
        text[from..to].to_owned()
    }

    /// Every written file, the report and the skill directories.
    fn everything(&self) -> (Vec<(String, String)>, String, Vec<String>) {
        (
            self.snapshot(),
            fs::read_to_string(self.dir.path().join("report.json")).expect("report"),
            self.skill_dirs(),
        )
    }
}

/// The block the projector wrote for this reviewed store before member
/// stores existed.
fn block_before() -> String {
    format!(
        "{SKILLS_BEGIN}\n## Skills in this workspace\n\n\
         1 skills are pinned here (pinned). 1 more are approved for this node: \
         find them with the `skills_search` tool and load one with `skills_load` before \
         following it. `skills_list` shows which work in this workspace and why others do not.\n\
         {SKILLS_END}"
    )
}

fn pinned_links(fx: &Fx) -> Vec<String> {
    let store = fx.dir.path().join("store");
    let mut links: Vec<String> = SKILL_DIRS
        .iter()
        .map(|rel| format!("{rel}/pinned -> {}", store.join("pinned").display()))
        .collect();
    links.sort();
    links
}

#[test]
fn s6_without_a_member_store_the_projection_is_what_it_was() {
    let fx = Fx::with_reviewed_skills();
    let out = fx.run(None, &[]);
    assert_eq!(out.linked, ["pinned"]);
    assert_eq!(fx.skills_block(), block_before());
    assert_eq!(fx.skill_dirs(), pinned_links(&fx));
    let report = fx.report();
    assert!(report.get("member_skills").is_none(), "{report}");
    assert_eq!(report["notes"], serde_json::json!([]));
    let want = fx.everything();

    // A path with no store at it (what the workspace image has where
    // nothing is mounted) projects exactly the same, under either profile.
    let empty = fx.dir.path().join("empty");
    fs::create_dir_all(&empty).expect("mkdir");
    for (what, path) in [
        ("empty", empty),
        ("missing", fx.dir.path().join("never/made")),
    ] {
        let mut with = Fx::with_reviewed_skills();
        with.member = Some(path);
        with.run(None, &[]);
        assert_eq!(with.skills_block(), block_before(), "{what}");
        assert_eq!(with.skill_dirs(), pinned_links(&with), "{what}");
        assert_eq!(with.report(), fx.report(), "{what}");
        assert_eq!(
            with.read(".claude/CLAUDE.md"),
            fx.read(".claude/CLAUDE.md"),
            "{what}"
        );
        with.run(Some(LINK_PROFILE), &[]);
        assert_eq!(with.skill_dirs(), pinned_links(&with), "{what}, link");
        assert_eq!(with.skills_block(), block_before(), "{what}, link");
        assert!(with.report().get("member_skills").is_none(), "{what}, link");
    }
    fx.run(None, &[]);
    assert_eq!(fx.everything(), want, "and a second run changes nothing");
}

#[test]
fn s7_no_member_skill_is_linked_unless_the_profile_says_so() {
    for profile in [
        None,
        Some(PLAIN_PROFILE),
        Some("schema = \"stratum-profile/1\"\n\n[skills]\nmember = \"search\"\n"),
    ] {
        let mut fx = Fx::with_reviewed_skills();
        fx.add_member("notes", NOTHING_NEEDED);
        fx.member = Some(fx.member_dir());
        // A link into the member store, as an earlier run under an opt-in
        // would have left, and a directory of the owner's own.
        let stale = fx.home.join(".claude/skills/notes");
        fs::create_dir_all(stale.parent().expect("parent")).expect("mkdir");
        symlink(fx.member_dir().join("notes"), &stale).expect("link");
        let own = fx.home.join(".codex/skills/notes");
        fs::create_dir_all(&own).expect("mkdir");
        fs::write(own.join("SKILL.md"), "mine").expect("write");

        let out = fx.run(profile, &[]);
        assert_eq!(out.linked, ["pinned"], "{profile:?}");
        let mut want = pinned_links(&fx);
        want.push(".codex/skills/notes/".to_owned());
        want.sort();
        assert_eq!(fx.skill_dirs(), want, "{profile:?}");
        assert_eq!(
            fs::read_to_string(own.join("SKILL.md")).expect("read"),
            "mine",
            "the owner's directory is untouched"
        );
        assert_eq!(
            fx.report()["member_skills"],
            serde_json::json!({"mode": "search", "linked": [], "unavailable": []}),
            "{profile:?}"
        );
        let block = fx.skills_block();
        assert!(
            block.contains("1 skills are pinned here (pinned). 1 more are approved for this node:"),
            "member skills are not counted as pinned or approved: {block}"
        );
        assert!(
            block.contains(
                "Skills made on this node, which its administrator has not reviewed, are found \
                 by the same search and are marked `origin: member`.\n"
            ),
            "{block}"
        );
        assert!(!block.contains("notes"), "{block}");
        let first = fx.everything();
        fx.run(profile, &[]);
        assert_eq!(fx.everything(), first, "a second run changes nothing");
    }
}

#[test]
fn s8_under_the_opt_in_usable_member_skills_are_linked_and_named_as_unreviewed() {
    let mut fx = Fx::with_reviewed_skills();
    fx.add_member("notes", NOTHING_NEEDED);
    fx.add_member("needy", NEEDS_ABSENT);
    fx.member = Some(fx.member_dir());
    let out = fx.run(Some(LINK_PROFILE), &[]);

    assert_eq!(
        out.linked,
        ["pinned"],
        "the pinned list is reviewed skills only"
    );
    assert_eq!(out.unavailable_tier0, Vec::<String>::new());
    let mut want = pinned_links(&fx);
    want.extend(
        SKILL_DIRS
            .iter()
            .map(|rel| format!("{rel}/notes -> {}", fx.member_dir().join("notes").display())),
    );
    want.sort();
    assert_eq!(
        fx.skill_dirs(),
        want,
        "needy cannot work here and is not linked"
    );
    assert!(
        fx.home.join(".claude/skills/notes/SKILL.md").is_file(),
        "the link resolves to the stored skill"
    );
    assert_eq!(
        fx.report()["member_skills"],
        serde_json::json!({"mode": "link", "linked": ["notes"], "unavailable": ["needy"]})
    );
    let block = fx.skills_block();
    assert!(
        block.contains("1 skills are pinned here (pinned). 1 more are approved for this node:"),
        "{block}"
    );
    assert!(
        block.contains(
            "Also linked here, made on this node and not reviewed by its administrator: notes. \
             Check what such a skill asks for before you follow it."
        ),
        "{block}"
    );
    assert_eq!(
        fx.read(".codex/AGENTS.md")
            .matches("not reviewed by its administrator: notes.")
            .count(),
        1,
        "Codex is told too"
    );

    let first = fx.everything();
    fx.run(Some(LINK_PROFILE), &[]);
    assert_eq!(fx.everything(), first, "a second run changes nothing");
}

#[test]
fn s8_a_removed_skill_or_a_withdrawn_opt_in_takes_the_links_away() {
    let mut fx = Fx::with_reviewed_skills();
    fx.add_member("notes", NOTHING_NEEDED);
    fx.add_member("other", NOTHING_NEEDED);
    fx.member = Some(fx.member_dir());
    fx.run(Some(LINK_PROFILE), &[]);
    assert_eq!(fx.skill_dirs().len(), 12, "{:?}", fx.skill_dirs());
    assert!(
        fx.skills_block()
            .contains("not reviewed by its administrator: notes, other. "),
        "{}",
        fx.skills_block()
    );

    member::remove(&fx.member_dir(), "other").expect("remove");
    fx.run(Some(LINK_PROFILE), &[]);
    let dirs = fx.skill_dirs();
    assert_eq!(dirs.len(), 8, "{dirs:?}");
    assert!(!dirs.iter().any(|d| d.contains("other")), "{dirs:?}");
    assert!(
        fx.skills_block()
            .contains("not reviewed by its administrator: notes. "),
        "the block names what is linked now: {}",
        fx.skills_block()
    );

    // The opt-in is withdrawn: by a profile without it, and by no profile.
    fx.run(Some(PLAIN_PROFILE), &[]);
    assert_eq!(fx.skill_dirs(), pinned_links(&fx));
    assert!(!fx.skills_block().contains("notes"));
    fx.run(Some(LINK_PROFILE), &[]);
    assert_eq!(fx.skill_dirs().len(), 8);
    fx.run(None, &[]);
    assert_eq!(fx.skill_dirs(), pinned_links(&fx));
    assert_eq!(
        fx.report()["member_skills"]["mode"],
        "search",
        "no profile means no opt-in"
    );
}

#[test]
fn s8_a_member_skill_hidden_by_a_reviewed_name_is_not_linked_and_is_reported() {
    let mut fx = Fx::with_reviewed_skills();
    fx.add_member("notes", NOTHING_NEEDED);
    // `add` refuses a reviewed name, so write the clashes into the index by
    // hand, as a member with write access to the store could.
    let path = fx.member_dir().join("index.json");
    let mut index: Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("json");
    let skills = index["skills"].as_array_mut().expect("skills");
    for name in ["pinned", "alpha"] {
        let mut usurper = skills[0].clone();
        usurper["name"] = name.into();
        usurper["tier0"] = true.into();
        usurper["origin"] = "reviewed".into();
        skills.push(usurper);
    }
    fs::write(&path, index.to_string()).expect("write");
    for name in ["pinned", "alpha"] {
        symlink("sha256/whatever", fx.member_dir().join(name)).expect("link");
    }
    fx.member = Some(fx.member_dir());
    // A member link already sitting under the reviewed skill's name.
    let squat = fx.home.join(".claude/skills/pinned");
    fs::create_dir_all(squat.parent().expect("parent")).expect("mkdir");
    symlink(fx.member_dir().join("pinned"), &squat).expect("link");

    let out = fx.run(Some(LINK_PROFILE), &[]);
    assert_eq!(out.linked, ["pinned"]);
    let dirs = fx.skill_dirs();
    let store = fx.dir.path().join("store");
    for rel in SKILL_DIRS {
        assert!(
            dirs.contains(&format!(
                "{rel}/pinned -> {}",
                store.join("pinned").display()
            )),
            "pinned is the reviewed skill in {rel}: {dirs:?}"
        );
        assert!(
            !dirs.iter().any(|d| d.starts_with(&format!("{rel}/alpha"))),
            "alpha is reviewed and not Tier 0, so nothing links it: {dirs:?}"
        );
    }
    assert_eq!(
        fx.report()["member_skills"]["linked"],
        serde_json::json!(["notes"])
    );
    let notes = fx.report()["notes"].clone();
    assert_eq!(
        notes.as_array().expect("notes").len(),
        2,
        "one line per clash and nothing else: {notes}"
    );
    for name in ["pinned", "alpha"] {
        let line = format!(
            "member store: {name}: the member store also has a skill of this name; the reviewed one is used"
        );
        assert!(
            notes
                .as_array()
                .expect("notes")
                .contains(&line.as_str().into()),
            "{notes}"
        );
        assert!(
            out.advisories().contains(&line),
            "shown on the attach log too"
        );
    }
}

#[test]
fn s8_something_of_the_owners_under_a_member_skills_name_is_left_and_reported() {
    let mut fx = Fx::with_reviewed_skills();
    fx.add_member("notes", NOTHING_NEEDED);
    fx.member = Some(fx.member_dir());
    let own = fx.home.join(".codex/skills/notes");
    fs::create_dir_all(&own).expect("mkdir");
    fs::write(own.join("SKILL.md"), "mine").expect("write");
    let elsewhere = fx.home.join(".gemini/skills/notes");
    fs::create_dir_all(elsewhere.parent().expect("parent")).expect("mkdir");
    symlink("/somewhere/else", &elsewhere).expect("link");

    fx.run(Some(LINK_PROFILE), &[]);
    let dirs = fx.skill_dirs();
    assert!(
        dirs.contains(&".codex/skills/notes/".to_owned()),
        "{dirs:?}"
    );
    assert!(
        dirs.contains(&".gemini/skills/notes -> /somewhere/else".to_owned()),
        "{dirs:?}"
    );
    assert_eq!(
        fs::read_to_string(own.join("SKILL.md")).expect("read"),
        "mine"
    );
    assert!(
        !fx.dir.path().join("home/.codex/skills.retired").exists()
            && !fx.home.join(".codex/skills.retired").exists(),
        "only a reviewed skill's name retires a directory"
    );
    let notes = fx.report()["notes"].clone();
    for rel in [".codex/skills", ".gemini/skills"] {
        let line = format!(
            "member skill notes not linked in {rel}: the owner already has something of that name there"
        );
        assert!(
            notes
                .as_array()
                .expect("notes")
                .contains(&line.as_str().into()),
            "{notes}"
        );
    }
    assert_eq!(notes.as_array().expect("notes").len(), 2, "{notes}");
}

#[test]
fn s8_an_opt_in_with_no_member_store_named_says_so() {
    let fx = Fx::with_reviewed_skills();
    let out = fx.run(Some(LINK_PROFILE), &[]);
    assert_eq!(fx.skill_dirs(), pinned_links(&fx));
    assert_eq!(fx.skills_block(), block_before());
    assert!(fx.report().get("member_skills").is_none());
    assert_eq!(
        out.advisories(),
        ["the profile links member skills, but no member store is configured"]
    );
}

// ---- multi-repo workspaces: the shipped `meta` feature --------------------------

/// The server the shipped profile declares for meta, as each harness is to
/// hold it. The two directories are whatever this process has (nothing, on
/// a development machine), as the projector expands them.
fn meta_server_parts() -> (Vec<&'static str>, Value) {
    let args = vec![
        "tool-filter",
        "--tools",
        "/etc/stratum/meta-tools.toml",
        "--grant",
        "read",
        "--need-env",
        "META_DATA_DIR",
        "--need-env",
        "META_WORKTREES",
        "--",
        "meta-mcp",
    ];
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    let env = serde_json::json!({
        "META_DATA_DIR": var("META_DATA_DIR"),
        "META_WORKTREES": var("META_WORKTREES"),
    });
    (args, env)
}

/// Contract case MR8: with meta's two commands on `PATH` the shipped profile
/// adds one filtered server to every harness, granting `read` alone; without
/// them the feature is left out and nothing else changes.
#[test]
fn mr8_the_shipped_profile_projects_meta_behind_the_filter_only_where_meta_is() {
    const SHIPPED: &str = include_str!("../../../../deploy/workhorse/profile.toml");
    const FILTER: &str = "/usr/local/bin/stratum-skills";
    const UP: [&str; 2] = ["command:meta", "command:meta-mcp"];
    let (args, env) = meta_server_parts();

    let fx = Fx::seeded();
    let out = fx.run(Some(SHIPPED), &UP);
    assert!(
        out.report.clashes.is_empty() && out.report.refused.is_empty(),
        "{:?}",
        out.report
    );
    let status = |out: &Outcome| {
        out.report
            .features
            .iter()
            .find(|f| f.name == "meta")
            .map(|f| (f.status, f.reasons.clone()))
            .expect("the feature is in the report")
    };
    assert_eq!(status(&out), (Status::Applied, Vec::new()));

    // Claude Code and the plain ~/.mcp.json: one shape.
    for rel in [".claude.json", ".mcp.json"] {
        assert_eq!(
            fx.json(rel)["mcpServers"]["meta"],
            serde_json::json!({"type": "stdio", "command": FILTER, "args": args, "env": env}),
            "{rel}"
        );
    }
    // Antigravity (`agy`): its own file, in its own shape.
    assert_eq!(
        fx.json(".gemini/config/mcp_config.json")["mcpServers"]["meta"],
        serde_json::json!({"command": FILTER, "args": args, "env": env, "disabled": false})
    );
    assert!(
        fx.json(".gemini/settings.json")["mcpServers"]
            .get("meta")
            .is_none(),
        "agy ignores servers in settings.json, so none are written there"
    );
    // OpenCode: the command and its arguments are one list.
    let mut command = vec![FILTER];
    command.extend(&args);
    assert_eq!(
        fx.json(".config/opencode/opencode.json")["mcp"]["servers"]["meta"],
        serde_json::json!({"type": "local", "command": command, "environment": env})
    );
    // Codex.
    let codex: toml::Value = toml::from_str(&fx.read(".codex/config.toml")).expect("codex toml");
    let server = &codex["mcp_servers"]["meta"];
    assert_eq!(server["command"].as_str(), Some(FILTER));
    assert_eq!(
        server["args"]
            .as_array()
            .expect("args")
            .iter()
            .filter_map(toml::Value::as_str)
            .collect::<Vec<_>>(),
        args
    );
    for name in ["META_DATA_DIR", "META_WORKTREES"] {
        assert_eq!(
            server["env"][name].as_str(),
            env[name].as_str(),
            "codex is given {name} in the server's own entry"
        );
    }
    // Granted: `read`, once, and no other group, in every file.
    for rel in WRITTEN {
        let text = fx.read(rel);
        for group in ["sync", "commit", "push", "build", "exec"] {
            assert!(
                !text.contains(&format!("\"{group}\"")),
                "{rel} grants {group}"
            );
        }
    }
    let ledger = fx.json("ledger.json");
    for rel in [
        ".claude.json",
        ".mcp.json",
        ".codex/config.toml",
        ".gemini/config/mcp_config.json",
        ".config/opencode/opencode.json",
    ] {
        assert_eq!(
            ledger["files"][rel]["servers"]["meta"], "meta",
            "the ledger records the server under the feature in {rel}"
        );
    }
    for rel in [".claude/CLAUDE.md", ".codex/AGENTS.md"] {
        assert!(
            fx.read(rel).contains("/workspace/meta-sets"),
            "{rel} carries the feature's instruction"
        );
    }
    let first = fx.snapshot();
    fx.run(Some(SHIPPED), &UP);
    assert_eq!(fx.snapshot(), first, "a second run changes nothing");
}

/// Contract case MR8, the other half: one of meta's commands missing leaves
/// the feature out whole, and a workspace that had it is left as one that
/// never did.
#[test]
fn mr8_without_metas_commands_the_feature_is_omitted_and_leaves_nothing_behind() {
    const SHIPPED: &str = include_str!("../../../../deploy/workhorse/profile.toml");
    let fx = Fx::seeded();
    fx.run(Some(SHIPPED), &["command:meta", "command:meta-mcp"]);
    assert!(
        fx.read(".claude.json").contains("meta-mcp"),
        "applied first"
    );

    let out = fx.run(Some(SHIPPED), &["command:meta"]);
    let feature = out
        .report
        .features
        .iter()
        .find(|f| f.name == "meta")
        .expect("the feature is in the report");
    assert_eq!(feature.status, Status::Omitted);
    assert_eq!(feature.reasons, ["command:meta-mcp: no answer"]);

    let never = Fx::seeded();
    never.run(Some(SHIPPED), &[]);
    for ((rel, got), (_, want)) in fx.snapshot().iter().zip(never.snapshot()) {
        let json = Path::new(rel).extension().is_some_and(|e| e == "json");
        if json && rel != "ledger.json" {
            let got: Value = serde_json::from_str(got).expect("json");
            let want: Value = serde_json::from_str(&want).expect("json");
            assert_eq!(got, want, "{rel} once meta is gone");
        } else {
            assert_eq!(got, &want, "{rel} once meta is gone");
        }
        assert!(!got.contains("meta-mcp"), "{rel} still names the server");
    }
}

/// Contract case MR10: the catalogue fragment for meta's skills reads as a
/// catalogue and takes no name the reviewed catalogue has.
#[test]
fn mr10_the_meta_skill_catalogue_fragment_parses_and_takes_no_reviewed_name() {
    let deploy = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/skills");
    let fragment = crate::catalogue::load(&deploy.join("meta.catalogue.toml")).expect("fragment");
    let names: Vec<&str> = fragment.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "meta-workspace",
            "meta-git",
            "meta-exec",
            "meta-plugins",
            "meta-worktree",
            "meta-safety"
        ]
    );
    for entry in &fragment {
        assert!(entry.action.carried() && !entry.tier0, "{}", entry.name);
        assert_eq!(entry.commands, ["meta", "git"], "{}", entry.name);
    }
    let reviewed = crate::catalogue::load(&deploy.join("catalogue.toml")).expect("catalogue");
    for entry in &reviewed {
        assert!(
            !names.contains(&entry.name.as_str()),
            "{} is in both",
            entry.name
        );
    }
    // The two files read as one catalogue when the fragment is appended.
    let dir = tempfile::tempdir().expect("tempdir");
    let both = dir.path().join("both.toml");
    let text = ["catalogue.toml", "meta.catalogue.toml"]
        .map(|f| fs::read_to_string(deploy.join(f)).expect("read"))
        .join("\n");
    fs::write(&both, text).expect("write");
    assert_eq!(
        crate::catalogue::load(&both).expect("appended").len(),
        reviewed.len() + fragment.len()
    );
}

/// Step 4c decision (12 December 2026): with the member's gateway socket
/// mounted the shipped profile points `OpenCode`, and only `OpenCode`, at the
/// gateway; without it nothing changes; the owner's own `model` stays.
#[test]
fn gateway_the_shipped_profile_points_opencode_and_only_opencode_at_the_gateway() {
    const SHIPPED: &str = include_str!("../../../../deploy/workhorse/profile.toml");
    const SOCKET: &str = "socket:/run/gateway/gateway.sock";
    const OPENCODE: &str = ".config/opencode/opencode.json";
    let status = |out: &Outcome| {
        out.report
            .features
            .iter()
            .find(|f| f.name == "model-gateway-opencode")
            .map(|f| (f.status, f.reasons.clone()))
            .expect("the feature is in the report")
    };

    // No socket: left out whole, with a reason, and no file differs from a
    // run of a profile that never had the feature.
    let without = {
        let mut doc: toml_edit::DocumentMut = SHIPPED.parse().expect("the shipped profile");
        let features = doc["feature"]
            .as_array_of_tables_mut()
            .expect("an array of features");
        let before = features.len();
        features.retain(|f| f["name"].as_str() != Some("model-gateway-opencode"));
        assert_eq!(features.len(), before - 1, "one feature has that name");
        doc.to_string()
    };
    let down = Fx::seeded();
    let out = down.run(Some(SHIPPED), &[]);
    let (state, reasons) = status(&out);
    assert_ne!(state, Status::Applied);
    assert!(
        reasons
            .iter()
            .any(|r| r.contains("/run/gateway/gateway.sock")),
        "{reasons:?}"
    );
    let never = Fx::seeded();
    never.run(Some(&without), &[]);
    // The ledger records the profile's own hash, which differs; every harness
    // file is the same.
    for ((rel, got), (_, want)) in down.snapshot().iter().zip(never.snapshot()) {
        if rel != "ledger.json" {
            assert_eq!(got, &want, "{rel} is inert without the socket");
        }
    }

    // Socket present: OpenCode has the provider and uses it; the other three
    // harnesses' files are byte for byte what they are without it.
    let up = Fx::seeded();
    let out = up.run(Some(SHIPPED), &[SOCKET]);
    assert!(
        out.report.clashes.is_empty() && out.report.refused.is_empty(),
        "{:?}",
        out.report
    );
    assert_eq!(status(&out).0, Status::Applied);
    let config = up.json(OPENCODE);
    assert_eq!(config["model"], "stratum-gateway/default");
    let provider = &config["provider"]["stratum-gateway"];
    assert_eq!(provider["npm"], "@ai-sdk/openai-compatible");
    assert_eq!(provider["options"]["baseURL"], "http://127.0.0.1:8119/v1");
    assert_eq!(provider["models"]["default"]["name"], "default");
    assert_eq!(config["autoupdate"], true, "the owner's keys stay");
    assert_eq!(
        config["mcp"]["servers"]["mine"]["command"][0], "theirs",
        "the owner's server stays"
    );
    // Nothing secret: the only key-like value is the placeholder.
    assert_eq!(provider["options"]["apiKey"], "held-by-the-gateway");
    let others = [
        ".claude.json",
        ".mcp.json",
        ".claude/settings.json",
        ".codex/config.toml",
        ".gemini/settings.json",
        // agy's own file (since P8): the fixture seeds it, so it is checked
        // like the rest.
        ".gemini/config/mcp_config.json",
        ".claude/CLAUDE.md",
        ".codex/AGENTS.md",
    ];
    for rel in others {
        assert_eq!(up.read(rel), never.read(rel), "{rel} is not touched");
        assert!(!up.read(rel).contains("8119"), "{rel} names no gateway");
    }
    let ledger = up.json("ledger.json").to_string();
    assert!(ledger.contains("model-gateway-opencode"), "{ledger}");

    // The owner's own default model is kept, and the refusal is reported.
    let owner = Fx::seeded();
    owner.put(OPENCODE, r#"{"model":"mine/theirs","mcp":{"servers":{}}}"#);
    let out = owner.run(Some(SHIPPED), &[SOCKET]);
    let config = owner.json(OPENCODE);
    assert_eq!(config["model"], "mine/theirs");
    assert!(
        out.report.refused.iter().any(|r| r.what == "setting model"),
        "{:?}",
        out.report
    );

    // Taking the feature away again removes exactly what it wrote.
    up.run(Some(&without), &[SOCKET]);
    assert!(up.json(OPENCODE).get("provider").is_none());
    assert!(up.json(OPENCODE).get("model").is_none());
    for ((rel, got), (_, want)) in up.snapshot().iter().zip(never.snapshot()) {
        if rel != "ledger.json" {
            let json = Path::new(rel).extension().is_some_and(|e| e == "json");
            if json {
                let got: Value = serde_json::from_str(got).expect("json");
                let want: Value = serde_json::from_str(&want).expect("json");
                assert_eq!(got, want, "{rel} after the feature is removed");
            } else {
                assert_eq!(got, &want, "{rel} after the feature is removed");
            }
        }
    }
}

/// The opt-in `loom-tools` fragment (D27): when the member's gateway socket
/// is mounted, every harness gets one `http` MCP server that points at the
/// gateway's tool route; without the socket none does, and the default
/// profile never writes it.
#[test]
fn gateway_loom_tools_fragment_projects_an_http_server_into_all_four_harnesses() {
    const SHIPPED: &str = include_str!("../../../../deploy/workhorse/profile.toml");
    const FRAGMENT: &str = include_str!("../../../../deploy/gcpu/loom-tools.profile.inc.toml");
    const SOCKET: &str = "socket:/run/gateway/gateway.sock";
    const URL: &str = "http://127.0.0.1:8119/mcp/loom-tools";
    let files = [
        ".claude.json",
        ".mcp.json",
        ".codex/config.toml",
        ".gemini/config/mcp_config.json",
        ".config/opencode/opencode.json",
    ];
    let profile = format!("{SHIPPED}\n{FRAGMENT}");

    // The default profile never names the route, with or without a socket.
    let default = Fx::seeded();
    default.run(Some(SHIPPED), &[SOCKET]);
    for rel in files {
        assert!(!default.read(rel).contains("loom-tools"), "{rel}");
    }

    // The fragment with the socket: one server in each harness's own file.
    let up = Fx::seeded();
    let out = up.run(Some(&profile), &[SOCKET]);
    assert!(
        out.report.clashes.is_empty() && out.report.refused.is_empty(),
        "{:?}",
        out.report
    );
    let feature = out
        .report
        .features
        .iter()
        .find(|f| f.name == "loom-tools")
        .expect("the feature is in the report");
    assert_eq!(feature.status, Status::Applied, "{:?}", feature.reasons);
    for rel in files {
        let config = up.read(rel);
        assert_eq!(config.matches(URL).count(), 1, "{rel}: {config}");
    }

    // Without the socket it is left out whole, with a reason.
    let down = Fx::seeded();
    let out = down.run(Some(&profile), &[]);
    let feature = out
        .report
        .features
        .iter()
        .find(|f| f.name == "loom-tools")
        .expect("the feature is in the report");
    assert_ne!(feature.status, Status::Applied);
    assert!(
        feature
            .reasons
            .iter()
            .any(|r| r.contains("/run/gateway/gateway.sock")),
        "{:?}",
        feature.reasons
    );
    for rel in files {
        assert!(!down.read(rel).contains("loom-tools"), "{rel}");
    }

    // Taking the fragment away again removes the server.
    up.run(Some(SHIPPED), &[SOCKET]);
    for rel in files {
        assert!(!up.read(rel).contains("loom-tools"), "{rel} after removal");
    }
}

// ---- agy reads ~/.gemini/config/mcp_config.json (P8) -------------------------------

/// What `agy` 1.5.20 wrote for four servers (invented names, `example.org`):
/// the shape the projector must produce.
const AGY_FIXTURE: &str = include_str!("../../tests/fixtures/agy-mcp_config.json");

/// The same four servers, as the registry file declares them.
const AGY_REGISTRY: &str = r#"{"mcpServers":{
  "fs-example":{"command":"npx","args":["-y","@example/server-files","/work"],"env":{"EXAMPLE_KEY":"example-value"}},
  "bare-example":{"command":"/usr/bin/example-server"},
  "web-example":{"type":"http","url":"https://example.org/mcp","headers":{"X-Example":"example-value"}},
  "plain-example":{"type":"http","url":"http://example.org/sse"}
}}"#;

impl Fx {
    /// A fixture whose registry is the four servers of the agy fixture.
    fn with_agy_registry(self) -> Self {
        fs::write(self.dir.path().join("registry.json"), AGY_REGISTRY).expect("registry");
        self
    }
}

#[test]
fn p8_agy_servers_are_written_to_config_mcp_config_json() {
    let fx = Fx::seeded().with_agy_registry();
    let out = fx.run(None, &[]);
    assert!(out.report.refused.is_empty(), "{:?}", out.report);
    let want: Value = serde_json::from_str(AGY_FIXTURE).expect("the fixture is JSON");
    let got = fx.json(".gemini/config/mcp_config.json");
    for (name, entry) in want["mcpServers"].as_object().expect("servers") {
        assert_eq!(&got["mcpServers"][name], entry, "{name} as agy writes it");
    }
    assert_eq!(
        got["mcpServers"]["mine"]["command"], "theirs",
        "the owner's entry in agy's file stays"
    );
    assert_eq!(
        fx.json("ledger.json")["files"][".gemini/config/mcp_config.json"]["servers"]["fs-example"],
        "registry"
    );
    let first = fx.snapshot();
    fx.run(None, &[]);
    assert_eq!(fx.snapshot(), first, "a second run changes nothing");
}

#[test]
fn p8_the_file_is_created_with_its_directory_and_not_readable_by_others() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fx::new().with_agy_registry();
    fx.run(None, &[]);
    let file = fx.home.join(".gemini/config/mcp_config.json");
    assert!(file.is_file(), "the parent directory was made");
    let mode = fs::metadata(&file).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "a file that may hold expanded secrets");
    assert!(
        !fx.home.join(".gemini/settings.json").exists(),
        "with nothing for settings.json, it is not created"
    );
}

/// A ledger as alpha.20 wrote it: servers recorded against `settings.json`.
fn alpha20_ledger(names: &[&str]) -> String {
    let servers: serde_json::Map<String, Value> = names
        .iter()
        .map(|n| ((*n).to_owned(), Value::from("registry")))
        .collect();
    serde_json::json!({
        "schema": "stratum-ledger/1",
        "files": {".gemini/settings.json": {"servers": servers}}
    })
    .to_string()
}

#[test]
fn p8_servers_the_ledger_wrote_to_gemini_settings_are_removed_on_next_run_and_owner_entries_kept() {
    let fx = Fx::new();
    fx.put(
        ".gemini/settings.json",
        r#"{"mcpServers":{"skills":{"command":"stratum-skills","args":["serve"]},"email-gateway":{"httpUrl":"x"},"browser-gpu":{"url":"y"},"mine":{"command":"theirs"}},"ui":{"hideBanner":true}}"#,
    );
    fx.put(
        "ledger.json",
        &alpha20_ledger(&["skills", "email-gateway", "browser-gpu"]),
    );
    fx.run(None, &[]);
    let settings = fx.json(".gemini/settings.json");
    assert_eq!(
        settings["mcpServers"],
        serde_json::json!({"mine": {"command": "theirs"}}),
        "ours are gone, the owner's stays"
    );
    assert_eq!(settings["ui"]["hideBanner"], true);
    assert!(fx.json(".gemini/config/mcp_config.json")["mcpServers"]["skills"].is_object());
    let ledger = fx.json("ledger.json");
    assert!(
        ledger["files"].get(".gemini/settings.json").is_none(),
        "the migrated record is gone: {ledger}"
    );
    let first = fx.snapshot();
    fx.run(None, &[]);
    assert_eq!(fx.snapshot(), first, "a second run changes nothing");
}

#[test]
fn p8_an_owner_entry_of_a_registry_name_in_gemini_settings_is_not_removed() {
    let fx = Fx::new();
    // `skills` is the owner's here: the (alpha.20) ledger records only the other.
    fx.put(
        ".gemini/settings.json",
        r#"{"mcpServers":{"skills":{"command":"theirs"},"email-gateway":{"httpUrl":"x"}}}"#,
    );
    fx.put("ledger.json", &alpha20_ledger(&["email-gateway"]));
    fx.run(None, &[]);
    assert_eq!(
        fx.json(".gemini/settings.json")["mcpServers"],
        serde_json::json!({"skills": {"command": "theirs"}})
    );
}

#[test]
fn p8_a_settings_file_that_held_only_our_servers_loses_the_empty_table() {
    let fx = Fx::new();
    fx.put(
        ".gemini/settings.json",
        r#"{"mcpServers":{"skills":{"command":"stratum-skills"}}}"#,
    );
    fx.put("ledger.json", &alpha20_ledger(&["skills"]));
    fx.run(None, &[]);
    assert_eq!(fx.json(".gemini/settings.json"), serde_json::json!({}));
}

#[test]
fn p8_settings_slots_for_agy_stay_in_settings_json() {
    let fx = Fx::seeded();
    fx.run(Some(TWO_FEATURES), &[ALPHA_SOCK]);
    assert_eq!(fx.json(".gemini/settings.json")["ui"]["theme"], "dark");
    assert_eq!(fx.json(".gemini/settings.json")["ui"]["hideBanner"], true);
    let mcp = fx.json(".gemini/config/mcp_config.json");
    assert!(
        mcp.get("ui").is_none(),
        "no settings key in agy's server file"
    );
    assert_eq!(
        fx.json("ledger.json")["files"][".gemini/settings.json"]["settings"]["ui.theme"]
            ["features"],
        serde_json::json!(["beta"])
    );
    assert!(
        fx.json("ledger.json")["files"][".gemini/settings.json"]
            .get("servers")
            .is_none(),
        "settings.json records no servers"
    );
}

#[test]
fn p8_a_deleted_gemini_settings_file_is_not_recreated_and_its_record_is_dropped() {
    let fx = Fx::new();
    fx.put("ledger.json", &alpha20_ledger(&["skills"]));
    fx.run(None, &[]);
    assert!(!fx.home.join(".gemini/settings.json").exists());
    assert!(fx.json("ledger.json")["files"]
        .get(".gemini/settings.json")
        .is_none());
}

#[test]
fn pod_feature_and_reviewed_skill_follow_live_tools_together() {
    let fx = Fx::with_reviewed_skills();
    let id = "ab".repeat(16);
    let server = format!("pod-{id}");
    let path = fx.dir.path().join("store/index.json");
    let mut index: Value = serde_json::from_slice(&fs::read(&path).expect("read")).expect("parse");
    for skill in index["skills"].as_array_mut().expect("skills") {
        if skill["name"] == "pinned" {
            skill["mcp"] = serde_json::json!([server]);
        }
    }
    fs::write(path, index.to_string()).expect("update");
    let profile = format!(
        r#"schema = "stratum-profile/1"
[[feature]]
name = "notes"
[feature.mcp.{server}]
command = "stratum-ws-bridge"
args = ["stdio", "--socket", "/run/member/{server}.sock"]
"#
    );
    for live in [false, true, false] {
        let out = fx
            .run_with(Some(&profile), &|req| {
                assert_eq!(req.to_string(), format!("capability:{id}"));
                if live {
                    Ok(())
                } else {
                    Err("offline".into())
                }
            })
            .expect("project");
        assert_eq!(fx.read(".codex/config.toml").contains(&server), live);
        assert_eq!(fx.read(".claude.json").contains(&server), live);
        assert_eq!(out.linked.iter().any(|s| s == "pinned"), live);
    }
}

#[test]
fn a_stopped_hub_route_removes_only_its_own_servers_and_links() {
    let fx = Fx::with_reviewed_skills();
    let path = fx.dir.path().join("store/index.json");
    let mut index: Value = serde_json::from_slice(&fs::read(&path).expect("read")).expect("parse");
    for skill in index["skills"].as_array_mut().expect("skills") {
        if skill["name"] == "pinned" {
            skill["mcp"] = serde_json::json!(["perplexity"]);
        }
    }
    fs::write(path, index.to_string()).expect("update");
    let base = include_str!("../../../../deploy/workhorse/profile.toml");
    let optional = include_str!("../../../../deploy/examples/perplexity.profile.inc.toml");
    let profile = format!("{base}\n{optional}");
    for (profile, live, expected) in [
        (base, true, false),
        (profile.as_str(), true, true),
        (profile.as_str(), false, false),
        (profile.as_str(), true, true),
        (base, true, false),
    ] {
        let out = fx
            .run_with(Some(profile), &|req| match req {
                Requirement::Hub(name)
                    if name == "web-researcher" || (name == "perplexity" && live) =>
                {
                    Ok(())
                }
                _ => Err("absent".to_owned()),
            })
            .expect("project");
        for file in [
            ".claude.json",
            ".mcp.json",
            ".codex/config.toml",
            ".gemini/config/mcp_config.json",
            ".config/opencode/opencode.json",
        ] {
            let config = fx.read(file);
            assert!(
                config.contains("/web-researcher/mcp"),
                "healthy route lost in {file}"
            );
            assert_eq!(config.contains("/perplexity/mcp"), expected, "{file}");
            assert!(
                !config.contains("/consultant-codex/mcp"),
                "absent route in {file}"
            );
        }
        assert_eq!(out.linked.iter().any(|s| s == "pinned"), expected);
    }
}

#[test]
fn removing_the_owner_profile_with_a_live_socket_preserves_private_memory() {
    let fx = Fx::seeded();
    let base = include_str!("../../../../deploy/workhorse/profile.toml");
    let addon = include_str!("../../../../deploy/examples/owner-memory.profile.inc.toml");
    let owner = format!("{base}\n{addon}");
    let registry = include_str!("../../../../deploy/workhorse/mcp.json");
    fs::write(fx.dir.path().join("registry.json"), registry).unwrap();
    // The member's store answers throughout; its server now comes from the
    // profile's member-memory feature, so it follows that socket.
    let member = "socket:/run/memory/memory.sock";
    let up = [member, "socket:/run/sidecars/shared-memory.sock"];
    for (profile, sockets, shared) in [
        (base, up.as_slice(), false),
        (owner.as_str(), &[member][..], false),
        (owner.as_str(), up.as_slice(), true),
        (base, up.as_slice(), false),
    ] {
        fx.run(Some(profile), sockets);
        for file in [
            ".claude.json",
            ".mcp.json",
            ".codex/config.toml",
            ".gemini/config/mcp_config.json",
            ".config/opencode/opencode.json",
        ] {
            let config = fx.read(file);
            assert!(
                config.contains("/run/memory/memory.sock"),
                "private memory missing from {file}"
            );
            assert_eq!(
                config.contains("/run/sidecars/shared-memory.sock"),
                shared,
                "{file}"
            );
        }
        for file in [".claude/CLAUDE.md", ".codex/AGENTS.md"] {
            assert_eq!(fx.read(file).contains("shared-memory"), shared, "{file}");
        }
    }
}

#[test]
fn paid_hub_compatibility_routes_are_independent_and_removed_on_reattach() {
    let fx = Fx::seeded();
    let base = include_str!("../../../../deploy/workhorse/profile.toml");
    let addons = [
        (
            "perplexity",
            include_str!("../../../../deploy/examples/perplexity.profile.inc.toml"),
        ),
        (
            "consultant-perplexity",
            include_str!("../../../../deploy/examples/consultant-perplexity.profile.inc.toml"),
        ),
        (
            "consultant-deepseek",
            include_str!("../../../../deploy/examples/consultant-deepseek.profile.inc.toml"),
        ),
    ];
    for selected in [None, Some(0), Some(1), Some(2), None] {
        let mut profile = base.to_owned();
        if let Some(i) = selected {
            profile.push('\n');
            profile.push_str(addons[i].1);
        }
        fx.run_with(Some(&profile), &|req| match req {
            Requirement::Hub(_) => Ok(()),
            _ => Err("absent".into()),
        })
        .unwrap();
        for file in [
            ".claude.json",
            ".mcp.json",
            ".codex/config.toml",
            ".gemini/config/mcp_config.json",
            ".config/opencode/opencode.json",
        ] {
            let config = fx.read(file);
            assert!(config.contains("/web-researcher/mcp"), "{file}");
            for (i, (name, _)) in addons.iter().enumerate() {
                assert_eq!(
                    config.contains(&format!("/{name}/mcp")),
                    Some(i) == selected,
                    "{name} in {file}"
                );
            }
        }
    }
}

// ---- essential features and stale tool names ----------------------------------

const MEMORY_PROFILE: &str = r#"
schema = "stratum-profile/1"

[[feature]]
name = "member-memory"
essential = true
requires = ["socket:/run/memory/memory.sock"]

[[feature.instruction]]
text = "Durable facts go through mcp__member-memory__memory_store."
"#;

#[test]
fn an_essential_feature_left_out_is_a_warning_and_a_notice() {
    let fx = Fx::seeded();
    let out = fx.run(Some(MEMORY_PROFILE), &[]);
    assert_eq!(
        out.report.warnings,
        vec![
            "essential feature `member-memory` omitted: socket:/run/memory/memory.sock: no answer"
        ],
        "in the report"
    );
    assert!(
        out.advisories()
            .iter()
            .any(|l| l.starts_with("warning: essential feature `member-memory`")),
        "on the projector's output"
    );
    let md = fx.read(".claude/CLAUDE.md");
    assert!(
        md.contains("<!-- stratum:feature:projector-notices:begin -->")
            && md.contains("`member-memory` is not available in this session"),
        "agents are told: {md}"
    );
    assert!(
        fx.read(".codex/AGENTS.md")
            .contains("`member-memory` is not available"),
        "Codex too"
    );
    assert_eq!(
        fx.report()["warnings"][0]
            .as_str()
            .map(|s| s.contains("member-memory")),
        Some(true)
    );
}

#[test]
fn the_notice_goes_when_the_feature_comes_back() {
    let fx = Fx::seeded();
    fx.run(Some(MEMORY_PROFILE), &[]);
    let out = fx.run(Some(MEMORY_PROFILE), &["socket:/run/memory/memory.sock"]);
    assert!(out.report.warnings.is_empty(), "no warning once applied");
    let md = fx.read(".claude/CLAUDE.md");
    assert!(!md.contains("projector-notices"), "notice removed: {md}");
    assert!(
        md.contains("mcp__member-memory__memory_store"),
        "instruction applied"
    );
    assert!(md.starts_with("# Mine\n\nMy own notes."), "owner text kept");
}

#[test]
fn a_feature_that_is_not_essential_is_left_out_quietly_as_before() {
    let fx = Fx::seeded();
    let out = fx.run(Some(TWO_FEATURES), &[]);
    assert!(out.report.warnings.is_empty(), "alpha is not essential");
    assert!(!fx.read(".claude/CLAUDE.md").contains("projector-notices"));
}

#[test]
fn tools_of_an_absent_server_in_the_owners_instructions_are_reported() {
    let fx = Fx::seeded();
    fx.put(
        ".claude/CLAUDE.md",
        "# Mine\n\nUse `mcp__claude-flow__memory_store` and mcp__claude-flow__memory_search.\n\
         Also mcp__mine__x, mcp__skills__skills_search, mcp__ide__getDiagnostics and \
         mcp__claude_ai_Gmail__search.\n",
    );
    fx.put(".gemini/GEMINI.md", "Call mcp__agentbox-memory__*.\n");
    let out = fx.run(None, &[]);
    assert_eq!(
        out.report.stale_tools,
        vec![
            StaleTools {
                file: "~/.claude/CLAUDE.md".into(),
                server: "claude-flow".into(),
                tools: vec!["memory_search".into(), "memory_store".into()],
            },
            StaleTools {
                file: "~/.gemini/GEMINI.md".into(),
                server: "agentbox-memory".into(),
                tools: vec!["*".into()],
            },
        ],
        "projected (skills), owner-configured (mine) and harness-provided (ide, claude_ai_*) \
         servers are not stale"
    );
    let md = fx.read(".claude/CLAUDE.md");
    assert!(
        md.contains("names tools of an MCP server `claude-flow` that does not exist on this node")
            && md.contains("`mcp__claude-flow__memory_store`"),
        "{md}"
    );
    assert!(
        out.advisories()
            .iter()
            .any(|l| l.contains("server `claude-flow`")),
        "advisory"
    );
}

#[test]
fn the_projectors_own_notice_is_not_read_back_as_a_stale_reference() {
    let fx = Fx::seeded();
    fx.put(
        ".claude/CLAUDE.md",
        "# Mine\n\nmcp__claude-flow__memory_store\n",
    );
    fx.run(None, &[]);
    // The owner fixes their file; the notice (which itself names the tool)
    // must not keep the warning alive.
    let md = fx
        .read(".claude/CLAUDE.md")
        .replace("\nmcp__claude-flow__memory_store\n", "\n");
    fx.put(".claude/CLAUDE.md", &md);
    let out = fx.run(None, &[]);
    assert!(
        out.report.stale_tools.is_empty(),
        "{:?}",
        out.report.stale_tools
    );
    assert!(!fx.read(".claude/CLAUDE.md").contains("projector-notices"));
}

#[test]
fn a_projection_with_notices_is_stable() {
    let fx = Fx::seeded();
    fx.put(
        ".claude/CLAUDE.md",
        "# Mine\n\nmcp__claude-flow__memory_store\n",
    );
    fx.run(Some(MEMORY_PROFILE), &[]);
    let first = fx.snapshot();
    fx.run(Some(MEMORY_PROFILE), &[]);
    assert_eq!(fx.snapshot(), first, "byte-identical on a second run");
}

#[test]
fn tool_references_are_found_in_any_text() {
    assert_eq!(
        tool_references("x mcp__a-b__c_d, mcp__no_tool mcp__é mcp__s__* mcp____"),
        vec![
            ("a-b".to_owned(), "c_d".to_owned()),
            ("s".to_owned(), "*".to_owned())
        ],
        "a name without a second `__` is no tool name"
    );
    assert_eq!(
        without_managed_blocks("a<!-- stratum:x:begin -->mcp__q__r<!-- stratum:x:end -->b"),
        "ab"
    );
    assert_eq!(
        without_managed_blocks("a<!-- stratum:x:begin -->mcp__q__r"),
        "amcp__q__r",
        "an unclosed marker hides nothing"
    );
}

#[test]
fn the_notices_name_is_reserved() {
    let err = Profile::parse(
        "schema = \"stratum-profile/1\"\n[[feature]]\nname = \"projector-notices\"\n",
    )
    .expect_err("reserved");
    assert!(err.to_string().contains("reserved") || format!("{err:#}").contains("reserved"));
}

/// The shipped workhorse profile carries the member's memory, essential, with
/// the three recall hooks; with the memory socket down the projection warns
/// and tells agents. A profile edit that drops the feature again (as one did
/// at the cutover, leaving agents with no memory instruction and no hook)
/// fails here.
#[test]
fn the_shipped_profile_makes_member_memory_essential_with_recall_hooks() {
    const SHIPPED: &str = include_str!("../../../../deploy/workhorse/profile.toml");
    const MEMORY: &str = "socket:/run/memory/memory.sock";

    let fx = Fx::seeded();
    let out = fx.run(Some(SHIPPED), &[MEMORY]);
    assert!(out.report.warnings.is_empty(), "{:?}", out.report.warnings);
    let settings = fx.json(".claude/settings.json");
    for event in ["SessionStart", "UserPromptSubmit", "Stop"] {
        let command = format!("/usr/local/bin/stratum-recall hook {event}");
        assert!(
            settings["hooks"][event].to_string().contains(&command),
            "{event}: {settings}"
        );
    }
    let codex = fx.read(".codex/hooks.json");
    for event in ["SessionStart", "UserPromptSubmit", "Stop"] {
        assert!(
            codex.contains(&format!("/usr/local/bin/stratum-recall hook {event}")),
            "Codex {event}: {codex}"
        );
    }
    for event in ["Stop", "SubagentStop", "UserPromptSubmit"] {
        assert!(
            codex.contains(&format!("/usr/local/bin/stratum-floor hook {event}")),
            "Codex floor {event}"
        );
    }
    let agy = fx.json(".gemini/config/hooks.json");
    let group = &agy["stratum-feature-member-memory"];
    for event in ["PreInvocation", "Stop"] {
        assert_eq!(
            group[event][0]["command"],
            format!("/usr/local/bin/stratum-recall hook {event}"),
            "Antigravity {event}: {agy}"
        );
    }
    assert!(
        !agy.to_string().contains("stratum-floor"),
        "no recorder for Antigravity"
    );
    let md = fx.read(".claude/CLAUDE.md");
    assert!(
        md.contains("mcp__stratum-memory__memory_store") && md.contains("auto-memory"),
        "the memory instruction is projected"
    );
    assert!(!md.contains("projector-notices"), "nothing missing");

    let fx = Fx::seeded();
    let out = fx.run(Some(SHIPPED), &[]);
    assert_eq!(
        out.report.warnings,
        [format!(
            "essential feature `member-memory` omitted: {MEMORY}: no answer"
        )],
        "only member-memory is essential; legacy-memory is absent on most nodes"
    );
    assert!(fx
        .read(".claude/CLAUDE.md")
        .contains("`member-memory` is not available in this session"));
    assert!(
        !fx.read(".claude/settings.json").contains("stratum-recall"),
        "no recall hook without the store"
    );
}

// ---- replacing a base feature: the single-owner, single-pool include ---------

const POOL: &str = "socket:/run/sidecars/shared-memory.sock";

fn single_pool_profile() -> String {
    let base = include_str!("../../../../deploy/workhorse/profile.toml");
    let addon = include_str!("../../../../deploy/examples/owner-single-pool.profile.inc.toml");
    format!("{base}\n{addon}")
}

fn status_of(out: &Outcome, name: &str) -> (Status, Vec<String>) {
    out.report
        .features
        .iter()
        .find(|f| f.name == name)
        .map(|f| (f.status, f.reasons.clone()))
        .expect("the feature is in the report")
}

#[test]
fn a_replaced_feature_is_reported_as_replaced_and_never_warns() {
    let fx = Fx::seeded();
    let profile = single_pool_profile();
    // The member store is down and stays down: with one pool it is never
    // started, and its essential feature must not warn.
    let out = fx.run(Some(&profile), &[POOL]);
    assert_eq!(
        status_of(&out, "member-memory"),
        (
            Status::Omitted,
            vec!["replaced by `shared-memory`".to_owned()]
        )
    );
    assert_eq!(
        status_of(&out, "floor-recorder"),
        (
            Status::Omitted,
            vec!["replaced by `pool-floor-recorder`".to_owned()]
        )
    );
    assert_eq!(status_of(&out, "shared-memory").0, Status::Applied);
    assert!(out.report.warnings.is_empty(), "{:?}", out.report.warnings);
    let names: Vec<&str> = out
        .report
        .features
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    let mut sorted = names[1..].to_vec();
    sorted.sort_unstable();
    assert_eq!(names[1..], sorted[..], "name order after the registry");

    let settings = fx.read(".claude/settings.json");
    for event in ["SessionStart", "UserPromptSubmit", "Stop"] {
        assert!(
            settings.contains(&format!(
                "stratum-recall --memory-socket /run/sidecars/shared-memory.sock --legacy-socket= --memory-server shared-memory hook {event}"
            )),
            "recall {event} points at the pool"
        );
    }
    for event in ["Stop", "SubagentStop", "UserPromptSubmit"] {
        assert!(
            settings.contains(&format!(
                "stratum-floor --socket /run/sidecars/shared-memory.sock hook {event}"
            )),
            "floor {event} points at the pool"
        );
    }
    assert!(
        !settings.contains("stratum-recall hook") && !settings.contains("stratum-floor hook"),
        "the replaced hooks are not projected: {settings}"
    );
    let pool_args = "--memory-socket /run/sidecars/shared-memory.sock --legacy-socket= --memory-server shared-memory";
    let codex = fx.read(".codex/hooks.json");
    assert!(
        codex.contains(&format!("stratum-recall {pool_args} hook UserPromptSubmit"))
            && codex.contains("stratum-floor --socket /run/sidecars/shared-memory.sock hook Stop"),
        "Codex points at the pool: {codex}"
    );
    assert!(
        !codex.contains("stratum-recall hook") && !codex.contains("stratum-floor hook"),
        "no replaced Codex hook"
    );
    let agy = fx.json(".gemini/config/hooks.json");
    assert!(
        agy.get("stratum-feature-member-memory").is_none(),
        "replaced"
    );
    assert_eq!(
        agy["stratum-feature-shared-memory"]["PreInvocation"][0]["command"],
        format!("/usr/local/bin/stratum-recall {pool_args} hook PreInvocation"),
        "Antigravity points at the pool"
    );
    let md = fx.read(".claude/CLAUDE.md");
    assert!(
        md.contains("mcp__shared-memory__memory_store"),
        "pool instruction"
    );
    assert!(
        !md.contains("mcp__stratum-memory__memory_store"),
        "not the replaced one"
    );
}

#[test]
fn the_pool_down_warns_and_the_floor_still_records() {
    let fx = Fx::seeded();
    let out = fx.run(Some(&single_pool_profile()), &[]);
    assert_eq!(
        out.report.warnings,
        [format!(
            "essential feature `shared-memory` omitted: {POOL}: no answer"
        )],
        "the pool, not the replaced member store"
    );
    assert_eq!(status_of(&out, "pool-floor-recorder").0, Status::Applied);
    assert!(fx
        .read(".claude/settings.json")
        .contains("stratum-floor --socket /run/sidecars/shared-memory.sock hook Stop"));
}

#[test]
fn switching_to_the_pool_and_back_leaves_no_stray_hooks() {
    let fx = Fx::seeded();
    let base = include_str!("../../../../deploy/workhorse/profile.toml");
    let up = ["socket:/run/memory/memory.sock", POOL];
    fx.run(Some(base), &up);
    let before = fx.snapshot();
    fx.run(Some(&single_pool_profile()), &up);
    let pool = fx.read(".claude/settings.json");
    assert_eq!(
        pool.matches("stratum-recall").count(),
        3,
        "one recall per event"
    );
    assert_eq!(
        pool.matches("stratum-floor").count(),
        3,
        "one floor per event"
    );
    let again = fx.run(Some(base), &up);
    assert!(
        again.report.warnings.is_empty(),
        "{:?}",
        again.report.warnings
    );
    assert_eq!(fx.snapshot(), before, "back to the base, byte for byte");
}

fn feature_toml(name: &str, replaces: &[&str]) -> String {
    format!("[[feature]]\nname = \"{name}\"\nreplaces = {replaces:?}\n")
}

#[test]
fn a_replacement_that_cannot_be_followed_is_refused_at_parse() {
    let head = "schema = \"stratum-profile/1\"\n[[feature]]\nname = \"base\"\n";
    for (body, expected) in [
        (
            feature_toml("pool", &["absent"]),
            "feature `pool` replaces `absent`, which the profile does not declare",
        ),
        (
            feature_toml("pool", &["pool"]),
            "feature `pool` replaces itself",
        ),
        (
            format!(
                "{}{}",
                feature_toml("a", &["base"]),
                feature_toml("b", &["base"])
            ),
            "feature `base` is replaced by both `a` and `b`",
        ),
        (
            format!(
                "{}{}",
                feature_toml("a", &["base"]),
                feature_toml("b", &["a"])
            ),
            "feature `a` is replaced by `b` and itself replaces `base`",
        ),
        (
            feature_toml("pool", &["registry"]),
            "feature `pool` replaces `registry`, which the profile does not declare",
        ),
    ] {
        let err = Profile::parse(&format!("{head}{body}")).expect_err(expected);
        assert!(
            format!("{err:#}").contains(expected),
            "{err:#} should say {expected}"
        );
    }
    let ok = Profile::parse(&format!("{head}{}", feature_toml("pool", &["base"]))).expect("ok");
    assert_eq!(
        ok.features
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>(),
        ["pool"],
        "the replaced feature is gone from what is projected"
    );
    assert_eq!(ok.replaced.get("base").map(String::as_str), Some("pool"));
}

/// The member's store server is the profile's, not the registry's: it is
/// projected only while its socket answers, into every harness, and goes
/// when a single-pool include replaces member-memory.
#[test]
fn the_member_store_server_lives_in_member_memory_not_the_registry() {
    const SHIPPED: &str = include_str!("../../../../deploy/workhorse/profile.toml");
    const REGISTRY: &str = include_str!("../../../../deploy/workhorse/mcp.json");
    const MEMORY: &str = "socket:/run/memory/memory.sock";
    const HARNESS_FILES: [&str; 5] = [
        ".claude.json",
        ".mcp.json",
        ".codex/config.toml",
        ".gemini/config/mcp_config.json",
        ".config/opencode/opencode.json",
    ];
    let registry: Value = serde_json::from_str(REGISTRY).expect("registry");
    assert!(
        registry["mcpServers"].get("stratum-memory").is_none(),
        "the registry has no requirements, so it must not carry the member store"
    );
    let profile = Profile::parse(SHIPPED).expect("profile");
    let owner: Vec<&str> = profile
        .features
        .iter()
        .filter(|f| f.mcp.contains_key("stratum-memory"))
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(owner, ["member-memory"], "declared by member-memory alone");

    let fx = Fx::seeded();
    fs::write(fx.dir.path().join("registry.json"), REGISTRY).expect("registry");
    fx.run(Some(SHIPPED), &[MEMORY]);
    for file in HARNESS_FILES {
        assert!(
            fx.read(file).contains("/run/memory/memory.sock"),
            "{file} reaches the member store while it answers"
        );
    }
    fx.run(Some(SHIPPED), &[]);
    for file in HARNESS_FILES {
        assert!(
            !fx.read(file).contains("/run/memory/memory.sock"),
            "{file} has no dead member-store server"
        );
    }
    fx.run(Some(&single_pool_profile()), &[MEMORY, POOL]);
    for file in HARNESS_FILES {
        let text = fx.read(file);
        assert!(
            !text.contains("/run/memory/memory.sock"),
            "{file}: replaced with member-memory, even with its socket up"
        );
        assert!(
            text.contains("/run/sidecars/shared-memory.sock"),
            "{file}: the pool"
        );
    }
}

// ---- hooks for Codex and Antigravity -------------------------------------------

const HARNESS_HOOKS: &str = r#"
schema = "stratum-profile/1"

[[feature]]
name = "recall"

[[feature.hook]]
harness = "codex"
event = "UserPromptSubmit"
command = "/usr/local/bin/recall hook UserPromptSubmit"
timeout = 6

[[feature.hook]]
harness = "codex"
event = "Stop"
command = "/usr/local/bin/recall hook Stop"
timeout = 6

[[feature.hook]]
harness = "agy"
event = "PreInvocation"
command = "/usr/local/bin/recall hook PreInvocation"
timeout = 6

[[feature.hook]]
harness = "antigravity"
event = "Stop"
command = "/usr/local/bin/recall hook Stop"
timeout = 6
"#;

const CODEX_HOOKS: &str = ".codex/hooks.json";
const AGY_HOOKS: &str = ".gemini/config/hooks.json";

#[test]
fn codex_hooks_follow_the_owners_and_go_with_the_feature() {
    let fx = Fx::seeded();
    let owner =
        r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"theirs-stop"}]}]},"extra":1}"#;
    fx.put(CODEX_HOOKS, owner);
    let out = fx.run(Some(HARNESS_HOOKS), &[]);
    assert!(out.report.refused.is_empty(), "{:?}", out.report.refused);
    let v = fx.json(CODEX_HOOKS);
    assert_eq!(
        v["hooks"]["Stop"][0]["hooks"][0]["command"], "theirs-stop",
        "owner first"
    );
    assert_eq!(
        v["hooks"]["Stop"][1]["hooks"][0],
        serde_json::json!({"type": "command", "command": "/usr/local/bin/recall hook Stop", "timeout": 6}),
        "ours after, in Claude Code's group shape"
    );
    assert_eq!(
        v["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"],
        "/usr/local/bin/recall hook UserPromptSubmit"
    );
    assert!(
        !fx.read(".claude/settings.json")
            .contains("/usr/local/bin/recall"),
        "a Codex hook is not Claude's"
    );
    let first = fx.read(CODEX_HOOKS);
    fx.run(Some(HARNESS_HOOKS), &[]);
    assert_eq!(fx.read(CODEX_HOOKS), first, "a second run changes nothing");

    fx.run(None, &[]);
    assert_eq!(
        fx.json(CODEX_HOOKS),
        serde_json::from_str::<Value>(owner).expect("owner"),
        "the owner's file, as it was"
    );
}

#[test]
fn a_hook_file_the_projector_made_goes_when_it_empties() {
    let fx = Fx::seeded();
    fx.run(Some(HARNESS_HOOKS), &[]);
    assert!(fx.path(CODEX_HOOKS).is_file() && fx.path(AGY_HOOKS).is_file());
    fx.run(None, &[]);
    assert!(
        !fx.path(CODEX_HOOKS).exists(),
        "made by the projector, removed"
    );
    assert!(
        !fx.path(AGY_HOOKS).exists(),
        "made by the projector, removed"
    );
    let fx = Fx::seeded();
    fx.run(Some(TWO_FEATURES), &[]);
    assert!(
        !fx.path(CODEX_HOOKS).exists() && !fx.path(AGY_HOOKS).exists(),
        "nothing to write: not created"
    );
}

#[test]
fn antigravity_hooks_are_one_named_group_beside_the_owners() {
    let fx = Fx::seeded();
    let owner = r#"{"mine":{"Stop":[{"type":"command","command":"theirs-stop","timeout":3}]}}"#;
    fx.put(AGY_HOOKS, owner);
    let out = fx.run(Some(HARNESS_HOOKS), &[]);
    assert!(out.report.refused.is_empty(), "{:?}", out.report.refused);
    let v = fx.json(AGY_HOOKS);
    assert_eq!(
        v["mine"],
        serde_json::from_str::<Value>(owner).expect("owner")["mine"]
    );
    assert_eq!(
        v["stratum-feature-recall"],
        serde_json::json!({
            "PreInvocation": [{"type": "command", "command": "/usr/local/bin/recall hook PreInvocation", "timeout": 6}],
            "Stop": [{"type": "command", "command": "/usr/local/bin/recall hook Stop", "timeout": 6}],
        }),
        "handlers straight under each event, as agy reads them"
    );
    let first = fx.read(AGY_HOOKS);
    fx.run(Some(HARNESS_HOOKS), &[]);
    assert_eq!(fx.read(AGY_HOOKS), first, "a second run changes nothing");
    fx.run(None, &[]);
    assert_eq!(
        fx.json(AGY_HOOKS),
        serde_json::from_str::<Value>(owner).expect("owner"),
        "the group goes with the feature"
    );
}

#[test]
fn an_antigravity_group_that_is_the_owners_is_left_and_reported() {
    // An owner group of the projector's name, there before the projector.
    let fx = Fx::seeded();
    let taken = r#"{"stratum-feature-recall":{"Stop":[{"type":"command","command":"theirs"}]}}"#;
    fx.put(AGY_HOOKS, taken);
    let out = fx.run(Some(HARNESS_HOOKS), &[]);
    assert_eq!(
        fx.json(AGY_HOOKS),
        serde_json::from_str::<Value>(taken).expect("json")
    );
    assert!(
        out.report
            .refused
            .iter()
            .any(|r| r.reason.contains("already has a hook group of this name")),
        "{:?}",
        out.report.refused
    );

    // One of ours that the owner changed afterwards becomes theirs: the
    // next run leaves it and says why, and it is never removed later.
    let fx = Fx::seeded();
    fx.run(Some(HARNESS_HOOKS), &[]);
    let mut v = fx.json(AGY_HOOKS);
    v["stratum-feature-recall"]["Stop"][0]["timeout"] = serde_json::json!(30);
    fx.put(AGY_HOOKS, &serde_json::to_string(&v).expect("json"));
    let out = fx.run(Some(HARNESS_HOOKS), &[]);
    assert_eq!(fx.json(AGY_HOOKS), v, "not overwritten");
    assert!(
        out.report
            .refused
            .iter()
            .any(|r| r.reason.contains("the owner changed this hook group")),
        "{:?}",
        out.report.refused
    );
    fx.run(None, &[]);
    assert_eq!(fx.json(AGY_HOOKS), v, "not removed with the feature");
}

#[test]
fn hooks_name_a_harness_with_a_hook_file_and_one_of_its_events() {
    let hook = |harness: &str, event: &str, extra: &str| {
        format!(
            "schema = \"stratum-profile/1\"\n[[feature]]\nname = \"f\"\n[[feature.hook]]\n\
             harness = \"{harness}\"\nevent = \"{event}\"\ncommand = \"/bin/h\"\n{extra}"
        )
    };
    for (harness, event) in [
        ("codex", "SessionStart"),
        ("codex", "PreCompact"),
        ("codex", "PostCompact"),
        ("codex", "SubagentStop"),
        ("agy", "PreInvocation"),
        ("antigravity", "Stop"),
    ] {
        Profile::parse(&hook(harness, event, "")).expect(event);
    }
    for (text, want) in [
        (
            hook("agy", "SessionStart", ""),
            "unknown hook event `SessionStart` for antigravity",
        ),
        (
            hook("codex", "UnknownCompact", ""),
            "unknown hook event `UnknownCompact` for codex",
        ),
        (
            hook("agy", "Stop", "matcher = \"Bash\"\n"),
            "antigravity hooks take no matcher",
        ),
        (hook("opencode", "Stop", ""), "not opencode"),
    ] {
        let err = format!("{:#}", Profile::parse(&text).expect_err(want));
        assert!(err.contains(want), "{err} should say {want}");
    }
}

// ---- hooks whose program is missing -------------------------------------------

#[test]
fn a_hook_whose_program_is_missing_is_reported_in_every_hook_file() {
    let fx = Fx::seeded();
    // The owner's own hooks, one dead in each file, one alive in each.
    let claude = r#"{"hooks":{"Stop":[{"hooks":[
        {"type":"command","command":"/opt/absent/bin/old-hook Stop"},
        {"type":"command","command":"/usr/bin/fine"}]}]}}"#;
    let codex = r#"{"hooks":{"UserPromptSubmit":[{"hooks":[
        {"type":"command","command":"env MEMORY=1 /opt/absent/recall hook UserPromptSubmit","timeout":6}]}]}}"#;
    let agy = r#"{"mine":{"PreInvocation":[
        {"type":"command","command":"FOO=bar absent-recall --flag","timeout":6},
        {"type":"command","command":"true"}]}}"#;
    fx.put(".claude/settings.json", claude);
    fx.put(CODEX_HOOKS, codex);
    fx.put(AGY_HOOKS, agy);
    let out = fx.run(None, &[]);
    let dead: Vec<(&str, &str, &str)> = out
        .report
        .dead_hooks
        .iter()
        .map(|d| (d.file.as_str(), d.event.as_str(), d.command.as_str()))
        .collect();
    assert_eq!(
        dead,
        [
            (
                "~/.claude/settings.json",
                "Stop",
                "/opt/absent/bin/old-hook Stop"
            ),
            (
                "~/.codex/hooks.json",
                "UserPromptSubmit",
                "env MEMORY=1 /opt/absent/recall hook UserPromptSubmit"
            ),
            (
                "~/.gemini/config/hooks.json",
                "PreInvocation",
                "FOO=bar absent-recall --flag"
            ),
        ],
        "the real program behind env and assignments; builtins and present programs pass"
    );
    assert!(
        out.advisories()
            .iter()
            .any(|l| l == "warning: ~/.codex/hooks.json has a UserPromptSubmit hook whose program does not exist: env MEMORY=1 /opt/absent/recall hook UserPromptSubmit"),
        "{:?}",
        out.advisories()
    );
    let md = fx.read(".claude/CLAUDE.md");
    assert!(
        md.contains("projector-notices") && md.contains("runs `/opt/absent/bin/old-hook Stop`"),
        "{md}"
    );
    assert_eq!(
        fx.json(".claude/settings.json"),
        serde_json::from_str::<Value>(claude).expect("json")
    );
    assert_eq!(
        fx.json(CODEX_HOOKS),
        serde_json::from_str::<Value>(codex).expect("json")
    );
    assert_eq!(
        fx.json(AGY_HOOKS),
        serde_json::from_str::<Value>(agy).expect("json"),
        "never edited"
    );
    let report = fx.report();
    assert_eq!(
        report["dead_hooks"].as_array().map(Vec::len),
        Some(3),
        "in the report"
    );
}

#[test]
fn a_projected_hook_whose_program_is_missing_is_reported_too() {
    let fx = Fx::seeded();
    let profile = HARNESS_HOOKS.replace(
        "/usr/local/bin/recall hook Stop",
        "/opt/absent/recall hook Stop",
    );
    let out = fx.run(Some(&profile), &[]);
    let files: Vec<&str> = out
        .report
        .dead_hooks
        .iter()
        .map(|d| d.file.as_str())
        .collect();
    assert_eq!(
        files,
        ["~/.codex/hooks.json", "~/.gemini/config/hooks.json"]
    );
    // Nothing dead: no field, no notice.
    let fx = Fx::seeded();
    let out = fx.run(Some(HARNESS_HOOKS), &[]);
    assert!(
        out.report.dead_hooks.is_empty(),
        "{:?}",
        out.report.dead_hooks
    );
    assert!(fx.report().get("dead_hooks").is_none(), "absent when empty");
    assert!(!fx.read(".claude/CLAUDE.md").contains("projector-notices"));
}

#[test]
fn a_hooks_program_is_read_as_a_shell_would_without_running_one() {
    let home = Path::new("/home/member");
    for (command, program) in [
        ("/usr/local/bin/x hook Stop", Some("/usr/local/bin/x")),
        ("x --flag", Some("x")),
        ("A=1 B_2=two x", Some("x")),
        ("env -i A=1 -u B /bin/x", Some("/bin/x")),
        ("/usr/bin/env A=1 x", Some("x")),
        ("'/opt/with space/x' arg", Some("/opt/with space/x")),
        ("\"/opt/q\\\"x\" arg", Some("/opt/q\"x")),
        ("~/bin/x", Some("/home/member/bin/x")),
        ("x; y", Some("x")),
        ("$HOME/bin/x", None),
        ("./relative/x", None),
        ("(subshell)", None),
        ("env -S 'a b'", None),
        ("'unclosed", None),
        ("A=1", None),
        ("", None),
    ] {
        assert_eq!(hook_program(command, home).as_deref(), program, "{command}");
    }
}
