//! Configuration refusals and start-up checks, through the public API.

use std::os::unix::fs::{symlink, PermissionsExt as _};

use stratum_hub::{Config, Hub, Server, StartError};

fn text(dir: &std::path::Path, server: &str) -> String {
    format!("socket_dir = {:?}\n{server}", dir.display().to_string())
}

const GOOD: &str = "[[server]]\nname = \"a\"\nkind = \"resident\"\ncommand = \"/bin/true\"\n";

#[test]
fn a_bad_name_a_missing_command_and_a_relative_command_are_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bad_name = text(
        dir.path(),
        "[[server]]\nname = \"Bad Name\"\nkind = \"resident\"\ncommand = \"/bin/sh\"\n",
    );
    let error = Config::parse(&bad_name).expect_err("bad name").to_string();
    assert!(
        error.contains("must match [a-z0-9][a-z0-9-]{0,62}"),
        "{error}"
    );

    let missing = text(
        dir.path(),
        "[[server]]\nname = \"a\"\nkind = \"resident\"\n",
    );
    let error = Config::parse(&missing).expect_err("no command").to_string();
    assert!(error.contains("command"), "{error}");

    let relative = text(
        dir.path(),
        "[[server]]\nname = \"a\"\nkind = \"resident\"\ncommand = \"sh\"\n",
    );
    assert!(Config::parse(&relative)
        .expect_err("relative")
        .to_string()
        .contains("absolute"));
}

#[test]
fn a_world_readable_env_file_is_refused_with_a_clear_message() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("x.env");
    std::fs::write(&file, "TOKEN=secret-value\n").expect("write");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    let server = format!("{GOOD}env_file = {:?}\n", file.display().to_string());
    let error = Config::parse(&text(dir.path(), &server))
        .expect_err("0644")
        .to_string();
    assert!(error.contains("readable by group or others"), "{error}");
    assert!(error.contains("x.env"), "names the file: {error}");
    assert!(!error.contains("secret-value"), "never the value: {error}");

    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    assert!(
        Config::parse(&text(dir.path(), &server)).is_ok(),
        "0600 is accepted"
    );
}

#[test]
fn a_symlinked_socket_dir_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let real = dir.path().join("real");
    std::fs::create_dir(&real).expect("mkdir");
    let link = dir.path().join("link");
    symlink(&real, &link).expect("symlink");
    let error = Config::parse(&text(&link, GOOD))
        .expect_err("symlink")
        .to_string();
    assert!(error.contains("symlink"), "{error}");
}

#[tokio::test]
async fn start_refuses_a_socket_dir_that_others_can_write() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o777)).expect("chmod");
    let config = Config::parse(&text(dir.path(), GOOD)).expect("valid text");
    let error = Hub::start(&config).expect_err("unsafe directory");
    assert!(matches!(error, StartError::SocketDir { .. }), "{error}");
}

#[tokio::test]
async fn start_replaces_a_stale_socket_but_not_a_file_or_a_live_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("stratum-hub-9720.sock");

    // A socket nothing listens on, left by a crashed run.
    drop(std::os::unix::net::UnixListener::bind(&socket).expect("bind"));
    let hub = Hub::start(&Config::parse(&text(dir.path(), GOOD)).expect("config"))
        .expect("a stale socket is replaced");

    // A second hub on the same path must not steal it, nor unlink it.
    let inode = std::os::unix::fs::MetadataExt::ino(&std::fs::symlink_metadata(&socket).unwrap());
    let second = Hub::start(&Config::parse(&text(dir.path(), GOOD)).expect("config"));
    assert!(
        matches!(second, Err(StartError::AlreadyServing(_))),
        "{second:?}"
    );
    let after = std::fs::symlink_metadata(&socket).expect("still there");
    assert_eq!(std::os::unix::fs::MetadataExt::ino(&after), inode);
    hub.shutdown().await;

    // A regular file is never replaced.
    std::fs::write(&socket, "not a socket").expect("write");
    let third = Hub::start(&Config::parse(&text(dir.path(), GOOD)).expect("config"));
    assert!(matches!(third, Err(StartError::NotASocket(_))), "{third:?}");
    assert_eq!(
        std::fs::read_to_string(&socket).expect("read"),
        "not a socket"
    );
}

#[tokio::test]
async fn a_failed_start_leaves_no_sockets_behind() {
    let dir = tempfile::tempdir().expect("tempdir");
    // The second server's socket path is taken by a regular file.
    std::fs::write(dir.path().join("two.sock"), "x").expect("write");
    let server = format!(
        "{GOOD}[[server]]\nname = \"one\"\nkind = \"per_connection\"\ncommand = \"/bin/sh\"\n\
         [[server]]\nname = \"two\"\nkind = \"per_connection\"\ncommand = \"/bin/sh\"\n"
    );
    let result = Hub::start(&Config::parse(&text(dir.path(), &server)).expect("config"));
    assert!(result.is_err());
    assert!(!dir.path().join("stratum-hub-9720.sock").exists());
    assert!(!dir.path().join("one.sock").exists());
    assert!(!dir.path().join(".hub-staging").exists());
}

#[test]
fn the_shipped_example_parses() {
    let path = format!(
        "{}/../../deploy/examples/hub.example.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    let example = std::fs::read_to_string(&path).expect("the example file");
    // Its env file lives on the operator's host, not here.
    let kept: Vec<&str> = example
        .lines()
        .filter(|line| !line.starts_with("env_file"))
        .collect();
    let without_env_file = kept.join(
        "
",
    );
    let config = Config::parse(&without_env_file).unwrap_or_else(|e| panic!("{e}"));
    let names: Vec<&str> = config.servers().iter().map(Server::name).collect();
    assert_eq!(names, ["web-researcher"]);
    assert_eq!(config.socket_paths().len(), 1);
    assert!(
        config.servers().iter().all(Server::scope_declared),
        "the example declares every scope (D22)"
    );
    let owner = include_str!("../../../deploy/examples/owner-memory.hub.inc.toml");
    let config = Config::parse(&format!("{without_env_file}\n{owner}")).expect("owner hub");
    assert!(config
        .socket_paths()
        .contains(&config.socket_dir().join("shared-memory.sock")));
    assert_eq!(config.socket_paths().len(), 2);
    assert!(config.servers().iter().all(Server::scope_declared));
}

/// The shipped unit is root without `CAP_DAC_OVERRIDE`, which cannot connect
/// to a socket given to another user. The lock, not a connect, tells a live
/// hub from a dead one: a socket that cannot be connected to is not stale
/// while the lock is held. (Skipped as root, which connects regardless.)
#[tokio::test]
async fn a_socket_that_cannot_be_connected_to_is_not_taken_while_the_lock_is_held() {
    if rustix::process::getuid().is_root() {
        eprintln!("skipped: root connects to a mode 000 socket");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("stratum-hub-9720.sock");
    let hub = Hub::start(&Config::parse(&text(dir.path(), GOOD)).expect("config")).expect("start");
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    assert!(std::os::unix::net::UnixStream::connect(&socket).is_err());
    let inode = std::os::unix::fs::MetadataExt::ino(&std::fs::symlink_metadata(&socket).unwrap());
    let second = Hub::start(&Config::parse(&text(dir.path(), GOOD)).expect("config"));
    assert!(
        matches!(second, Err(StartError::AlreadyServing(_))),
        "{second:?}"
    );
    let after = std::fs::symlink_metadata(&socket).expect("not unlinked");
    assert_eq!(std::os::unix::fs::MetadataExt::ino(&after), inode);
    hub.shutdown().await;
}

/// A lock file open to group or others is refused, so an account that can
/// traverse the directory cannot hold it shared and block every restart.
#[tokio::test]
async fn a_lock_file_open_to_others_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let lock = dir.path().join(".hub.lock");
    std::fs::write(&lock, b"").expect("lock file");
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    let refused = Hub::start(&Config::parse(&text(dir.path(), GOOD)).expect("config"));
    assert!(matches!(refused, Err(StartError::Io { .. })), "{refused:?}");
    assert!(!dir.path().join("stratum-hub-9720.sock").exists());
}

/// D22 as ruled on 20 December 2026: a node-shared server that holds a
/// credential file is allowed only while the node admits one tenant.
mod d22_scope {
    use std::fmt::Write as _;

    use super::*;

    use stratum_hub::{ConfigError, Scope};

    /// Whether the server is given a credential file.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Credentials {
        File,
        /// Inline `env = { ... }` in the hub configuration.
        Inline,
        None,
    }

    /// A config with one server `consultant`, optionally with a `scope`
    /// line and a private credential file.
    fn hub(scope: Option<&str>, credentials: Credentials) -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut server =
            "[[server]]\nname = \"consultant\"\nkind = \"resident\"\ncommand = \"/bin/true\"\n"
                .to_owned();
        if let Some(scope) = scope {
            writeln!(server, "scope = {scope:?}").expect("write to a String");
        }
        if credentials == Credentials::File {
            let file = dir.path().join("consultant.env");
            std::fs::write(&file, "API_KEY=never-printed\n").expect("write");
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).expect("chmod");
            writeln!(server, "env_file = {:?}", file.display().to_string())
                .expect("write to a String");
        }
        if credentials == Credentials::Inline {
            server.push_str("env = { API_KEY = \"never-printed-inline\" }\n");
        }
        let config = Config::parse(&text(dir.path(), &server)).expect("valid config");
        (dir, config)
    }

    fn refusal(config: &Config, max_tenants: u32) -> String {
        match config.check_tenancy(max_tenants) {
            Err(error @ ConfigError::SharedCredentials(_)) => error.to_string(),
            other => panic!("expected a D22 refusal, got {other:?}"),
        }
    }

    #[test]
    fn node_scope_with_credentials_and_one_tenant_is_accepted() {
        let (_dir, config) = hub(Some("node"), Credentials::File);
        assert_eq!(config.servers()[0].scope(), Scope::Node);
        assert!(config.check_tenancy(1).is_ok());
        assert!(config.scope_warnings().is_empty(), "the scope is declared");
    }

    #[test]
    fn node_scope_with_credentials_and_two_tenants_is_refused() {
        let (_dir, config) = hub(Some("node"), Credentials::File);
        let error = refusal(&config, 2);
        for needle in [
            "D22",
            "consultant",
            "membership.max_tenants",
            "is 2",
            "env_file",
        ] {
            assert!(error.contains(needle), "{needle} missing from: {error}");
        }
        assert!(!error.contains("never-printed"), "never the value: {error}");
    }

    #[test]
    fn member_scope_with_credentials_and_two_tenants_is_accepted() {
        let (_dir, config) = hub(Some("member"), Credentials::File);
        assert_eq!(config.servers()[0].scope(), Scope::Member);
        assert!(config.check_tenancy(2).is_ok());
    }

    #[test]
    fn node_scope_without_credential_files_and_two_tenants_is_accepted() {
        let (_dir, config) = hub(Some("node"), Credentials::None);
        assert!(config.check_tenancy(2).is_ok());
        let (_dir, config) = hub(None, Credentials::None);
        assert!(config.check_tenancy(10_000).is_ok());
        assert!(
            config.scope_warnings().is_empty(),
            "no credential, no warning"
        );
    }

    #[test]
    fn a_missing_scope_with_credentials_is_read_as_node_and_named() {
        let (_dir, config) = hub(None, Credentials::File);
        let server = &config.servers()[0];
        assert_eq!(server.scope(), Scope::Node, "the safe reading");
        assert!(!server.scope_declared());
        assert!(config.check_tenancy(1).is_ok());
        let error = refusal(&config, 2);
        assert!(error.contains("declares no scope"), "{error}");
        let warnings = config.scope_warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("consultant") && warnings[0].contains("scope = \"node\""),
            "{warnings:?}"
        );
    }

    /// Inline `env` values count as credentials: the hub cannot know which
    /// variables are secret, so any non-empty `env` does.
    #[test]
    fn node_scope_with_inline_env_and_two_tenants_is_refused() {
        for scope in [Some("node"), None] {
            let (_dir, config) = hub(scope, Credentials::Inline);
            assert!(config.check_tenancy(1).is_ok(), "one tenant");
            let error = refusal(&config, 2);
            for needle in ["D22", "consultant", "env", "is 2"] {
                assert!(error.contains(needle), "{needle} missing from: {error}");
            }
            assert!(
                !error.contains("never-printed-inline") && !error.contains("API_KEY"),
                "never the key or value: {error}"
            );
        }
        let (_dir, config) = hub(None, Credentials::Inline);
        assert_eq!(config.scope_warnings().len(), 1, "undeclared scope named");
        let (_dir, config) = hub(Some("member"), Credentials::Inline);
        assert!(config.check_tenancy(2).is_ok(), "member scope");
    }

    /// A config with one server `consultant` and the given TOML `args` array.
    fn hub_with_args(scope: Option<&str>, args: &str) -> Config {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut server =
            "[[server]]\nname = \"consultant\"\nkind = \"resident\"\ncommand = \"/bin/true\"\n"
                .to_owned();
        if let Some(scope) = scope {
            writeln!(server, "scope = {scope:?}").expect("write to a String");
        }
        writeln!(server, "args = {args}").expect("write to a String");
        Config::parse(&text(dir.path(), &server)).expect("valid config")
    }

    /// A credential-shaped argument counts like an `env` value: a node-scoped
    /// server holding one is refused on a multi-member node.
    #[test]
    fn node_scope_with_a_credential_argument_and_two_tenants_is_refused() {
        for args in [
            "[\"--api-key=sk-never-printed-arg\"]",
            "[\"--token\", \"never-printed-arg\"]",
            "[\"https://user:never-printed-arg@example.org/mcp\"]",
            "[\"ghp_never-printed-arg\"]",
        ] {
            for scope in [Some("node"), None] {
                let config = hub_with_args(scope, args);
                assert!(config.check_tenancy(1).is_ok(), "one tenant: {args}");
                let error = refusal(&config, 2);
                assert!(
                    error.contains("consultant") && error.contains("args"),
                    "{error}"
                );
                assert!(!error.contains("never-printed-arg"), "{error}");
            }
            let config = hub_with_args(Some("member"), args);
            assert!(config.check_tenancy(2).is_ok(), "member scope: {args}");
        }
    }

    /// Plain arguments are not refused; on a multi-member node a node-scoped
    /// server with any is named in a warning that never shows them.
    #[test]
    fn plain_arguments_are_accepted_with_a_warning_for_a_multi_member_node() {
        let config = hub_with_args(
            Some("node"),
            "[\"-y\", \"@modelcontextprotocol/server-filesystem\", \"/data-never-printed\"]",
        );
        assert!(config.check_tenancy(2).is_ok());
        let warnings = config.tenancy_warnings(2);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("consultant") && warnings[0].contains("every member"),
            "{warnings:?}"
        );
        assert!(!warnings[0].contains("never-printed"), "{warnings:?}");
        assert!(config.tenancy_warnings(1).is_empty(), "single-tenant node");
        let member = hub_with_args(Some("member"), "[\"-y\"]");
        assert!(member.tenancy_warnings(2).is_empty(), "member scope");
        let none = hub_with_args(Some("node"), "[]");
        assert!(none.tenancy_warnings(2).is_empty(), "no arguments");
    }

    /// `Debug` for a server and for the configuration shows no argument and
    /// no environment value.
    #[test]
    fn debug_output_shows_no_argument_and_no_environment_value() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = format!(
            "{GOOD}args = [\"--api-key=sk-never-printed-arg\", \"plain-never-printed\"]\n\
             env = {{ API_KEY = \"never-printed-env\" }}\n"
        );
        let config = Config::parse(&text(dir.path(), &server)).expect("valid config");
        for shown in [format!("{config:?}"), format!("{:?}", config.servers()[0])] {
            assert!(!shown.contains("never-printed"), "{shown}");
            assert!(!shown.contains("api-key"), "{shown}");
            assert!(shown.contains("[2 redacted]"), "{shown}");
        }
    }

    #[test]
    fn an_unknown_scope_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = format!("{GOOD}scope = \"tenant\"\n");
        let error = Config::parse(&text(dir.path(), &server))
            .expect_err("unknown scope")
            .to_string();
        assert!(
            error.contains("tenant") || error.contains("variant"),
            "{error}"
        );
    }
}
