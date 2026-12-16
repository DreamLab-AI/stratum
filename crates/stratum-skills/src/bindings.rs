//! Compose reviewed member application bindings with the operator's base profile.
use crate::{
    catalogue::{self, Action, Entry},
    profile::{pod_server, Profile, SCHEMA},
};
use anyhow::{ensure, Context, Result};
use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

pub(crate) struct Bindings {
    pub(crate) source: PathBuf,
    pub(crate) entries: Vec<Entry>,
    pub(crate) profile: String,
}

impl Bindings {
    pub(crate) fn load(dir: &Path, base: &Path, catalogue: &[Entry]) -> Result<Self> {
        let entries = catalogue::load(&dir.join("catalogue.toml"))?;
        ensure!(!entries.is_empty(), "empty application bindings");
        let base = fs::read_to_string(base)?;
        let original = Profile::parse(&base)?;
        let mut servers = BTreeSet::new();
        let mut features = String::new();
        for entry in &entries {
            let name = &entry.name;
            ensure!(
                !catalogue.iter().any(|e| e.name == *name),
                "{name}: already in base catalogue"
            );
            let [server] = entry.mcp.as_slice() else {
                anyhow::bail!("{name}: expected a single pod server")
            };
            ensure!(
                entry.action == Action::Keep
                    && entry.class == "sidecar"
                    && entry.tier0
                    && entry.commands.is_empty()
                    && entry.sidecars.is_empty()
                    && entry.credentials.is_empty()
                    && entry.egress_hosts.is_empty()
                    && entry.rewrites.is_empty()
                    && entry.merge_into.is_empty()
                    && pod_server(server).is_some(),
                "{name}: invalid application binding"
            );
            ensure!(
                servers.insert(server)
                    && !original.features.iter().any(|f| f.mcp.contains_key(server))
                    && !catalogue.iter().any(|e| e.mcp.contains(server)),
                "{server}: installation already bound"
            );
            write!(
                features,
                r#"
[[feature]]
name = "{name}"
[feature.mcp.{server}]
command = "/usr/local/bin/stratum-ws-bridge"
args = ["stdio", "--socket", "/run/member-apps/{server}.sock"]
"#
            )?;
        }
        // A binding may introduce only the corresponding private bridge, never
        // arbitrary commands, hooks, or additional assistant settings.
        let expected = format!("schema = \"{SCHEMA}\"\n{features}");
        let supplied = fs::read_to_string(dir.join("profile.toml"))?;
        ensure!(
            toml::from_str::<toml::Value>(&expected)? == toml::from_str::<toml::Value>(&supplied)?,
            "binding profile does not match its catalogue and private sockets"
        );
        let profile = format!("{base}\n{features}");
        Profile::parse(&profile).context("combined workspace profile")?;
        Ok(Self {
            source: dir.join("skills"),
            entries,
            profile,
        })
    }
}
