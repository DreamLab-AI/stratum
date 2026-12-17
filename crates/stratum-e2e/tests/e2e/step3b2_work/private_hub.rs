//! The workspace has a socket and a reviewed store. Only the host hub gets
//! the path to the signing key. Use temporary directories for all three.
use crate::support::{
    binaries::{binaries, cargo_bins},
    eventually,
    process::Proc,
    ORIGIN,
};
use std::{
    fs,
    io::Write,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

#[derive(Clone, Copy)]
pub(super) enum State {
    Ready,
    Unavailable,
}

pub(super) struct PrivateHub {
    _hub: Proc,
    dir: tempfile::TempDir,
    bridge: PathBuf,
    skills: PathBuf,
    server: String,
    control: Option<String>,
}

impl PrivateHub {
    pub(super) fn start(key: &Path, gate: SocketAddr, id: &str, worker: &Path) -> Self {
        let tools = cargo_bins(&["stratum-hub", "stratum-skills", "stratum-egress"])
            .expect("workspace tools");
        let tool = |name: &str| {
            tools
                .iter()
                .find(|(n, _)| n == name)
                .expect("tool")
                .1
                .clone()
        };
        let dir = tempfile::tempdir_in("/tmp").expect("private hub");
        let root = dir.path();
        let sockets = root.join("apps");
        let server = format!("pod-{id}");
        let config = root.join("hub.toml");
        let args = serde_json::json!([
            "app",
            "mcp",
            id,
            "--origin",
            ORIGIN,
            "--connect",
            gate.to_string(),
            "--key-file",
            key
        ]);
        fs::write(
            &config,
            format!(
                r#"socket_dir = {}
socket_mode = "600"
[[server]]
name = "{server}"
kind = "per_connection"
command = {}
args = {args}
max_connections = 4
"#,
                serde_json::json!(sockets),
                serde_json::json!(binaries().stratum)
            ),
        )
        .expect("hub config");
        let mut cmd = Command::new(tool("stratum-hub"));
        cmd.arg("--config").arg(config).env_clear();
        let mut hub = Proc::spawn("private-hub", cmd, root);
        eventually("private socket", super::JOB, || {
            assert!(hub.exited().is_none(), "{}", hub.logs());
            sockets
                .join(format!("{server}.sock"))
                .exists()
                .then_some(())
        });
        let this = Self {
            _hub: hub,
            dir,
            bridge: tool("stratum-ws-bridge"),
            skills: tool("stratum-skills"),
            server,
            control: std::env::var("STRATUM_TEST_WORKSPACE_CONTROL").ok(),
        };
        this.build_store(id, worker);
        this
    }

    #[expect(
        clippy::print_stdout,
        reason = "the package verifier checks this captured test output against the pinned build digest"
    )]
    fn build_store(&self, id: &str, worker: &Path) {
        let root = self.dir.path();
        fs::write(root.join("base.toml"), "skill = []").expect("base catalogue");
        fs::write(root.join("profile.toml"), "schema='stratum-profile/1'").expect("base profile");
        fs::write(root.join("mcp.json"), r#"{"mcpServers":{}}"#).expect("registry");
        if let Some(program) = std::env::var_os("STRATUM_TEST_SIDECAR_BINDER")
            .filter(|_| worker.file_name().is_some_and(|name| name == "worker"))
        {
            // Synthetic installation, no deploy or grant. Verify the approved
            // fixture's own packaging path in place of the minimal example.
            let package = worker.parent().expect("package directory");
            let digest = super::sha256_hex(
                &fs::read(package.join("build.json")).expect("fixture build record"),
            );
            let output = Command::new(program)
                .arg("bind")
                .arg(root.join("bound"))
                .arg(package)
                .arg(&digest)
                .arg(id)
                .output()
                .expect("run trusted binding tool");
            assert!(output.status.success(), "{output:?}");
            println!("bound sidecar build {digest}");
        } else {
            self.example_binding();
        }
        let source = if self.control.is_some() {
            let source = PathBuf::from(
                std::env::var_os("STRATUM_TEST_WORKSPACE_SKILLS")
                    .expect("project skills directory"),
            );
            let deploy = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/workhorse");
            for (from, to) in [
                (source.join("catalogue.toml"), "base.toml"),
                (deploy.join("profile.toml"), "profile.toml"),
                (deploy.join("mcp.json"), "mcp.json"),
            ] {
                fs::copy(from, root.join(to)).expect("workspace input");
            }
            source
        } else {
            PathBuf::from(".")
        };
        self.skills(&[
            "build",
            "--strict",
            "--source",
            source.to_str().expect("source"),
            "--catalogue",
            "base.toml",
            "--bindings",
            "bound",
            "--base-profile",
            "profile.toml",
            "--out",
            "store",
        ]);
    }

    // The binding adds one Tier 0 skill. Existing workflows may also use
    // that installation and have other, independent prerequisites.
    fn check_binding(&self, report: &serde_json::Value, state: State) -> String {
        let ready = matches!(state, State::Ready);
        let index: serde_json::Value = serde_json::from_slice(
            &fs::read(self.dir.path().join("store/index.json")).expect("store index"),
        )
        .expect("decode index");
        let entries = report["skills"].as_array().expect("skill statuses");
        let mut bound = None;
        for entry in index["skills"].as_array().expect("skills") {
            let dependencies: Vec<_> = entry["mcp"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m.as_str())
                .filter(|m| m.split('/').next() == Some(self.server.as_str()))
                .collect();
            if dependencies.is_empty() {
                continue;
            }
            let name = entry["name"].as_str().expect("skill name");
            let status = entries
                .iter()
                .find(|item| item["name"] == name)
                .expect("skill status");
            for dependency in dependencies {
                let prefix = format!("mcp {dependency}:");
                let missing = status["missing"]
                    .as_array()
                    .expect("requirements")
                    .iter()
                    .any(|m| m.as_str().is_some_and(|text| text.starts_with(&prefix)));
                assert_eq!(
                    missing, !ready,
                    "incorrect installation status for {name}: {status}"
                );
            }
            if self
                .dir
                .path()
                .join("bound/skills")
                .join(name)
                .join("SKILL.md")
                .is_file()
            {
                assert_eq!(status["available"], ready, "{status}");
                assert!(
                    bound.replace(name.to_owned()).is_none(),
                    "multiple package skills"
                );
            }
        }
        bound.expect("missing package skill for this installation")
    }

    fn example_binding(&self) {
        let root = self.dir.path();
        let server = &self.server;
        fs::create_dir_all(root.join("bound/skills/review")).expect("binding directory");
        let skill = "---\nname: review\ndescription: Inspect a test document.\n---\nUse the approved installation.";
        fs::write(root.join("bound/skills/review/SKILL.md"), skill).expect("skill");
        let catalogue = format!(
            r"[[skill]]
name='review'
class='sidecar'
tier0=true
action='keep'
mcp=['{server}']
"
        );
        fs::write(root.join("bound/catalogue.toml"), catalogue).expect("binding catalogue");
        fs::write(
            root.join("bound/profile.toml"),
            format!(
                r"schema='stratum-profile/1'
[[feature]]
name='review'
[feature.mcp.{server}]
command='/usr/local/bin/stratum-ws-bridge'
args=['stdio','--socket','/run/member-apps/{server}.sock']
"
            ),
        )
        .expect("binding profile");
    }

    fn skills(&self, args: &[&str]) {
        let output = Command::new(&self.skills)
            .env_clear()
            .current_dir(self.dir.path())
            .args(args)
            .output()
            .expect("skills");
        assert!(output.status.success(), "{output:?}");
    }

    #[expect(
        clippy::print_stdout,
        reason = "workspace verification checks all four projections"
    )]
    pub(super) fn assert_available(&self, state: State) {
        let ready = matches!(state, State::Ready);
        let root = self.dir.path();
        self.skills(&[
            "check",
            "--store",
            "store",
            "--member-apps",
            "apps",
            "--mcp",
            "mcp.json",
            "--json",
            "check.json",
        ]);
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("check.json")).expect("read check"))
                .expect("decode check");
        let name = self.check_binding(&report, state);
        let home = root.join("home");
        fs::create_dir_all(&home).expect("create home");
        self.skills(&[
            "project",
            "--home",
            home.to_str().expect("home path"),
            "--store",
            root.join("store").to_str().expect("store path"),
            "--mcp",
            "mcp.json",
            "--profile",
            "store/profile.toml",
            "--member-apps",
            "apps",
            "--state",
            "ledger.json",
        ]);

        for (path, skills) in [
            (".claude.json", ".claude/skills"),
            (".codex/config.toml", ".codex/skills"),
            (".gemini/config/mcp_config.json", ".gemini/skills"),
            (".config/opencode/opencode.json", ".config/opencode/skill"),
        ] {
            if let Some(control) = &self.control {
                assert_ne!(control, &name, "control must be a separate shared skill");
                assert!(
                    home.join(skills).join(control).join("SKILL.md").is_file(),
                    "missing shared skill {skills}/{control}"
                );
            }
            let link = home.join(skills).join(&name);
            assert_eq!(link.is_symlink(), ready, "{skills}/{name}");
            assert_eq!(
                link.join("SKILL.md").is_file(),
                ready,
                "{skills}/{name}/SKILL.md"
            );
            let config = fs::read_to_string(home.join(path)).unwrap_or_default();
            assert_eq!(config.contains(&self.server), ready, "{path}: {config}");
            assert!(!config.contains("--key-file"), "signing key path in {path}");
        }
        if let Some(control) = &self.control {
            println!("workspace control {control} with {name} ready={ready}");
        }
    }

    pub(super) fn session(&self) -> std::io::BufReader<std::os::unix::net::UnixStream> {
        let peer = std::os::unix::net::UnixStream::connect(
            self.dir.path().join(format!("apps/{}.sock", self.server)),
        )
        .expect("connect to private hub");
        peer.set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .expect("read deadline");
        peer.set_write_timeout(Some(std::time::Duration::from_secs(10)))
            .expect("write deadline");
        std::io::BufReader::new(peer)
    }

    pub(super) fn invoke(&self, frames: &[u8]) -> Output {
        let mut bridge = Command::new(&self.bridge)
            .env_clear()
            .args(["stdio", "--socket"])
            .arg(self.dir.path().join(format!("apps/{}.sock", self.server)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("workspace bridge");
        bridge
            .stdin
            .take()
            .expect("bridge stdin")
            .write_all(frames)
            .expect("write MCP frames");
        let out = bridge.wait_with_output().expect("bridge output");
        assert!(out.status.success(), "{out:?}");
        out
    }
}
