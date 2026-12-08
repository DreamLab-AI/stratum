//! The declaration: the node's default tabs, a member's own file, and the
//! rule that merges them.
//!
//! Both files use schema [`SCHEMA`] and list tabs under `[[sessions.tabs]]`.
//! The node's file declares whole tabs. A member's file may do three things
//! and no more:
//!
//! - **adjust** a node tab, named by its slug: set `order`, set `enabled`;
//! - **add** a tab under a slug and a name the node does not use;
//! - choose `focus`.
//!
//! A member's entry for a node tab that carries any other key is an error:
//! what a node tab runs is the node's to say. A member who wants something
//! else there disables the tab and adds their own.
//!
//! A declaration holds the names of environment variables, never values,
//! as the profile document does.

use std::collections::BTreeSet;

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The schema both files must name.
pub(crate) const SCHEMA: &str = "stratum-sessions/1";

/// The node's default, used when no file is at the node path. It is the
/// file the images install, so the binary and the image cannot disagree.
pub(crate) const BUILT_IN: &str = include_str!("../../../deploy/workspace/sessions.toml");

/// The most bytes read from either file. A declaration of 32 tabs is a few
/// kilobytes; the limit bounds what a planted file can make `apply` parse.
pub(crate) const MAX_FILE_BYTES: usize = 64 * 1024;

/// The most enabled tabs. tmux has no such limit; this keeps one attach
/// from starting an unbounded number of processes.
pub(crate) const MAX_TABS: usize = 32;

/// The most arguments in one `command`.
const MAX_ARGS: usize = 64;

/// The most bytes in one `command`, all arguments together. tmux refuses a
/// single command line of about 16 KB; this stays well under it with room
/// for the options `apply` adds.
const MAX_COMMAND_BYTES: usize = 8 * 1024;

/// The most names in one `env`.
const MAX_ENV: usize = 32;

/// The largest `order`. Any range would do; a small one keeps typos visible.
const MAX_ORDER: i64 = 9_999;

/// The longest slug and the longest name, in characters.
const MAX_LABEL: usize = 32;

/// The working directory of a tab that names none.
pub(crate) const DEFAULT_CWD: &str = "/workspace";

/// Which file declared a tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Origin {
    /// The node's default.
    Node,
    /// The member's own file.
    Member,
}

/// What `apply` does with a tab whose command has exited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OnExit {
    /// The tab closes with its command, and `apply` does not bring it back.
    Leave,
    /// The tab stays, showing what the command last printed, and the next
    /// `apply` starts the command again.
    Restart,
}

/// One declared, enabled tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Tab {
    /// The stable identifier, kept on the window as `@stratum-slug`.
    pub(crate) slug: String,
    /// The window name.
    pub(crate) name: String,
    /// The argument vector; `None` is the workspace's default shell.
    pub(crate) command: Option<Vec<String>>,
    /// The working directory.
    pub(crate) cwd: String,
    /// Names of variables passed from `apply`'s own environment.
    pub(crate) env: Vec<String>,
    /// What happens after the command exits.
    pub(crate) on_exit: OnExit,
    /// Which file declared it.
    pub(crate) origin: Origin,
    /// Its place among the tabs; lower comes first.
    pub(crate) order: i64,
}

impl Tab {
    /// A short digest of what the tab runs (command, directory, variable
    /// names and exit rule), kept on the window so that a later `apply` can
    /// tell that the declaration changed under a running tab. Variable
    /// values are never part of it.
    pub(crate) fn fingerprint(&self) -> String {
        let canonical = serde_json::json!([self.command, self.cwd, self.env, self.on_exit]);
        let digest = Sha256::digest(canonical.to_string().as_bytes());
        hex::encode(&digest[..8])
    }
}

/// The merged declaration `apply` reconciles to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Declaration {
    /// The enabled tabs, in order.
    pub(crate) tabs: Vec<Tab>,
    /// Slugs of declared tabs that are disabled.
    pub(crate) disabled: Vec<String>,
    /// The tab selected when `apply` creates the session; the first when
    /// `None`.
    pub(crate) focus: Option<String>,
    /// Things worth telling the member that are not errors.
    pub(crate) notes: Vec<String>,
}

impl Declaration {
    /// The enabled tab with this slug.
    pub(crate) fn tab(&self, slug: &str) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.slug == slug)
    }
}

/// A declaration and, when the member's file was refused, why.
#[derive(Debug, Clone)]
pub(crate) struct Resolved {
    /// The node's default merged with the member's file, or the node's
    /// default alone when the member's file was refused.
    pub(crate) declaration: Declaration,
    /// Why the member's file was refused. `apply` then uses the node's
    /// default; `check` fails.
    pub(crate) member_error: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDoc {
    schema: String,
    #[serde(default)]
    sessions: RawSessions,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSessions {
    focus: Option<String>,
    #[serde(default)]
    tabs: Vec<RawTab>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTab {
    slug: String,
    name: Option<String>,
    command: Option<Vec<String>>,
    cwd: Option<String>,
    env: Option<toml::Value>,
    on_exit: Option<String>,
    order: Option<i64>,
    enabled: Option<bool>,
}

/// A tab with the bookkeeping the merge needs.
#[derive(Debug, Clone)]
struct Entry {
    tab: Tab,
    enabled: bool,
    /// Position in its own file, the last tie-break of the sort.
    position: usize,
}

/// Merges the node's text with the member's, when there is one.
///
/// # Errors
///
/// Fails when the node's declaration is invalid. An invalid member file is
/// not an error here: it is reported in [`Resolved::member_error`] and the
/// node's default stands alone.
pub(crate) fn resolve(node: &str, member: Option<&str>) -> Result<Resolved> {
    let node_doc = parse(node).context("the node's declaration")?;
    let node_entries = node_entries(&node_doc).context("the node's declaration")?;
    let node_focus = node_doc.sessions.focus.as_deref();
    let alone = merge(&node_entries, node_focus, None).context("the node's declaration")?;
    let Some(member) = member else {
        return Ok(Resolved {
            declaration: alone,
            member_error: None,
        });
    };
    let merged = parse(member).and_then(|doc| merge(&node_entries, node_focus, Some(&doc)));
    Ok(match merged {
        Ok(declaration) => Resolved {
            declaration,
            member_error: None,
        },
        Err(error) => Resolved {
            declaration: alone,
            member_error: Some(format!("{error:#}")),
        },
    })
}

fn parse(text: &str) -> Result<RawDoc> {
    ensure!(
        text.len() <= MAX_FILE_BYTES,
        "the file is {} bytes; the limit is {MAX_FILE_BYTES}",
        text.len()
    );
    let doc: RawDoc = toml::from_str(text).context("not a sessions declaration")?;
    ensure!(
        doc.schema == SCHEMA,
        "schema is `{}`; this binary reads `{SCHEMA}`",
        doc.schema
    );
    Ok(doc)
}

/// Default `order` of the tab at `position` in its file.
fn default_order(position: usize) -> i64 {
    i64::try_from(position).map_or(MAX_ORDER, |p| (p + 1) * 10)
}

fn node_entries(doc: &RawDoc) -> Result<Vec<Entry>> {
    let mut entries: Vec<Entry> = Vec::new();
    for (position, raw) in doc.sessions.tabs.iter().enumerate() {
        let tab = full_tab(raw, Origin::Node, default_order(position))?;
        ensure!(
            entries.iter().all(|e| e.tab.slug != tab.slug),
            "slug `{}` is declared twice",
            tab.slug
        );
        ensure!(
            entries.iter().all(|e| e.tab.name != tab.name),
            "tab `{}`: the name `{}` is already taken",
            tab.slug,
            tab.name
        );
        entries.push(Entry {
            tab,
            enabled: raw.enabled.unwrap_or(true),
            position,
        });
    }
    Ok(entries)
}

/// Applies a member's document to the node's tabs and orders the result.
fn merge(node: &[Entry], node_focus: Option<&str>, member: Option<&RawDoc>) -> Result<Declaration> {
    let mut entries = node.to_vec();
    let node_last = node.iter().map(|e| e.tab.order).max().unwrap_or(0);
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let member_tabs = member.map_or(&[][..], |doc| doc.sessions.tabs.as_slice());
    for (position, raw) in member_tabs.iter().enumerate() {
        ensure!(valid_slug(&raw.slug), "{}", slug_rule(&raw.slug));
        ensure!(
            seen.insert(&raw.slug),
            "slug `{}` is declared twice",
            raw.slug
        );
        if let Some(entry) = entries
            .iter_mut()
            .find(|e| e.tab.origin == Origin::Node && e.tab.slug == raw.slug)
        {
            adjust(entry, raw)?;
            continue;
        }
        let order = node_last.saturating_add(default_order(position));
        let tab = full_tab(raw, Origin::Member, order.min(MAX_ORDER))?;
        ensure!(
            entries.iter().all(|e| e.tab.name != tab.name),
            "tab `{}`: the name `{}` is already taken",
            tab.slug,
            tab.name
        );
        entries.push(Entry {
            tab,
            enabled: raw.enabled.unwrap_or(true),
            position,
        });
    }

    let mut notes = Vec::new();
    let focus = focus(&entries, node_focus, member, &mut notes)?;
    let disabled = entries
        .iter()
        .filter(|e| !e.enabled)
        .map(|e| e.tab.slug.clone())
        .collect();
    let mut enabled: Vec<Entry> = entries.into_iter().filter(|e| e.enabled).collect();
    ensure!(!enabled.is_empty(), "no tab is left enabled");
    ensure!(
        enabled.len() <= MAX_TABS,
        "{} tabs are enabled; the limit is {MAX_TABS}",
        enabled.len()
    );
    enabled.sort_by_key(|e| (e.tab.order, e.tab.origin, e.position));
    Ok(Declaration {
        tabs: enabled.into_iter().map(|e| e.tab).collect(),
        disabled,
        focus,
        notes,
    })
}

/// A member's entry for a node tab: `order` and `enabled`, nothing else.
fn adjust(entry: &mut Entry, raw: &RawTab) -> Result<()> {
    let refused: Vec<&str> = [
        ("name", raw.name.is_some()),
        ("command", raw.command.is_some()),
        ("cwd", raw.cwd.is_some()),
        ("env", raw.env.is_some()),
        ("on_exit", raw.on_exit.is_some()),
    ]
    .into_iter()
    .filter_map(|(key, set)| set.then_some(key))
    .collect();
    ensure!(
        refused.is_empty(),
        "tab `{}` is the node's: a member's file may set only `order` and `enabled` on it, \
         not {}. To run something else there, disable it and add a tab under another slug",
        raw.slug,
        refused
            .iter()
            .map(|key| format!("`{key}`"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    if let Some(order) = raw.order {
        entry.tab.order = valid_order(&raw.slug, order)?;
    }
    if let Some(enabled) = raw.enabled {
        entry.enabled = enabled;
    }
    Ok(())
}

/// The focus tab: the member's choice, else the node's. A choice that names
/// no declared tab is an error; one that names a disabled tab is dropped
/// with a note, so that disabling the node's focus tab is not a mistake.
fn focus(
    entries: &[Entry],
    node_focus: Option<&str>,
    member: Option<&RawDoc>,
    notes: &mut Vec<String>,
) -> Result<Option<String>> {
    let chosen = member
        .and_then(|doc| doc.sessions.focus.as_deref())
        .or(node_focus);
    let Some(slug) = chosen else {
        return Ok(None);
    };
    let Some(entry) = entries.iter().find(|e| e.tab.slug == slug) else {
        bail!("`focus` names `{slug}`, which is not a declared tab");
    };
    if entry.enabled {
        Ok(Some(slug.to_owned()))
    } else {
        notes.push(format!(
            "the focus tab `{slug}` is disabled; the first tab is focused instead"
        ));
        Ok(None)
    }
}

/// A whole tab from one `[[sessions.tabs]]` entry.
fn full_tab(raw: &RawTab, origin: Origin, default_order: i64) -> Result<Tab> {
    ensure!(valid_slug(&raw.slug), "{}", slug_rule(&raw.slug));
    let slug = raw.slug.as_str();
    let name = raw.name.as_deref().unwrap_or(slug);
    ensure!(
        valid_name(name),
        "tab `{slug}`: a name is 1 to {MAX_LABEL} letters, digits, spaces, `.`, `_` or `-`, \
         with no space at either end"
    );
    if let Some(command) = &raw.command {
        valid_command(command).with_context(|| format!("tab `{slug}`: `command`"))?;
    }
    let cwd = raw.cwd.as_deref().unwrap_or(DEFAULT_CWD);
    ensure!(
        valid_cwd(cwd),
        "tab `{slug}`: `cwd` is an absolute path of at most 1024 bytes with no control \
         character and no `#` (tmux expands `#{{…}}` in a start directory)"
    );
    let env = env_names(raw.env.as_ref()).with_context(|| format!("tab `{slug}`"))?;
    let on_exit = match raw.on_exit.as_deref() {
        None | Some("leave") => OnExit::Leave,
        Some("restart") => OnExit::Restart,
        Some(other) => bail!("tab `{slug}`: `on_exit` is `leave` or `restart`, not `{other}`"),
    };
    let order = match raw.order {
        Some(order) => valid_order(slug, order)?,
        None => default_order,
    };
    Ok(Tab {
        slug: slug.to_owned(),
        name: name.to_owned(),
        command: raw.command.clone(),
        cwd: cwd.to_owned(),
        env,
        on_exit,
        origin,
        order,
    })
}

fn valid_order(slug: &str, order: i64) -> Result<i64> {
    ensure!(
        (0..=MAX_ORDER).contains(&order),
        "tab `{slug}`: `order` is a whole number from 0 to {MAX_ORDER}, not {order}"
    );
    Ok(order)
}

/// A slug is 1 to 32 of `a-z`, `0-9` and `-`, starting with a letter or
/// digit. It is written into tmux targets and options, so the set is small.
pub(crate) fn valid_slug(slug: &str) -> bool {
    let mut chars = slug.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    slug.len() <= MAX_LABEL
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// The message for a bad slug. The slug is quoted only when it is short and
/// printable, so the message cannot carry a pasted secret or a control
/// character.
fn slug_rule(slug: &str) -> String {
    let rule = format!(
        "a slug is 1 to {MAX_LABEL} of `a-z`, `0-9` and `-`, starting with a letter or digit"
    );
    if slug.len() <= MAX_LABEL && slug.chars().all(|c| c.is_ascii_graphic()) {
        format!("`{slug}` is not a slug: {rule}")
    } else {
        format!("a slug is not valid: {rule}")
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_LABEL
        && !name.starts_with(' ')
        && !name.ends_with(' ')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-'))
}

fn valid_cwd(cwd: &str) -> bool {
    cwd.starts_with('/') && cwd.len() <= 1024 && !cwd.chars().any(|c| c.is_control() || c == '#')
}

/// An environment variable name: letters, digits and `_`, not starting with
/// a digit.
pub(crate) fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether tmux receives this argument as written. tmux reads an argument
/// that ends in `;` as a command separator; `apply` escapes that case. An
/// argument that ends in a backslash and then `;` is read differently by
/// different tmux versions (3.8 drops two backslashes), so it is refused
/// instead of guessed at.
pub(crate) fn passable(arg: &str) -> bool {
    !arg.contains('\0') && !arg.ends_with("\\;")
}

fn valid_command(command: &[String]) -> Result<()> {
    ensure!(
        !command.is_empty(),
        "is an empty list; leave it out for the default shell"
    );
    ensure!(
        command.len() <= MAX_ARGS,
        "has {} arguments; the limit is {MAX_ARGS}",
        command.len()
    );
    ensure!(!command[0].is_empty(), "names no program");
    let bytes: usize = command.iter().map(String::len).sum();
    ensure!(
        bytes <= MAX_COMMAND_BYTES,
        "is {bytes} bytes; the limit is {MAX_COMMAND_BYTES}"
    );
    for (index, arg) in command.iter().enumerate() {
        ensure!(
            passable(arg),
            "argument {} ends in a backslash and `;` or holds a NUL, which tmux would not \
             pass on as written; for a shell script, put a space or a newline after the `;`",
            index + 1
        );
    }
    Ok(())
}

/// The `env` key: a list of names. Anything that could be a value is
/// refused, and never repeated in the message.
fn env_names(value: Option<&toml::Value>) -> Result<Vec<String>> {
    const NAMES_ONLY: &str = "a declaration holds the names of secrets, never the values";
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let toml::Value::Array(items) = value else {
        bail!("`env` is a list of variable names, such as `env = [\"NAME\"]`; {NAMES_ONLY}");
    };
    ensure!(
        items.len() <= MAX_ENV,
        "`env` has {} names; the limit is {MAX_ENV}",
        items.len()
    );
    let mut names: Vec<String> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let entry = index + 1;
        let Some(text) = item.as_str() else {
            bail!("`env` entry {entry} is not a string; {NAMES_ONLY}");
        };
        if valid_env_name(text) {
            ensure!(
                !names.iter().any(|n| n == text),
                "`env` names `{text}` twice"
            );
            names.push(text.to_owned());
            continue;
        }
        match text.split_once('=') {
            Some((key, _)) if valid_env_name(key) => bail!(
                "`env` entry {entry} (`{key}=…`) is a literal value; secrets are referenced \
                 by name, so write `{key}` and set {key} in the environment"
            ),
            _ => bail!(
                "`env` entry {entry} is not a variable name (letters, digits and `_`, not \
                 starting with a digit); {NAMES_ONLY}"
            ),
        }
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    const NODE: &str = r#"
schema = "stratum-sessions/1"
[sessions]
focus = "b"
[[sessions.tabs]]
slug = "a"
name = "A"
command = ["top"]
[[sessions.tabs]]
slug = "b"
[[sessions.tabs]]
slug = "c"
on_exit = "restart"
command = ["sleep", "1"]
"#;

    fn member(body: &str) -> String {
        format!("schema = \"stratum-sessions/1\"\n{body}")
    }

    fn slugs(declaration: &Declaration) -> Vec<&str> {
        declaration.tabs.iter().map(|t| t.slug.as_str()).collect()
    }

    fn merged(member_body: &str) -> Declaration {
        let resolved = resolve(NODE, Some(&member(member_body))).expect("node is valid");
        assert_eq!(resolved.member_error, None, "member file accepted");
        resolved.declaration
    }

    fn member_error(member_body: &str) -> String {
        let resolved = resolve(NODE, Some(&member(member_body))).expect("node is valid");
        assert_eq!(
            slugs(&resolved.declaration),
            ["a", "b", "c"],
            "a refused member file leaves the node's default"
        );
        resolved.member_error.expect("member file refused")
    }

    #[test]
    fn t1_the_built_in_default_is_the_documented_eight_tabs_in_order() {
        let resolved = resolve(BUILT_IN, None).expect("built-in default is valid");
        let d = resolved.declaration;
        let names: Vec<&str> = d.tabs.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "System",
                "Sessions",
                "Activity",
                "Federation",
                "alpha",
                "beta",
                "gamma",
                "delta"
            ],
            "names in order"
        );
        assert_eq!(d.focus.as_deref(), Some("alpha"), "alpha is focused");
        assert!(
            d.tabs.iter().all(|t| t.cwd == "/workspace"),
            "every tab starts in /workspace"
        );
        assert!(
            d.tabs
                .iter()
                .all(|t| t.on_exit == OnExit::Leave && t.origin == Origin::Node),
            "every default tab is the node's and closes with its command"
        );
        let shells: Vec<&str> = d
            .tabs
            .iter()
            .filter(|t| t.command.is_none())
            .map(|t| t.slug.as_str())
            .collect();
        assert_eq!(
            shells,
            ["alpha", "beta", "gamma", "delta"],
            "work tabs are shells"
        );
        assert!(
            d.disabled.is_empty() && d.notes.is_empty(),
            "nothing disabled or noted"
        );
    }

    #[test]
    fn t2_node_tabs_take_their_file_order_and_defaults() {
        let d = resolve(NODE, None).expect("valid").declaration;
        assert_eq!(slugs(&d), ["a", "b", "c"], "file order");
        let b = d.tab("b").expect("b");
        assert_eq!(
            (b.name.as_str(), b.cwd.as_str(), b.order, &b.command),
            ("b", DEFAULT_CWD, 20, &None),
            "name defaults to the slug, cwd to /workspace, order to 10 x position"
        );
        assert_eq!(
            d.tab("c").expect("c").on_exit,
            OnExit::Restart,
            "on_exit read"
        );
    }

    #[test]
    fn t3_a_member_reorders_adds_and_disables() {
        let d = merged(
            r#"
[sessions]
focus = "mine"
[[sessions.tabs]]
slug = "c"
order = 5
[[sessions.tabs]]
slug = "a"
enabled = false
[[sessions.tabs]]
slug = "mine"
name = "Mine"
command = ["htop"]
env = ["MY_TOKEN"]
[[sessions.tabs]]
slug = "early"
order = 1
"#,
        );
        assert_eq!(slugs(&d), ["early", "c", "b", "mine"], "merged order");
        assert_eq!(d.disabled, ["a"], "a is disabled");
        assert_eq!(d.focus.as_deref(), Some("mine"), "member's focus wins");
        let mine = d.tab("mine").expect("mine");
        assert_eq!(
            (mine.origin, mine.order, mine.env.as_slice()),
            (Origin::Member, 60, &["MY_TOKEN".to_owned()][..]),
            "an added tab without `order` goes after every node tab"
        );
    }

    #[test]
    fn t3_equal_orders_put_the_nodes_tab_first_then_file_order() {
        let d = merged("[[sessions.tabs]]\nslug = \"x\"\norder = 20\n[[sessions.tabs]]\nslug = \"y\"\norder = 20\n");
        assert_eq!(
            slugs(&d),
            ["a", "b", "x", "y", "c"],
            "node first, then file order"
        );
    }

    #[test]
    fn t4_a_member_cannot_change_what_a_node_tab_runs() {
        for (key, line) in [
            ("command", "command = [\"sh\"]"),
            ("name", "name = \"Other\""),
            ("cwd", "cwd = \"/tmp\""),
            ("env", "env = [\"X\"]"),
            ("on_exit", "on_exit = \"restart\""),
        ] {
            let err = member_error(&format!("[[sessions.tabs]]\nslug = \"a\"\n{line}\n"));
            assert!(
                err.contains("is the node's") && err.contains(&format!("`{key}`")),
                "{key}: {err}"
            );
        }
    }

    #[test]
    fn t4_a_member_cannot_take_a_node_name_or_repeat_a_slug() {
        let err = member_error("[[sessions.tabs]]\nslug = \"z\"\nname = \"A\"\n");
        assert!(err.contains("the name `A` is already taken"), "{err}");
        let err =
            member_error("[[sessions.tabs]]\nslug = \"z\"\n[[sessions.tabs]]\nslug = \"z\"\n");
        assert!(err.contains("slug `z` is declared twice"), "{err}");
    }

    #[test]
    fn t4_a_member_cannot_disable_every_tab_or_pass_the_limit() {
        let mut all_off = String::new();
        for slug in ["a", "b", "c"] {
            let _ = write!(
                all_off,
                "[[sessions.tabs]]\nslug = \"{slug}\"\nenabled = false\n"
            );
        }
        assert!(
            member_error(&all_off).contains("no tab is left enabled"),
            "all disabled"
        );
        let mut many = String::new();
        for i in 0..MAX_TABS {
            let _ = write!(many, "[[sessions.tabs]]\nslug = \"m{i}\"\n");
        }
        let err = member_error(&many);
        assert!(err.contains("the limit is 32"), "{err}");
    }

    #[test]
    fn t5_a_literal_env_value_is_refused_and_never_repeated() {
        let err = member_error("[[sessions.tabs]]\nslug = \"z\"\nenv = [\"TOKEN=hunter2\"]\n");
        assert!(
            err.contains("secrets are referenced by name") && err.contains("`TOKEN=…`"),
            "{err}"
        );
        assert!(
            !err.contains("hunter2"),
            "the value is not in the message: {err}"
        );

        let err = member_error("[[sessions.tabs]]\nslug = \"z\"\nenv = [\"sk-hunter2\"]\n");
        assert!(err.contains("is not a variable name"), "{err}");
        assert!(
            !err.contains("hunter2"),
            "a bare value is not in the message: {err}"
        );

        let err = member_error("[[sessions.tabs]]\nslug = \"z\"\nenv = { TOKEN = \"hunter2\" }\n");
        assert!(err.contains("`env` is a list of variable names"), "{err}");
        assert!(
            !err.contains("hunter2"),
            "a table's value is not in the message: {err}"
        );
    }

    #[test]
    fn t6_unknown_keys_schema_and_malformed_values_are_precise_errors() {
        let err = member_error("[[sessions.tabs]]\nslug = \"z\"\ncomand = [\"x\"]\n");
        assert!(err.contains("unknown field `comand`"), "{err}");

        let resolved = resolve(NODE, Some("schema = \"stratum-sessions/2\"\n")).expect("node");
        let err = resolved.member_error.expect("refused");
        assert!(
            err.contains("this binary reads `stratum-sessions/1`"),
            "{err}"
        );

        for (body, needle) in [
            ("[[sessions.tabs]]\nslug = \"Bad\"\n", "`Bad` is not a slug"),
            (
                "[[sessions.tabs]]\nslug = \"z\"\nname = \"a#b\"\n",
                "a name is 1 to 32",
            ),
            (
                "[[sessions.tabs]]\nslug = \"z\"\ncwd = \"rel\"\n",
                "`cwd` is an absolute path",
            ),
            (
                "[[sessions.tabs]]\nslug = \"z\"\ncwd = \"/a/#{x}\"\n",
                "`cwd` is an absolute path",
            ),
            (
                "[[sessions.tabs]]\nslug = \"z\"\ncommand = []\n",
                "is an empty list",
            ),
            (
                "[[sessions.tabs]]\nslug = \"z\"\ncommand = [\"sh\", \"x\\\\;\"]\n",
                "argument 2 ends in a backslash",
            ),
            (
                "[[sessions.tabs]]\nslug = \"z\"\non_exit = \"kill\"\n",
                "`on_exit` is `leave` or `restart`",
            ),
            (
                "[[sessions.tabs]]\nslug = \"z\"\norder = -1\n",
                "`order` is a whole number",
            ),
            ("[sessions]\nfocus = \"nope\"\n", "`focus` names `nope`"),
        ] {
            let err = member_error(body);
            assert!(err.contains(needle), "{body:?}: {err}");
        }
    }

    #[test]
    fn t6_an_invalid_node_declaration_is_an_error() {
        let err = format!(
            "{:#}",
            resolve("schema = \"stratum-sessions/1\"\n", None).expect_err("no tabs")
        );
        assert!(
            err.contains("the node's declaration") && err.contains("no tab is left enabled"),
            "{err}"
        );
        let big = format!(
            "schema = \"stratum-sessions/1\"\n#{}\n",
            "x".repeat(MAX_FILE_BYTES)
        );
        let err = format!("{:#}", resolve(&big, None).expect_err("too big"));
        assert!(err.contains("the limit is 65536"), "{err}");
    }

    #[test]
    fn t7_disabling_the_focus_tab_is_a_note_not_an_error() {
        let d = merged("[[sessions.tabs]]\nslug = \"b\"\nenabled = false\n");
        assert_eq!(d.focus, None, "no focus");
        assert_eq!(d.notes.len(), 1, "one note");
        assert!(
            d.notes[0].contains("focus tab `b` is disabled"),
            "{}",
            d.notes[0]
        );
    }

    #[test]
    fn the_fingerprint_follows_what_runs_and_nothing_else() {
        let d = resolve(NODE, None).expect("valid").declaration;
        let a = d.tab("a").expect("a").clone();
        let mut moved = a.clone();
        moved.order = 99;
        moved.name = "Renamed".to_owned();
        assert_eq!(
            a.fingerprint(),
            moved.fingerprint(),
            "order and name are not part of it"
        );
        let mut changed = a.clone();
        changed.command = Some(vec!["htop".to_owned()]);
        assert_ne!(a.fingerprint(), changed.fingerprint(), "the command is");
        assert_eq!(a.fingerprint().len(), 16, "sixteen hex digits");
    }
}
