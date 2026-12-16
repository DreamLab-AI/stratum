//! Read one bounded, local hub health snapshot per projection or discovery pass.
//! Never invoke a server command or follow a URL from a profile.

use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::profile::{Profile, Requirement};

/// Names whose availability is controlled by a resident hub route.
pub(crate) fn routes(profile: &Profile) -> BTreeSet<String> {
    profile
        .features
        .iter()
        .flat_map(|feature| &feature.requires)
        .filter_map(|r| match r {
            Requirement::Hub(name) => Some(name.clone()),
            _ => None,
        })
        .collect()
}

/// Prefer the same combined member profile used at attach.
pub(crate) fn load(store: &Path, explicit: Option<&Path>) -> Result<BTreeSet<String>> {
    let bound = store.join("profile.toml");
    let path = explicit.unwrap_or_else(|| {
        if bound.is_file() {
            &bound
        } else {
            Path::new("/etc/stratum/profile.toml")
        }
    });
    if explicit.is_none() && !path.try_exists()? {
        return Ok(BTreeSet::new());
    }
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    Ok(routes(&Profile::parse(&text)?))
}

#[derive(Deserialize)]
struct Health {
    ok: bool,
    servers: Vec<Service>,
}

#[derive(Deserialize)]
struct Service {
    name: String,
    kind: String,
    running: Option<bool>,
}

fn residents(bytes: &[u8]) -> Result<BTreeSet<String>, &'static str> {
    let data: Health = serde_json::from_slice(bytes).map_err(|_| "invalid hub health response")?;
    if !data.ok {
        return Err("hub unhealthy");
    }
    let mut names = BTreeSet::new();
    let mut running = BTreeSet::new();
    for s in data.servers {
        if !names.insert(s.name.clone()) {
            return Err("duplicate hub service");
        }
        if s.kind == "resident" && s.running == Some(true) {
            running.insert(s.name);
        }
    }
    Ok(running)
}

fn fetch(sidecars: &Path) -> Result<BTreeSet<String>, &'static str> {
    // Both workspace images ship curl. Ignore user configuration and proxies.
    let response = Command::new("curl")
        .args([
            "-q",
            "--silent",
            "--noproxy",
            "*",
            "--max-time",
            "1",
            "--max-filesize",
            "65536",
            "--unix-socket",
        ])
        .arg(sidecars.join("stratum-hub-9720.sock"))
        .args(["--write-out", "%{http_code}", "http://localhost/healthz"])
        .output()
        .map_err(|_| "cannot run curl for hub health")?;
    if !response.status.success() {
        return Err("hub health request failed");
    }
    let body = response
        .stdout
        .strip_suffix(b"200")
        .ok_or("hub health did not return 200")?;
    residents(body)
}

/// Cache both successes and failures. No work unless a route is required.
#[derive(Default)]
pub(crate) struct Snapshot(OnceCell<Result<BTreeSet<String>, &'static str>>);

impl Snapshot {
    pub(crate) fn require(&self, sidecars: &Path, name: &str) -> Result<(), String> {
        match self.0.get_or_init(|| fetch(sidecars)) {
            Ok(ready) if ready.contains(name) => Ok(()),
            Ok(_) => Err(format!("hub resident {name} absent or stopped")),
            Err(why) => Err((*why).to_owned()),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;
    use std::time::Duration;

    pub(crate) fn respond(listener: UnixListener, requests: usize) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            for _ in 0..requests {
                let (mut stream, _) = listener.accept().expect("accept");
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .expect("set timeout");
                let mut buf = [0; 2048];
                let mut n = 0;
                while !buf[..n].ends_with(b"\r\n\r\n") {
                    let got = stream.read(&mut buf[n..]).expect("read");
                    assert_ne!(got, 0, "incomplete request");
                    n += got;
                }
                assert!(
                    buf.starts_with(b"GET /healthz HTTP/1.1\r\n"),
                    "unexpected path"
                );
                let data = r#"{"ok":true,"servers":[{"name":"perplexity","kind":"resident","running":true},{"name":"b","kind":"resident","running":true}]}"#;
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{data}",
                    data.len()
                )
                .expect("reply");
            }
        })
    }

    #[test]
    fn accepts_only_running_residents_in_a_successful_unambiguous_response() {
        let data = br#"{"ok":true,"servers":[
            {"name":"a","kind":"resident","running":true},
            {"name":"b","kind":"resident","running":false},
            {"name":"c","kind":"per_connection","running":true},
            {"name":"d","kind":"resident"}]}"#;
        assert_eq!(residents(data), Ok(BTreeSet::from(["a".to_owned()])));
        for bad in [
            "not JSON",
            r#"{"ok":false,"servers":[]}"#,
            r#"{"ok":true,"servers":[{"name":"a","kind":"resident","running":"true"}]}"#,
            r#"{"ok":true,"servers":[{"name":"a","kind":"resident"},{"name":"a","kind":"resident","running":true}]}"#,
        ] {
            assert!(residents(bad.as_bytes()).is_err(), "accepted {bad}");
        }
    }

    #[test]
    fn one_socket_request_per_snapshot_even_after_failure() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("stratum-hub-9720.sock");
        let absent = Snapshot::default();
        assert!(absent.require(dir.path(), "a").is_err(), "missing hub");
        let listener = UnixListener::bind(path).expect("bind");
        assert!(
            absent.require(dir.path(), "a").is_err(),
            "retry on same pass"
        );
        let worker = respond(listener, 1);
        let now = Snapshot::default();
        assert_eq!(now.require(dir.path(), "perplexity"), Ok(()));
        worker.join().expect("server");
        assert_eq!(now.require(dir.path(), "b"), Ok(()));
        assert!(now.require(dir.path(), "c").is_err(), "absent route");
        assert!(
            Snapshot::default().require(dir.path(), "b").is_err(),
            "next pass must recheck"
        );
    }

    #[test]
    fn route_must_match_profile_server_and_destination() {
        let valid = r#"schema="stratum-profile/1"
[[feature]]
name="search"
requires=["hub:search"]
[feature.mcp.search]
type="http"
url="http://stratum-hub:9720/search/mcp"
"#;
        assert_eq!(
            routes(&Profile::parse(valid).expect("profile")),
            BTreeSet::from(["search".to_owned()])
        );
        for bad in [
            valid.replace("hub:search", "hub:../search"),
            valid.replace("hub:search", "hub:other"),
            valid.replace("9720", "8080"),
            valid.replace("stratum-hub:", "stratum-hub.example:"),
            valid.replace("/search/", "/other/"),
            valid.replace("mcp.search", "mcp.other"),
        ] {
            assert!(Profile::parse(&bad).is_err(), "accepted {bad}");
        }
    }
}
