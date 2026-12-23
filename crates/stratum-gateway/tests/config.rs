//! Case G30 of `docs/expectations/step-4c-gateway.md`: what `check` and
//! `serve` refuse, with a message naming the setting, and what `check`
//! prints.

mod common;

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::Command;

use common::{config_text, key_file, scratch, write_consent, ALICE, BOB, KEY_MARK};
use stratum_gateway::Config;

/// A certificate that parses, to stand in for a system bundle as `ca_file`.
const FIXTURE_CA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/test-ca.pem");

/// A configuration every case below changes in one place.
fn base(dir: &Path) -> String {
    let key = key_file(dir, "provider", &format!("sk-{KEY_MARK}-provider"));
    config_text(
        dir,
        &format!(
            r#"socket_mode = "600"

[limits]
max_connections = 32

[[route]]
name = "house"
base_url = "http://127.0.0.1:8085/v1"
api = "openai"
locality = "local"
data_class = "internal"
models = ["house-model"]

[[route]]
name = "provider"
base_url = "https://api.example.com/v1"
api = "openai"
locality = "remote"
data_class = "internal"
key_file = "{key}"
models = ["remote-model"]

[[member]]
id = "{ALICE}"
routes = ["house", "provider"]

[[member.budget]]
name = "daily"
period = "day"
tokens = 10
"#
        ),
    )
}

/// The refusal for `base` with `from` replaced by `to`.
fn refusal(dir: &Path, from: &str, to: &str) -> String {
    let text = base(dir);
    assert_eq!(
        text.matches(from).count(),
        1,
        "the change applies once: {from:?}"
    );
    match Config::parse(&text.replacen(from, to, 1)) {
        Ok(_) => panic!("accepted with {from:?} -> {to:?}"),
        Err(error) => error.to_string(),
    }
}

#[test]
fn g30_the_base_configuration_is_valid() {
    let dir = scratch();
    let config = Config::parse(&base(dir.path())).expect("valid");
    assert_eq!(config.members().len(), 1);
    assert_eq!(config.routes()[1].upstream_host(), "api.example.com");
    assert!(config.database_path().ends_with("state/usage.sqlite"));
}

#[test]
fn g29_g30_each_bad_setting_is_refused_by_name() {
    let dir = scratch();
    let d = dir.path();
    let cases: &[(&str, &str, &str)] = &[
        ("socket_mode = \"600\"", "socket_mode = \"600\"\nsurprise = 1", "unknown field"),
        ("socket_mode = \"600\"", "socket_mode = \"rw\"", "not an octal number"),
        ("socket_mode = \"600\"", "socket_mode = \"1777\"", "above 777"),
        ("max_connections = 32", "max_connections = 0", "limits.max_connections must be at least 1"),
        ("max_connections = 32", "max_conections = 8", "unknown field"),
        // M5: every member's connections fit, so none can use up another's.
        ("max_connections = 32", "max_connections = 15", "raise max_connections to at least 16"),
        ("max_connections = 32", "max_connections = 32\nmax_connections_per_member = 7", "must be at least limits.max_in_flight_per_member"),
        // M1: the bytes in hand are bounded, per member and in all.
        ("max_connections = 32", "max_connections = 32\nmax_request_bytes = 33554432", "max_request_bytes must be at most limits.max_in_flight_bytes_per_member"),
        ("max_connections = 32", "max_connections = 32\nmax_in_flight_bytes = 1048576", "max_in_flight_bytes_per_member must be at most limits.max_in_flight_bytes"),
        ("max_connections = 32", "max_connections = 32\nmax_in_flight_bytes = 8589934592", "must be at most 4294967295"),
        // L3: a key never crosses a network in clear.
        ("models = [\"house-model\"]", "models = [\"house-model\"]\nplaintext_lan = true\nkey_file = \"/etc/hostname\"", "would send the key across the network unencrypted"),
        // M4: beta names are an Anthropic-style route's, one name each.
        ("models = [\"house-model\"]", "models = [\"house-model\"]\nanthropic_beta = [\"a-beta\"]", "applies only to a route of the anthropic API"),
        ("api = \"openai\"\nlocality = \"remote\"", "api = \"anthropic\"\nanthropic_beta = [\"a,b\"]\nlocality = \"remote\"", "one beta name"),
        ("name = \"house\"", "name = \"House\"", "route name"),
        ("name = \"house\"", "name = \"provider\"", "route \"provider\" is listed twice"),
        ("api = \"openai\"\nlocality = \"local\"", "api = \"gemini\"\nlocality = \"local\"", "unknown variant"),
        ("locality = \"local\"", "locality = \"nearby\"", "unknown variant"),
        ("data_class = \"internal\"\nmodels", "data_class = \"Top Secret\"\nmodels", "data_class"),
        ("models = [\"house-model\"]", "models = []", "models is empty"),
        ("models = [\"house-model\"]", "models = [\"a\", \"a\"]", "model \"a\" is listed twice"),
        ("models = [\"house-model\"]", "models = [\"remote-model\"]", "is offered by routes house and provider"),
        ("models = [\"house-model\"]", "models = [\"has space\"]", "visible ASCII"),
        ("models = [\"house-model\"]", "models = [{ name = \"a\", cost = 1 }]", "route house: models: unknown field `cost`"),
        ("models = [\"house-model\"]", "models = [7]", "each of models is a name or a table"),
        ("models = [\"house-model\"]", "models = [\"house-model\"]\nmax_output_tokens = 0", "max_output_tokens must be at least 1"),
        ("models = [\"house-model\"]", "models = [\"house-model\"]\nplaintext_lan = true\nbase_url_extra = 1", "unknown field"),
        // Where a route may connect, and how.
        ("http://127.0.0.1:8085/v1", "http://10.1.2.3:8085/v1", "sends prompts across the network unencrypted"),
        ("http://127.0.0.1:8085/v1", "http://models.internal:8085/v1", "sends prompts across the network unencrypted"),
        ("http://127.0.0.1:8085/v1", "ftp://127.0.0.1/v1", "must begin with https:// or http://"),
        ("http://127.0.0.1:8085/v1", "127.0.0.1:8085/v1", "base_url"),
        ("http://127.0.0.1:8085/v1", "http://127.0.0.1:8085/v1?key=abc", "must not have a query or a fragment"),
        ("http://127.0.0.1:8085/v1", "http://127.0.0.1:8085/v1#x", "must not have a query or a fragment"),
        ("https://api.example.com/v1", "https://user:pw@api.example.com/v1", "must not hold credentials"),
        ("https://api.example.com/v1", "http://api.example.com/v1", "a remote route must use https"),
        ("https://api.example.com/v1", "http://127.0.0.1:9/v1", "a remote route must use https"),
        ("locality = \"remote\"", "locality = \"remote\"\nplaintext_lan = true", "plaintext_lan applies only to a local route over http"),
        ("locality = \"remote\"", "locality = \"remote\"\nmax_tokens_field = \"tokens\"", "unknown variant"),
        // Members, grants and budgets.
        (ALICE, "ABCDEF", "member 1: id must be 64 lower-case hex"),
        ("routes = [\"house\", \"provider\"]", "routes = [\"house\", \"nowhere\"]", "\"nowhere\", which is not a route"),
        ("routes = [\"house\", \"provider\"]", "routes = [\"house\", \"house\"]", "route house is listed twice"),
        ("tokens = 10", "", "sets none of tokens, cost_micros and requests"),
        ("tokens = 10", "tokens = 0", "has a limit of zero"),
        ("tokens = 10", "cost_micros = 0", "has a limit of zero"),
        ("tokens = 10", "tokens = 10\nroutes = []", "covers no route"),
        ("tokens = 10", "tokens = 10\nroutes = [\"elsewhere\"]", "which is not granted to this member"),
        ("period = \"day\"", "period = \"week\"", "unknown variant"),
        ("name = \"daily\"", "name = \"Daily!\"", "budget name"),
        (
            "name = \"daily\"\nperiod = \"day\"\ntokens = 10",
            "name = \"daily\"\nperiod = \"day\"\ntokens = 10\n\n[[member.budget]]\nname = \"daily\"\nperiod = \"month\"\ntokens = 5",
            "budget daily is listed twice",
        ),
    ];
    for (from, to, expected) in cases {
        let message = refusal(d, from, to);
        assert!(
            message.contains(expected),
            "{from:?} -> {to:?}\n  wanted: {expected}\n  got:    {message}"
        );
        assert!(!message.contains(KEY_MARK), "a key in an error: {message}");
    }

    let twice = format!("{}\n[[member]]\nid = \"{ALICE}\"\nroutes = []\n", base(d));
    let message = Config::parse(&twice)
        .expect_err("a member twice")
        .to_string();
    assert!(message.contains("is listed twice"), "{message}");

    // A wrong id may be a secret key: it is named by its place, never shown.
    let secret = format!(
        "{}\n[[member]]\nid = \"nsec1notshown\"\nroutes = []\n",
        base(d)
    );
    let error = Config::parse(&secret).expect_err("no public key");
    let text = format!("{error} {error:?}");
    assert!(text.contains("member 2: id must be"), "{text}");
    assert!(!text.contains("nsec1"), "{text}");

    // What the plaintext rule accepts.
    for (from, to) in [
        ("http://127.0.0.1:8085/v1", "http://localhost:8085/v1"),
        ("http://127.0.0.1:8085/v1", "http://[::1]:8085/v1"),
        (
            "http://127.0.0.1:8085/v1",
            "https://models.internal:8443/v1",
        ),
        (
            "http://127.0.0.1:8085/v1\"",
            "http://10.1.2.3:8085/v1\"\nplaintext_lan = true",
        ),
    ] {
        let text = base(d).replacen(from, to, 1);
        assert!(Config::parse(&text).is_ok(), "{to} is accepted");
    }
}

#[test]
fn g30_a_key_file_must_be_a_private_regular_file_holding_one_key() {
    let dir = scratch();
    let d = dir.path();
    let key = d.join("provider.key");
    // Written once, with a good key file; each case then spoils the file.
    let text = base(d);
    let refused = |why: &str| -> String {
        let message = Config::parse(&text).expect_err(why).to_string();
        assert!(!message.contains(KEY_MARK), "a key in an error: {message}");
        message
    };
    assert!(
        Config::parse(&text).is_ok(),
        "a private key file is accepted"
    );

    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o640)).expect("chmod");
    assert!(refused("group-readable").contains("readable by group or others"));
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o604)).expect("chmod");
    assert!(refused("world-readable").contains("readable by group or others"));

    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    std::fs::write(&key, "  \n").expect("blank");
    assert!(refused("blank").contains("is empty"));
    std::fs::write(&key, format!("sk-{KEY_MARK} and more\n")).expect("two words");
    assert!(refused("two words").contains("one key of visible ASCII"));
    std::fs::write(&key, format!("sk-{KEY_MARK}{}", "x".repeat(5000))).expect("huge");
    assert!(refused("huge").contains("larger than 4096 bytes"));

    std::fs::remove_file(&key).expect("remove");
    assert!(refused("missing").contains("key_file"));
    let real = d.join("real.key");
    std::fs::write(&real, format!("sk-{KEY_MARK}\n")).expect("the real file");
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    std::os::unix::fs::symlink(&real, &key).expect("a symlink");
    assert!(refused("a symlink").contains("is a symlink"));
    std::fs::remove_file(&key).expect("remove the link");
    std::fs::create_dir(&key).expect("a directory");
    assert!(refused("a directory").contains("not a regular file"));

    // L5: the file is opened once and checked through that descriptor. A
    // pipe at the path is refused without waiting for a writer.
    std::fs::remove_dir(&key).expect("remove the directory");
    let made = Command::new("mkfifo").arg(&key).status().expect("mkfifo");
    assert!(made.success(), "mkfifo");
    assert!(refused("a pipe").contains("not a regular file"));
}

#[test]
fn g30_a_socket_or_state_directory_must_be_real_and_private() {
    for setting in ["s", "state"] {
        let dir = scratch();
        let d = dir.path();
        let at = d.join(setting);
        let name = if setting == "s" {
            "socket_dir"
        } else {
            "state_dir"
        };

        std::fs::create_dir(&at).expect("the directory");
        assert!(
            Config::parse(&base(d)).is_ok(),
            "{name}: a private directory"
        );
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o777)).expect("chmod");
        let message = Config::parse(&base(d)).expect_err("writable").to_string();
        assert!(
            message.contains(&format!("{name} "))
                && message.contains("writable by group or others"),
            "{message}"
        );

        std::fs::remove_dir(&at).expect("remove");
        let elsewhere = d.join("elsewhere");
        std::fs::create_dir(&elsewhere).expect("the target");
        std::os::unix::fs::symlink(&elsewhere, &at).expect("a symlink");
        let message = Config::parse(&base(d)).expect_err("a symlink").to_string();
        assert!(message.contains("is a symlink"), "{message}");

        std::fs::remove_file(&at).expect("remove the link");
        std::fs::write(&at, "a file").expect("a file");
        let message = Config::parse(&base(d)).expect_err("a file").to_string();
        assert!(message.contains("is not a directory"), "{message}");
    }

    let dir = scratch();
    let text = base(dir.path());
    let message = Config::parse(&text.replace("socket_dir = \"", "socket_dir = \"relative/"))
        .expect_err("relative")
        .to_string();
    assert!(
        message.contains("socket_dir must be an absolute path"),
        "{message}"
    );
    let long = text.replace(
        &format!("{}/s", dir.path().display()),
        "/var/lib/stratum-gateway/member-sockets",
    );
    let message = Config::parse(&long).expect_err("too long").to_string();
    assert!(
        message.contains("socket_dir is too long") && message.contains("leaves socket_dir 29"),
        "{message}"
    );
}

fn check(config: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_stratum-gateway"))
        .arg("check")
        .arg("--config")
        .arg(config)
        .output()
        .expect("the binary runs")
}

#[test]
fn g30_check_prints_sockets_routes_and_consent_and_never_a_key() {
    let dir = scratch();
    let d = dir.path();
    write_consent(d, &[(BOB, "provider", "internal", "api.example.com")]);
    let text = format!(
        "{}\n[[member]]\nid = \"{BOB}\"\nroutes = [\"provider\"]\n",
        base(d)
    );
    // A certificate authority file that exists: the route is https.
    let text = text.replacen(
        "socket_mode",
        &format!("ca_file = \"{}/ca.pem\"\nsocket_mode", d.display()),
        1,
    );
    let path = d.join("gateway.toml");
    std::fs::write(&path, &text).expect("the configuration");

    // Without a usable ca_file an https route cannot be verified: refused.
    let refused = check(&path);
    assert!(!refused.status.success(), "no ca_file yet");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("ca_file"),
        "{refused:?}"
    );

    // L5: whoever can write the certificate authorities chooses which
    // upstreams are believed, so the file must be the operator's alone.
    let ca = d.join("ca.pem");
    std::fs::copy(FIXTURE_CA, &ca).expect("copy the fixture");
    std::fs::set_permissions(&ca, std::fs::Permissions::from_mode(0o666)).expect("chmod");
    let refused = check(&path);
    assert!(!refused.status.success(), "a ca_file anyone can write");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("writable by group or others"),
        "{refused:?}"
    );
    std::fs::set_permissions(&ca, std::fs::Permissions::from_mode(0o644)).expect("chmod");

    // And so must the configuration itself.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o664)).expect("chmod");
    let refused = check(&path);
    assert!(
        !refused.status.success(),
        "a configuration the group can write"
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("configuration file") && stderr.contains("writable by group or others"),
        "{stderr}"
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");

    let output = check(&path);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}{stderr}");
    assert!(
        stdout.contains(&format!("{}/s/{ALICE}/gateway.sock", d.display())),
        "{stdout}"
    );
    assert!(
        stdout.contains(
            "route house (openai local, http at 127.0.0.1, class internal, no key): usable"
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains("key held): REFUSED, no consent recorded"),
        "Alice has none: {stdout}"
    );
    assert!(
        stdout.contains("key held): usable, consent recorded"),
        "Bob has one: {stdout}"
    );
    assert!(
        stdout.contains("budget daily per day: tokens=10"),
        "{stdout}"
    );
    assert!(stdout.contains("no budget: unlimited"), "{stdout}");
    assert!(
        !stdout.contains(KEY_MARK) && !stderr.contains(KEY_MARK),
        "a key was printed"
    );
    assert!(!d.join("s").exists(), "check creates no socket directory");
    assert!(!d.join("state").exists(), "and no database");

    // The daemon's binary holds a remote route to https.
    std::fs::write(
        &path,
        text.replace("https://api.example.com", "http://api.example.com"),
    )
    .expect("the configuration");
    let output = check(&path);
    assert!(!output.status.success(), "plain http to a remote route");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("a remote route must use https"), "{stderr}");
    assert!(!stderr.contains(KEY_MARK), "a key was printed");

    let output = Command::new(env!("CARGO_BIN_EXE_stratum-gateway"))
        .arg("serve")
        .arg("--config")
        .arg(&path)
        .output()
        .expect("the binary runs");
    assert!(!output.status.success(), "serve refuses it too");
    assert!(!d.join("s").exists(), "and listens on nothing");
}

/// The shipped example parses under the daemon's own rules once its paths
/// are this machine's, and its consent example matches its second route.
#[test]
fn the_shipped_examples_are_valid_and_agree_with_each_other() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/examples");
    let read = |name: &str| std::fs::read_to_string(examples.join(name)).expect(name);
    let dir = scratch();
    let d = dir.path();
    let key = key_file(d, "provider", &format!("sk-{KEY_MARK}-example"));
    std::fs::write(d.join("consent.toml"), read("gateway-consent.example.toml")).expect("consent");
    let mut text = read("gateway.example.toml");
    for (from, to) in [
        (
            "\"/var/lib/stratum-gateway\"",
            format!("\"{}/s\"", d.display()),
        ),
        (
            "\"/var/lib/stratum-gateway-state\"",
            format!("\"{}/state\"", d.display()),
        ),
        (
            "\"/etc/stratum/gateway/provider.key\"",
            format!("\"{key}\""),
        ),
        (
            "\"/etc/stratum/gateway-consent.toml\"",
            format!("\"{}/consent.toml\"", d.display()),
        ),
        (
            "\"/etc/ssl/certs/ca-certificates.crt\"",
            format!("\"{FIXTURE_CA}\""),
        ),
    ] {
        assert_eq!(
            text.matches(from).count(),
            1,
            "the example names {from} once"
        );
        text = text.replace(from, &to);
    }
    let config = Config::parse(&text).unwrap_or_else(|e| panic!("the example: {e}"));
    assert_eq!(config.members().len(), 2);
    assert_eq!(config.routes().len(), 2);
    let described = stratum_gateway::describe(&config)
        .unwrap_or_else(|e| panic!("the example: {e}"))
        .join("\n");
    assert!(
        described.contains("key held): usable, consent recorded"),
        "the consent example matches the remote route: {described}"
    );
    assert!(!described.contains("REFUSED"), "{described}");
    assert!(!described.contains(KEY_MARK), "{described}");

    // The limits the example shows as defaults are the defaults.
    let start = text.find("[limits]").expect("a limits table");
    let end = text[start..]
        .find("\n\n")
        .map_or(text.len(), |at| start + at);
    let without = format!("{}{}", &text[..start], &text[end..]);
    assert_eq!(
        Config::parse(&without).expect("valid without the limits table"),
        config,
        "the example's limits are the built-in ones"
    );
}

/// A base configuration with a route of the mcp API added.
fn with_tools(dir: &Path, route_lines: &str) -> String {
    format!(
        r#"{}
[[route]]
name = "loom-tools"
base_url = "http://127.0.0.1:8084/mcp"
api = "mcp"
locality = "local"
data_class = "internal"
{route_lines}
"#,
        base(dir)
    )
}

#[test]
fn g44_an_mcp_route_needs_tools_and_refuses_model_keys() {
    let dir = scratch();
    let d = dir.path();
    let tools = "tools = [\"loom.browse\", \"loom.sparql\"]";
    let config = Config::parse(&with_tools(d, tools)).expect("a valid mcp route");
    let route = config
        .routes()
        .iter()
        .find(|route| route.name() == "loom-tools")
        .expect("the route");
    assert_eq!(route.upstream_host(), "127.0.0.1");
    let granted = with_tools(d, tools)
        .replacen(
            "routes = [\"house\", \"provider\"]",
            "routes = [\"house\", \"loom-tools\"]",
            1,
        )
        .replacen(
            "socket_mode",
            &format!("ca_file = \"{FIXTURE_CA}\"\nsocket_mode"),
            1,
        );
    let described = stratum_gateway::describe(&Config::parse(&granted).expect("granted"))
        .expect("describe")
        .join("\n");
    assert!(
        described.contains("route loom-tools (mcp local, http at 127.0.0.1, class internal, no key): usable; tools loom.browse, loom.sparql"),
        "{described}"
    );

    let cases: &[(&str, &str)] = &[
        (
            "models = [\"m\"]\ntools = [\"loom.browse\"]",
            "a route of the mcp API offers tools, not models; remove models",
        ),
        (
            "",
            "a route of the mcp API needs tools, the tool names it may call",
        ),
        (
            "tools = []",
            "a route of the mcp API needs tools, the tool names it may call",
        ),
        (
            "tools = [\"a\"]\ninput_price = 1",
            "input_price does not apply to a route of the mcp API",
        ),
        (
            "tools = [\"a\"]\noutput_price = 1",
            "output_price does not apply",
        ),
        (
            "tools = [\"a\"]\nmax_output_tokens = 9",
            "max_output_tokens does not apply",
        ),
        (
            "tools = [\"a\"]\nstream_usage = true",
            "stream_usage does not apply",
        ),
        (
            "tools = [\"a\"]\nmax_tokens_field = \"max_tokens\"",
            "max_tokens_field does not apply",
        ),
        (
            "tools = [\"a\"]\nanthropic_beta = []",
            "anthropic_beta does not apply",
        ),
        (
            "tools = [\"a\"]\nserver_tools = false",
            "server_tools does not apply",
        ),
        (
            "tools = [\"\"]",
            "each of tools is 1 to 128 visible ASCII characters",
        ),
        (
            "tools = [\"has space\"]",
            "each of tools is 1 to 128 visible ASCII characters",
        ),
        ("tools = [\"a\", \"a\"]", "tool \"a\" is listed twice"),
    ];
    for (lines, expected) in cases {
        let message = Config::parse(&with_tools(d, lines))
            .err()
            .unwrap_or_else(|| panic!("accepted: {lines}"))
            .to_string();
        assert!(message.contains(expected), "{lines:?}: {message}");
        assert!(message.contains("route loom-tools"), "{message}");
    }
}

#[test]
fn g44_tools_apply_only_to_an_mcp_route() {
    let dir = scratch();
    let message = refusal(
        dir.path(),
        "models = [\"house-model\"]",
        "models = [\"house-model\"]\ntools = [\"a\"]",
    );
    assert!(
        message.contains("route house: tools applies only to a route of the mcp API"),
        "{message}"
    );
    let message = refusal(dir.path(), "models = [\"house-model\"]", "models = []");
    assert!(
        message.contains("route house: models is empty"),
        "{message}"
    );
}

#[test]
fn g44_an_mcp_base_url_follows_the_url_rules() {
    let dir = scratch();
    let d = dir.path();
    let tools = "tools = [\"a\"]";
    let from = "http://127.0.0.1:8084/mcp";
    for (to, expected) in [
        (
            "http://user:pw@127.0.0.1:8084/mcp",
            "must not hold credentials",
        ),
        (
            "http://127.0.0.1:8084/mcp?x=1",
            "must not have a query or a fragment",
        ),
        (
            "http://127.0.0.1:8084/mcp#f",
            "must not have a query or a fragment",
        ),
        ("http://10.1.2.3:8084/mcp", "set plaintext_lan = true"),
        ("ftp://127.0.0.1/mcp", "must begin with https:// or http://"),
    ] {
        let text = with_tools(d, tools).replacen(from, to, 1);
        let message = Config::parse(&text).expect_err(to).to_string();
        assert!(message.contains(expected), "{to}: {message}");
    }
    let remote = with_tools(d, tools)
        .replacen(from, "http://tools.example.com/mcp", 1)
        .replacen(
            "api = \"mcp\"\nlocality = \"local\"",
            "api = \"mcp\"\nlocality = \"remote\"",
            1,
        );
    let message = Config::parse(&remote)
        .expect_err("remote over http")
        .to_string();
    assert!(
        message.contains("a remote route must use https"),
        "{message}"
    );
}

#[test]
fn g44_a_file_with_no_mcp_route_parses_as_it_did() {
    let dir = scratch();
    let text = base(dir.path()).replacen(
        "socket_mode",
        &format!("ca_file = \"{FIXTURE_CA}\"\nsocket_mode"),
        1,
    );
    let config = Config::parse(&text).expect("an alpha.29 style file");
    assert!(config
        .routes()
        .iter()
        .all(|route| route.name() != "loom-tools"));
    let described = stratum_gateway::describe(&config)
        .expect("describe")
        .join("\n");
    assert!(!described.contains("(mcp"), "{described}");
    assert!(described.contains("models house-model"), "{described}");
}

#[test]
fn g44_the_hp_fragment_parses_beside_other_routes_with_its_tool_route() {
    let dir = scratch();
    let d = dir.path();
    let fragment = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/gcpu/loom-routes.toml"),
    )
    .expect("the HP fragment");
    // The fragment's routes join a base of the same two names' own: the base's
    // routes are renamed, since the fragment is meant to be appended to a
    // file that has none of these.
    let text = format!(
        "{}\n{fragment}\n[[member]]\nid = \"{BOB}\"\nroutes = [\"house\", \"loom\", \"loom-tools\"]\n",
        base(d)
            .replacen("name = \"house\"", "name = \"base-house\"", 1)
            .replacen("\"house\", \"provider\"", "\"base-house\", \"provider\"", 1)
            .replacen(
                "socket_mode",
                &format!("ca_file = \"{FIXTURE_CA}\"\nsocket_mode"),
                1
            )
    );
    let config = Config::parse(&text).expect("the HP routes parse beside others");
    let described = stratum_gateway::describe(&config)
        .expect("describe")
        .join("\n");
    for line in [
        "route house (openai local, http at 127.0.0.1, class internal, no key): usable; models default",
        "route loom (openai local, http at 127.0.0.1, class internal, no key): usable; models loom",
    ] {
        assert!(described.contains(line), "{line}\nin\n{described}");
    }
    assert!(
        described.contains(
            "route loom-tools (mcp local, http at 127.0.0.1, class internal, no key): usable; \
             tools loom.manifest, loom.browse, loom.resolve, loom.neighbours, loom.paths"
        ),
        "{described}"
    );
}
