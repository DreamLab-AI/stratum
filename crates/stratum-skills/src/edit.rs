//! Editing one harness file: replace what the ledger says the projector
//! wrote, add what the plan wants, and leave everything else as it is.
//!
//! The editors are pure: text in, text and new ledger entries out. Writing
//! the file and the ledger is [`crate::project`]'s job.
//!
//! Rules every editor follows:
//!
//! - A server name the ledger records is removed and, if still wanted,
//!   written again (so a changed endpoint reaches an existing workspace).
//!   A wanted name that is already in the file and not in the ledger is the
//!   owner's: it is left alone and reported.
//! - A settings key is written only when it is absent, or present with
//!   exactly the value the ledger says was written. Any other value is the
//!   owner's and is left alone and reported. (The previous value is not
//!   saved and restored: an owner-set key is never overwritten, so there is
//!   nothing to restore.)
//! - A hook is identified by its event and the hash of the matcher group
//!   written, with a count of copies: no more copies are removed than the
//!   ledger records, and a group the owner already has is left to them.
//!
//! `serde_json` here keeps object keys sorted, so a JSON file the projector
//! rewrites comes back with sorted keys. Values are untouched.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::check::Server;
use crate::ledger::{Entries, HookRecord, SettingRecord, Target};

/// Something the projector declined to write, or let go of, because the
/// owner got there first.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(crate) struct Refusal {
    /// The feature that wanted it (several, comma-separated, for a chain).
    pub(crate) feature: String,
    /// The file, relative to the home.
    pub(crate) file: String,
    /// `server x`, `setting k`, …
    pub(crate) what: String,
    /// Why.
    pub(crate) reason: String,
}

/// One hook the plan wants.
#[derive(Debug, Clone)]
pub(crate) struct HookEntry {
    /// The declaring feature.
    pub(crate) feature: String,
    /// The event.
    pub(crate) event: String,
    /// What to add to the event's list: a matcher group (Claude Code,
    /// Codex, [`hook_group`]) or a bare handler (Antigravity,
    /// [`hook_handler`]).
    pub(crate) group: Value,
}

impl HookEntry {
    /// Hex sha256 of the compact JSON of the group or handler.
    pub(crate) fn hash(&self) -> String {
        hash_json(&self.group)
    }
}

/// One settings slot the plan wants written.
#[derive(Debug, Clone)]
pub(crate) struct SettingClaim {
    /// The feature(s) whose value it is.
    pub(crate) features: Vec<String>,
    /// The value to write.
    pub(crate) value: Value,
}

/// What the plan wants in one file.
#[derive(Debug, Clone, Default)]
pub(crate) struct Desired {
    /// Server name → (feature, server). Only used by files that carry servers.
    pub(crate) servers: BTreeMap<String, (String, Server)>,
    /// Hooks, in the order they are to follow the owner's.
    pub(crate) hooks: Vec<HookEntry>,
    /// Dotted key → claim.
    pub(crate) settings: BTreeMap<String, SettingClaim>,
    /// Feature → block text.
    pub(crate) blocks: BTreeMap<String, String>,
}

impl Desired {
    /// Does the plan want anything besides servers (hooks, settings, blocks)?
    pub(crate) fn has_profile_content(&self) -> bool {
        !self.hooks.is_empty() || !self.settings.is_empty() || !self.blocks.is_empty()
    }
}

/// The result of editing one file.
#[derive(Debug)]
pub(crate) struct Edited {
    /// The file's new text.
    pub(crate) text: String,
    /// What the projector now owns in it.
    pub(crate) entries: Entries,
    /// What it declined to touch.
    pub(crate) refused: Vec<Refusal>,
    /// The document has no keys left (a JSON `{}`).
    pub(crate) empty: bool,
}

/// Hex sha256 of a value's compact JSON (keys sorted).
pub(crate) fn hash_json(v: &Value) -> String {
    hex::encode(Sha256::digest(v.to_string().as_bytes()))
}

/// One command handler: `{"type": "command", "command": …, "timeout": …}`,
/// the same in all three harnesses' hook files.
pub(crate) fn hook_handler(command: &str, timeout: Option<u32>) -> Value {
    let mut hook = Map::new();
    hook.insert("type".into(), json!("command"));
    hook.insert("command".into(), json!(command));
    if let Some(t) = timeout {
        hook.insert("timeout".into(), json!(t));
    }
    Value::Object(hook)
}

/// The Claude Code (and Codex) hook group for one declared hook.
pub(crate) fn hook_group(matcher: Option<&str>, command: &str, timeout: Option<u32>) -> Value {
    let mut group = Map::new();
    if let Some(m) = matcher {
        group.insert("matcher".into(), json!(m));
    }
    group.insert("hooks".into(), json!([hook_handler(command, timeout)]));
    Value::Object(group)
}

/// The name of the Antigravity hook group that holds one feature's hooks.
/// Antigravity's file is an object of named groups; the projector owns the
/// groups of this form that its ledger records, and no other.
pub(crate) fn antigravity_group(feature: &str) -> String {
    format!("stratum-feature-{feature}")
}

// ---- servers --------------------------------------------------------------

fn claude_shape(s: &Server) -> Value {
    match s {
        Server::Stdio { command, args, env } => {
            json!({"type": "stdio", "command": command, "args": args, "env": env})
        }
        Server::Http { url, headers } => json!({"type": "http", "url": url, "headers": headers}),
        Server::Sse { url } => json!({"type": "sse", "url": url}),
    }
}

/// `agy`'s entry, as `agy mcp add` writes it (see
/// `tests/fixtures/agy-mcp_config.json`): no `type`, the URL under
/// `serverUrl`, `disabled` always, and `args`, `env` and `headers` only when
/// there is something in them. `agy` knows two kinds, stdio and http, and
/// takes any URL as the second, so a legacy SSE server is written as one.
fn agy_shape(s: &Server) -> Value {
    let mut entry = Map::new();
    match s {
        Server::Stdio { command, args, env } => {
            entry.insert("command".into(), json!(command));
            if !args.is_empty() {
                entry.insert("args".into(), json!(args));
            }
            if !env.is_empty() {
                entry.insert("env".into(), json!(env));
            }
        }
        Server::Http { url, headers } => {
            entry.insert("serverUrl".into(), json!(url));
            if !headers.is_empty() {
                entry.insert("headers".into(), json!(headers));
            }
        }
        Server::Sse { url } => {
            entry.insert("serverUrl".into(), json!(url));
        }
    }
    entry.insert("disabled".into(), json!(false));
    Value::Object(entry)
}

fn opencode_shape(s: &Server) -> Value {
    let mut entry = Map::new();
    match s {
        Server::Stdio { command, args, env } => {
            let mut cmd = vec![command.clone()];
            cmd.extend(args.iter().cloned());
            entry.insert("type".into(), json!("local"));
            entry.insert("command".into(), json!(cmd));
            if !env.is_empty() {
                entry.insert("environment".into(), json!(env));
            }
        }
        Server::Http { url, headers } => {
            entry.insert("type".into(), json!("remote"));
            entry.insert("url".into(), json!(url));
            if !headers.is_empty() {
                entry.insert("headers".into(), json!(headers));
            }
        }
        Server::Sse { url } => {
            entry.insert("type".into(), json!("remote"));
            entry.insert("url".into(), json!(url));
        }
    }
    Value::Object(entry)
}

/// Everything one editor accumulates.
struct Acc<'a> {
    file: &'a str,
    entries: Entries,
    refused: Vec<Refusal>,
}

impl Acc<'_> {
    fn refuse(&mut self, feature: &str, what: String, reason: &str) {
        self.refused.push(Refusal {
            feature: feature.to_owned(),
            file: self.file.to_owned(),
            what,
            reason: reason.to_owned(),
        });
    }
}

/// Drops the names the ledger recorded, then writes the wanted servers that
/// are not already the owner's.
fn merge_servers(
    obj: &mut Map<String, Value>,
    desired: &BTreeMap<String, (String, Server)>,
    old: &BTreeMap<String, String>,
    shape: impl Fn(&Server) -> Value,
    acc: &mut Acc<'_>,
) {
    for name in old.keys() {
        obj.remove(name);
    }
    for (name, (feature, server)) in desired {
        let v = shape(server);
        if obj.contains_key(name) {
            acc.refuse(
                feature,
                format!("server {name}"),
                "the owner already defines a server of this name",
            );
            continue;
        }
        obj.insert(name.clone(), v);
        acc.entries.servers.insert(name.clone(), feature.clone());
    }
}

fn object_at<'a>(root: &'a mut Value, key: &str) -> &'a mut Map<String, Value> {
    if !root.is_object() {
        *root = json!({});
    }
    let Some(map) = root.as_object_mut() else {
        unreachable!("the root was just made an object")
    };
    let slot = map.entry(key).or_insert_with(|| json!({}));
    if !slot.is_object() {
        *slot = json!({});
    }
    let Some(inner) = slot.as_object_mut() else {
        unreachable!("the slot was just made an object")
    };
    inner
}

// ---- settings, generic over JSON and TOML -----------------------------------

/// A document that settings can be read from and written into by dotted path.
trait Tree {
    fn get(&self, path: &[&str]) -> Option<Value>;
    /// Writes the value, making missing parents; returns the dotted paths of
    /// the parents it had to make, outermost first.
    fn set(&mut self, path: &[&str], value: &Value) -> Result<Vec<String>>;
    /// Removes the key and nothing else.
    fn remove(&mut self, path: &[&str]);
    /// Removes the table or object at `path` if it is empty. True when
    /// nothing is left there (removed, or it was not there).
    fn prune_empty(&mut self, path: &[&str]) -> bool;
}

impl Tree for Value {
    fn get(&self, path: &[&str]) -> Option<Value> {
        let mut cur = self;
        for seg in path {
            cur = cur.as_object()?.get(*seg)?;
        }
        Some(cur.clone())
    }

    fn set(&mut self, path: &[&str], value: &Value) -> Result<Vec<String>> {
        if !self.is_object() {
            bail!("the file is not a JSON object");
        }
        // Check the whole path first so a refusal leaves no half-made parents.
        let mut probe = &*self;
        for seg in &path[..path.len() - 1] {
            match probe.as_object().and_then(|o| o.get(*seg)) {
                Some(next) if next.is_object() => probe = next,
                Some(_) => bail!("`{seg}` holds a value that is not an object"),
                None => break,
            }
        }
        let mut created = Vec::new();
        let mut cur = self;
        for (i, seg) in path[..path.len() - 1].iter().enumerate() {
            let Some(map) = cur.as_object_mut() else {
                bail!("`{seg}` is not an object")
            };
            if !map.contains_key(*seg) {
                created.push(path[..=i].join("."));
            }
            cur = map.entry(*seg).or_insert_with(|| json!({}));
        }
        let Some(map) = cur.as_object_mut() else {
            bail!("the parent is not an object")
        };
        map.insert(path[path.len() - 1].to_owned(), value.clone());
        Ok(created)
    }

    fn remove(&mut self, path: &[&str]) {
        let mut cur = self;
        for seg in &path[..path.len() - 1] {
            match cur.as_object_mut().and_then(|o| o.get_mut(*seg)) {
                Some(next) => cur = next,
                None => return,
            }
        }
        if let Some(map) = cur.as_object_mut() {
            map.remove(path[path.len() - 1]);
        }
    }

    fn prune_empty(&mut self, path: &[&str]) -> bool {
        let mut cur = self;
        for seg in &path[..path.len() - 1] {
            match cur.as_object_mut().and_then(|o| o.get_mut(*seg)) {
                Some(next) => cur = next,
                None => return true,
            }
        }
        let Some(map) = cur.as_object_mut() else {
            return true;
        };
        match map.get(path[path.len() - 1]) {
            None => true,
            Some(Value::Object(o)) if o.is_empty() => {
                map.remove(path[path.len() - 1]);
                true
            }
            Some(_) => false,
        }
    }
}

fn item_to_json(item: &toml_edit::Item) -> Value {
    use toml_edit::Item;
    match item {
        Item::None => Value::Null,
        Item::Value(v) => value_to_json(v),
        Item::Table(t) => Value::Object(
            t.iter()
                .map(|(k, v)| (k.to_owned(), item_to_json(v)))
                .collect(),
        ),
        Item::ArrayOfTables(a) => Value::Array(
            a.iter()
                .map(|t| {
                    Value::Object(
                        t.iter()
                            .map(|(k, v)| (k.to_owned(), item_to_json(v)))
                            .collect(),
                    )
                })
                .collect(),
        ),
    }
}

fn value_to_json(v: &toml_edit::Value) -> Value {
    use toml_edit::Value as T;
    match v {
        T::String(s) => json!(s.value()),
        T::Integer(i) => json!(i.value()),
        T::Float(f) => serde_json::Number::from_f64(*f.value()).map_or(Value::Null, Value::Number),
        T::Boolean(b) => json!(b.value()),
        T::Datetime(d) => json!(d.value().to_string()),
        T::Array(a) => Value::Array(a.iter().map(value_to_json).collect()),
        T::InlineTable(t) => Value::Object(
            t.iter()
                .map(|(k, v)| (k.to_owned(), value_to_json(v)))
                .collect(),
        ),
    }
}

fn json_to_value(v: &Value) -> Result<toml_edit::Value> {
    Ok(match v {
        Value::Null => bail!("null has no TOML form"),
        Value::Bool(b) => (*b).into(),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i.into(),
            (None, Some(f)) if !n.is_u64() => f.into(),
            _ => bail!("number {n} does not fit a TOML integer"),
        },
        Value::String(s) => s.as_str().into(),
        Value::Array(a) => {
            let mut out = toml_edit::Array::new();
            for x in a {
                out.push(json_to_value(x)?);
            }
            out.into()
        }
        Value::Object(o) => {
            let mut out = toml_edit::InlineTable::new();
            for (k, x) in o {
                out.insert(k, json_to_value(x)?);
            }
            out.into()
        }
    })
}

impl Tree for toml_edit::DocumentMut {
    fn get(&self, path: &[&str]) -> Option<Value> {
        let mut cur: &dyn toml_edit::TableLike = self.as_table();
        for seg in &path[..path.len() - 1] {
            cur = cur.get(seg)?.as_table_like()?;
        }
        cur.get(path[path.len() - 1]).map(item_to_json)
    }

    fn set(&mut self, path: &[&str], value: &Value) -> Result<Vec<String>> {
        let new = json_to_value(value)?;
        let mut probe: &dyn toml_edit::TableLike = self.as_table();
        for seg in &path[..path.len() - 1] {
            match probe.get(seg) {
                Some(item) => match item.as_table_like() {
                    Some(t) => probe = t,
                    None => bail!("`{seg}` holds a value that is not a table"),
                },
                None => break,
            }
        }
        let mut created = Vec::new();
        let mut cur: &mut dyn toml_edit::TableLike = self.as_table_mut();
        for (i, seg) in path[..path.len() - 1].iter().enumerate() {
            if cur.get(seg).is_none() {
                cur.insert(seg, toml_edit::Item::Table(toml_edit::Table::new()));
                created.push(path[..=i].join("."));
            }
            cur = cur
                .get_mut(seg)
                .and_then(toml_edit::Item::as_table_like_mut)
                .context("not a table")?;
        }
        cur.insert(path[path.len() - 1], toml_edit::value(new));
        Ok(created)
    }

    fn remove(&mut self, path: &[&str]) {
        let mut cur: &mut dyn toml_edit::TableLike = self.as_table_mut();
        for seg in &path[..path.len() - 1] {
            match cur
                .get_mut(seg)
                .and_then(toml_edit::Item::as_table_like_mut)
            {
                Some(next) => cur = next,
                None => return,
            }
        }
        cur.remove(path[path.len() - 1]);
    }

    fn prune_empty(&mut self, path: &[&str]) -> bool {
        let mut cur: &mut dyn toml_edit::TableLike = self.as_table_mut();
        for seg in &path[..path.len() - 1] {
            match cur
                .get_mut(seg)
                .and_then(toml_edit::Item::as_table_like_mut)
            {
                Some(next) => cur = next,
                None => return true,
            }
        }
        match cur.get(path[path.len() - 1]) {
            None => true,
            Some(item)
                if item
                    .as_table_like()
                    .is_some_and(toml_edit::TableLike::is_empty) =>
            {
                cur.remove(path[path.len() - 1]);
                true
            }
            Some(_) => false,
        }
    }
}

fn depth_first(prefix: &str) -> (usize, &str) {
    (prefix.matches('.').count(), prefix)
}

fn edit_settings<T: Tree>(
    doc: &mut T,
    desired: &BTreeMap<String, SettingClaim>,
    old: &BTreeMap<String, SettingRecord>,
    acc: &mut Acc<'_>,
) {
    // Parents the projector made for keys that are going away: pruned at the
    // end, once every key of this run is out, if nothing is left in them.
    let mut candidates: BTreeSet<String> = BTreeSet::new();
    let keys: BTreeSet<&String> = desired.keys().chain(old.keys()).collect();
    for key in keys {
        let path: Vec<&str> = key.split('.').collect();
        let current = doc.get(&path);
        let ours = match (old.get(key), &current) {
            (Some(rec), Some(cur)) => {
                let h = hash_json(cur);
                h == rec.sha256 || rec.previous_sha256.as_deref() == Some(h.as_str())
            }
            _ => false,
        };
        match desired.get(key) {
            Some(claim) => {
                let who = claim.features.join(",");
                let writable = current.is_none() || ours;
                if !writable {
                    let reason = if old.contains_key(key) {
                        "the owner changed this key after it was written"
                    } else {
                        "the owner already sets this key"
                    };
                    acc.refuse(&who, format!("setting {key}"), reason);
                    continue;
                }
                let mut created: Vec<String> = if ours {
                    old.get(key)
                        .map(|r| r.created_parents.clone())
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                if current.as_ref() != Some(&claim.value) {
                    match doc.set(&path, &claim.value) {
                        Ok(made) => created.extend(made),
                        Err(e) => {
                            acc.refuse(&who, format!("setting {key}"), &format!("{e:#}"));
                            continue;
                        }
                    }
                }
                created.sort_by(|a, b| depth_first(a).cmp(&depth_first(b)));
                created.dedup();
                acc.entries.settings.insert(
                    key.clone(),
                    SettingRecord {
                        features: claim.features.clone(),
                        sha256: hash_json(&claim.value),
                        previous_sha256: None,
                        created_parents: created,
                    },
                );
            }
            None => {
                if ours {
                    doc.remove(&path);
                    if let Some(rec) = old.get(key) {
                        candidates.extend(rec.created_parents.iter().cloned());
                    }
                } else if let (Some(rec), Some(_)) = (old.get(key), &current) {
                    acc.refuse(
                        &rec.features.join(","),
                        format!("setting {key}"),
                        "the owner changed this key after it was written; it is no longer managed",
                    );
                }
            }
        }
    }
    let mut ordered: Vec<String> = candidates.into_iter().collect();
    ordered.sort_by(|a, b| depth_first(b).cmp(&depth_first(a)));
    for prefix in ordered {
        let segs: Vec<&str> = prefix.split('.').collect();
        if doc.prune_empty(&segs) {
            continue;
        }
        // Something still lives in it. If one of our keys does, that key
        // now answers for the parent; otherwise the owner's content does.
        let inside = format!("{prefix}.");
        if let Some(rec) = acc
            .entries
            .settings
            .iter_mut()
            .find(|(k, _)| k.starts_with(&inside))
            .map(|(_, rec)| rec)
        {
            if !rec.created_parents.contains(&prefix) {
                rec.created_parents.push(prefix);
                rec.created_parents
                    .sort_by(|a, b| depth_first(a).cmp(&depth_first(b)));
            }
        }
    }
}

// ---- hooks ----------------------------------------------------------------

fn edit_hooks(root: &mut Value, desired: &[HookEntry], old: &[HookRecord], acc: &mut Acc<'_>) {
    // How many copies of each group, per event, the ledger says were added.
    // Two identical groups in one list cannot be told apart, so the ledger's
    // count says how many of them are ours; the rest are the owner's.
    let mut recorded: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for h in old {
        *recorded
            .entry((h.event.as_str(), h.hash.as_str()))
            .or_default() += 1;
    }
    let events: BTreeSet<&str> = desired
        .iter()
        .map(|h| h.event.as_str())
        .chain(old.iter().map(|h| h.event.as_str()))
        .collect();
    if events.is_empty() {
        return;
    }
    let hooks = object_at(root, "hooks");
    for event in events {
        let wanted: Vec<&HookEntry> = desired.iter().filter(|h| h.event == event).collect();
        let slot = hooks.entry(event).or_insert_with(|| json!([]));
        let Some(list) = slot.as_array_mut() else {
            for h in wanted {
                acc.refuse(
                    &h.feature,
                    format!("hook {event}"),
                    "the owner's value for this event is not a list",
                );
            }
            continue;
        };
        // Ours are appended after the owner's, so of equal groups the last
        // ones are ours, and never more than the ledger recorded.
        let hashes: Vec<String> = list.iter().map(hash_json).collect();
        let mut budget: BTreeMap<&str, usize> = recorded
            .iter()
            .filter(|((e, _), _)| *e == event)
            .map(|((_, hash), n)| (*hash, *n))
            .collect();
        let mut is_ours = vec![false; list.len()];
        for (i, hash) in hashes.iter().enumerate().rev() {
            if let Some(n) = budget.get_mut(hash.as_str()).filter(|n| **n > 0) {
                *n -= 1;
                is_ours[i] = true;
            }
        }
        let owners: BTreeSet<&str> = hashes
            .iter()
            .zip(&is_ours)
            .filter(|(_, ours)| !**ours)
            .map(|(h, _)| h.as_str())
            .collect();
        let mut to_add: Vec<&HookEntry> = Vec::new();
        for h in wanted {
            if owners.contains(h.hash().as_str()) {
                acc.refuse(
                    &h.feature,
                    format!("hook {event}"),
                    "the owner already has an identical hook group; it is theirs and is not duplicated",
                );
            } else {
                to_add.push(h);
            }
        }
        let present: Vec<&Value> = list
            .iter()
            .zip(&is_ours)
            .filter(|(_, ours)| **ours)
            .map(|(g, _)| g)
            .collect();
        let unchanged = present.len() == to_add.len()
            && present.iter().zip(&to_add).all(|(a, b)| **a == b.group);
        if !unchanged {
            let mut keep = is_ours.iter().map(|ours| !ours);
            list.retain(|_| keep.next().unwrap_or(true));
            list.extend(to_add.iter().map(|h| h.group.clone()));
        }
        for h in to_add {
            acc.entries.hooks.push(HookRecord {
                feature: h.feature.clone(),
                event: event.to_owned(),
                hash: h.hash(),
            });
        }
        if list.is_empty() {
            hooks.remove(event);
        }
    }
    if hooks.is_empty() {
        if let Some(map) = root.as_object_mut() {
            map.remove("hooks");
        }
    }
    acc.entries.hooks.sort();
}

/// Antigravity's hooks: `{"<group>": {"<event>": [handler, …]}, …}`. Each
/// feature's hooks are one group, [`antigravity_group`]. A group of that
/// name the ledger does not record is the owner's, and so is one of ours
/// whose handlers no longer match what was recorded (the owner changed it):
/// both are left alone and reported. Everything else under that name is
/// rewritten from the plan, and dropped when the plan has nothing for it.
fn edit_antigravity_hooks(
    root: &mut Value,
    desired: &[HookEntry],
    old: &[HookRecord],
    acc: &mut Acc<'_>,
) {
    let mut wanted: BTreeMap<String, Vec<&HookEntry>> = BTreeMap::new();
    for h in desired {
        wanted
            .entry(antigravity_group(&h.feature))
            .or_default()
            .push(h);
    }
    let mut recorded: BTreeMap<String, Vec<&HookRecord>> = BTreeMap::new();
    for h in old {
        recorded
            .entry(antigravity_group(&h.feature))
            .or_default()
            .push(h);
    }
    let names: BTreeSet<String> = wanted.keys().chain(recorded.keys()).cloned().collect();
    if names.is_empty() {
        return;
    }
    if !root.is_object() {
        if root.is_null() {
            *root = json!({});
        } else {
            for h in desired {
                acc.refuse(
                    &h.feature,
                    format!("hook {}", h.event),
                    "the file is not an object of hook groups",
                );
            }
            return;
        }
    }
    let Some(groups) = root.as_object_mut() else {
        return;
    };
    for name in names {
        let ours = recorded.get(&name);
        let present = groups.get(&name);
        let refusal = match (ours, present) {
            (None, Some(_)) => Some("the owner already has a hook group of this name"),
            (Some(records), Some(group)) if !matches_records(group, records) => {
                Some("the owner changed this hook group after it was written; it is theirs now")
            }
            _ => None,
        };
        if let Some(reason) = refusal {
            for h in wanted.get(&name).into_iter().flatten() {
                acc.refuse(&h.feature, format!("hook {} ({name})", h.event), reason);
            }
            continue;
        }
        groups.remove(&name);
        let Some(entries) = wanted.get(&name) else {
            continue;
        };
        let mut group = Map::new();
        for h in entries {
            let list = group.entry(h.event.clone()).or_insert_with(|| json!([]));
            if let Some(list) = list.as_array_mut() {
                list.push(h.group.clone());
            }
            acc.entries.hooks.push(HookRecord {
                feature: h.feature.clone(),
                event: h.event.clone(),
                hash: h.hash(),
            });
        }
        groups.insert(name, Value::Object(group));
    }
    acc.entries.hooks.sort();
}

/// Whether an Antigravity group holds exactly the handlers recorded for it.
fn matches_records(group: &Value, records: &[&HookRecord]) -> bool {
    let Some(events) = group.as_object() else {
        return false;
    };
    let mut found: Vec<(String, String)> = Vec::new();
    for (event, list) in events {
        let Some(list) = list.as_array() else {
            return false;
        };
        found.extend(list.iter().map(|h| (event.clone(), hash_json(h))));
    }
    let mut want: Vec<(String, String)> = records
        .iter()
        .map(|r| (r.event.clone(), r.hash.clone()))
        .collect();
    found.sort();
    want.sort();
    found == want
}

// ---- the editors ----------------------------------------------------------

fn parse_json(text: &str, file: &str) -> Result<Value> {
    if text.trim().is_empty() {
        Ok(json!({}))
    } else {
        serde_json::from_str(text).with_context(|| format!("parse {file}"))
    }
}

/// Edits a JSON harness file: `~/.claude.json`, `~/.mcp.json`,
/// `~/.claude/settings.json`, `~/.gemini/settings.json`,
/// `~/.gemini/config/mcp_config.json` or `~/.config/opencode/opencode.json`.
///
/// # Errors
///
/// When the file is not JSON.
pub(crate) fn edit_json(
    target: Target,
    text: &str,
    desired: &Desired,
    old: &Entries,
) -> Result<Edited> {
    let file = target.rel();
    let mut root = parse_json(text, file)?;
    let mut acc = Acc {
        file,
        entries: Entries {
            created: old.created,
            ..Entries::default()
        },
        refused: Vec::new(),
    };
    match target {
        Target::ClaudeJson | Target::McpJson => merge_servers(
            object_at(&mut root, "mcpServers"),
            &desired.servers,
            &old.servers,
            claude_shape,
            &mut acc,
        ),
        Target::AntigravityMcp => merge_servers(
            object_at(&mut root, "mcpServers"),
            &desired.servers,
            &old.servers,
            agy_shape,
            &mut acc,
        ),
        // Up to alpha.20 the servers were written here, where `agy` does
        // not read them. Nothing is wanted here now, so the names the ledger
        // recorded are removed on the next run and the owner's own entries
        // are left. Without a record there is nothing to do, and the file
        // is not touched (`mcpServers` is not added to it).
        Target::GeminiSettings if !old.servers.is_empty() => {
            let servers = object_at(&mut root, "mcpServers");
            merge_servers(servers, &desired.servers, &old.servers, agy_shape, &mut acc);
            if servers.is_empty() {
                if let Some(map) = root.as_object_mut() {
                    map.remove("mcpServers");
                }
            }
        }
        Target::OpenCodeConfig => {
            // OpenCode 2 keeps servers under `mcp.servers`. The flat
            // `mcp.<name>` shape is the older one, and the projector wrote it
            // only before the ledger existed: those names, which a migrated
            // ledger lists, are removed from it once. Any other flat entry is
            // the owner's: a wanted server of that name is left to them.
            let mcp = object_at(&mut root, "mcp");
            for name in old.legacy_flat.iter().filter(|n| *n != "servers") {
                mcp.remove(name);
            }
            let mut wanted = desired.servers.clone();
            wanted.retain(|name, (feature, _)| {
                let owner_has_it = mcp.contains_key(name);
                if owner_has_it {
                    acc.refuse(
                        feature,
                        format!("server {name}"),
                        "the owner already defines a server of this name",
                    );
                }
                !owner_has_it
            });
            let slot = mcp.entry("servers").or_insert_with(|| json!({}));
            if !slot.is_object() {
                *slot = json!({});
            }
            if let Some(table) = slot.as_object_mut() {
                merge_servers(table, &wanted, &old.servers, opencode_shape, &mut acc);
            }
        }
        _ => {}
    }
    if matches!(
        target,
        Target::ClaudeSettings | Target::GeminiSettings | Target::OpenCodeConfig
    ) {
        edit_settings(&mut root, &desired.settings, &old.settings, &mut acc);
    }
    match target {
        Target::ClaudeSettings | Target::CodexHooks => {
            edit_hooks(&mut root, &desired.hooks, &old.hooks, &mut acc);
        }
        Target::AntigravityHooks => {
            edit_antigravity_hooks(&mut root, &desired.hooks, &old.hooks, &mut acc);
        }
        _ => {}
    }
    let empty = root.as_object().is_some_and(Map::is_empty);
    Ok(Edited {
        text: serde_json::to_string_pretty(&root)?,
        entries: acc.entries,
        refused: acc.refused,
        empty,
    })
}

/// Edits `~/.codex/config.toml`. Codex speaks stdio and streamable HTTP, not
/// the legacy SSE transport, so SSE servers are not written (and not
/// recorded).
///
/// # Errors
///
/// When the file is not TOML, or `mcp_servers` is not a table.
pub(crate) fn edit_codex(text: &str, desired: &Desired, old: &Entries) -> Result<Edited> {
    let file = Target::CodexConfig.rel();
    let mut doc: toml_edit::DocumentMut = text.parse().with_context(|| format!("parse {file}"))?;
    let mut acc = Acc {
        file,
        entries: Entries {
            created: old.created,
            ..Entries::default()
        },
        refused: Vec::new(),
    };
    let table = doc
        .entry("mcp_servers")
        .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()))
        .as_table_mut()
        .context("mcp_servers is not a table")?;
    table.set_implicit(true);
    for name in old.servers.keys() {
        table.remove(name);
    }
    for (name, (feature, server)) in &desired.servers {
        let mut t = toml_edit::Table::new();
        match server {
            Server::Stdio { command, args, env } => {
                t["command"] = toml_edit::value(command.as_str());
                let mut a = toml_edit::Array::new();
                for x in args {
                    a.push(x.as_str());
                }
                t["args"] = toml_edit::value(a);
                if !env.is_empty() {
                    let mut e = toml_edit::InlineTable::new();
                    for (k, v) in env {
                        e.insert(k, v.as_str().into());
                    }
                    t["env"] = toml_edit::value(e);
                }
            }
            Server::Http { url, headers } => {
                t["url"] = toml_edit::value(url.as_str());
                if !headers.is_empty() {
                    let mut h = toml_edit::InlineTable::new();
                    for (k, v) in headers {
                        h.insert(k, v.as_str().into());
                    }
                    t["http_headers"] = toml_edit::value(h);
                }
            }
            Server::Sse { .. } => continue,
        }
        if table.contains_key(name) {
            acc.refuse(
                feature,
                format!("server {name}"),
                "the owner already defines a server of this name",
            );
            continue;
        }
        table.insert(name, toml_edit::Item::Table(t));
        acc.entries.servers.insert(name.clone(), feature.clone());
    }
    edit_settings(&mut doc, &desired.settings, &old.settings, &mut acc);
    let empty = doc.as_table().is_empty();
    Ok(Edited {
        text: doc.to_string(),
        entries: acc.entries,
        refused: acc.refused,
        empty,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(feature: &str, value: Value) -> SettingClaim {
        SettingClaim {
            features: vec![feature.to_owned()],
            value,
        }
    }

    #[test]
    fn json_settings_write_remove_and_refuse() {
        let mut desired = Desired::default();
        desired
            .settings
            .insert("statusLine.command".into(), claim("a", json!("x")));
        let owner = r#"{"model":"m","statusLine":{"type":"command"}}"#;
        let e =
            edit_json(Target::ClaudeSettings, owner, &desired, &Entries::default()).expect("edit");
        let v: Value = serde_json::from_str(&e.text).expect("json");
        assert_eq!(
            v["statusLine"]["command"], "x",
            "a key inside the owner's object is written"
        );
        assert_eq!(v["statusLine"]["type"], "command");
        assert_eq!(e.refused, []);
        let e2 = edit_json(Target::ClaudeSettings, &e.text, &desired, &e.entries).expect("edit");
        assert_eq!(e2.text, e.text);
        assert_eq!(e2.entries, e.entries);
        let gone = edit_json(
            Target::ClaudeSettings,
            &e.text,
            &Desired::default(),
            &e.entries,
        )
        .expect("edit");
        let v: Value = serde_json::from_str(&gone.text).expect("json");
        assert_eq!(v, json!({"model": "m", "statusLine": {"type": "command"}}));
        assert!(gone.entries.is_empty());
        // The owner changes our value: it is theirs now.
        let edited = e.text.replace("\"x\"", "\"mine\"");
        let kept = edit_json(Target::ClaudeSettings, &edited, &desired, &e.entries).expect("edit");
        assert!(kept.text.contains("\"mine\""));
        assert_eq!(kept.refused.len(), 1);
        assert!(kept.entries.settings.is_empty());
        // An owner-set key is refused outright.
        let owner = r#"{"statusLine":{"command":"theirs"}}"#;
        let r =
            edit_json(Target::ClaudeSettings, owner, &desired, &Entries::default()).expect("edit");
        assert!(r.text.contains("theirs") && r.refused.len() == 1);
    }

    #[test]
    fn a_setting_survives_an_interrupted_run() {
        let mut was = Desired::default();
        was.settings.insert("k".into(), claim("a", json!("old")));
        let first =
            edit_json(Target::ClaudeSettings, "{}", &was, &Entries::default()).expect("edit");
        let mut now = Desired::default();
        now.settings.insert("k".into(), claim("a", json!("new")));
        let attempt =
            edit_json(Target::ClaudeSettings, &first.text, &now, &first.entries).expect("edit");
        // The run died after saving the union ledger and before writing the file.
        let union = first.entries.union(&attempt.entries);
        let again = edit_json(Target::ClaudeSettings, &first.text, &now, &union).expect("edit");
        assert_eq!(again.refused, []);
        assert!(again.text.contains("\"new\""));
        assert_eq!(again.entries.settings["k"].previous_sha256, None);
    }

    #[test]
    fn hooks_are_appended_after_the_owners_and_removed_by_hash() {
        let group = hook_group(None, "/bin/h", Some(5));
        let mut desired = Desired::default();
        desired.hooks.push(HookEntry {
            feature: "a".into(),
            event: "Stop".into(),
            group: group.clone(),
        });
        let owner =
            r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"theirs"}]}],"Other":[]}}"#;
        let e =
            edit_json(Target::ClaudeSettings, owner, &desired, &Entries::default()).expect("edit");
        let v: Value = serde_json::from_str(&e.text).expect("json");
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "theirs");
        assert_eq!(v["hooks"]["Stop"][1], group);
        let again = edit_json(Target::ClaudeSettings, &e.text, &desired, &e.entries).expect("edit");
        assert_eq!(again.text, e.text);
        let gone = edit_json(
            Target::ClaudeSettings,
            &e.text,
            &Desired::default(),
            &e.entries,
        )
        .expect("edit");
        let v: Value = serde_json::from_str(&gone.text).expect("json");
        assert_eq!(v["hooks"]["Stop"].as_array().map(Vec::len), Some(1));
        assert_eq!(gone.entries.hooks, []);
    }

    #[test]
    fn toml_settings_round_trip_and_keep_the_owners_text() {
        let mut desired = Desired::default();
        desired
            .settings
            .insert("notify".into(), claim("a", json!(["/bin/n", "x"])));
        desired
            .settings
            .insert("tui.theme".into(), claim("a", json!("dark")));
        let owner = "model = \"o\"\n\n[mcp_servers.mine]\ncommand = \"x\"\n";
        let e = edit_codex(owner, &desired, &Entries::default()).expect("edit");
        let doc: toml_edit::DocumentMut = e.text.parse().expect("toml");
        assert_eq!(doc["notify"][0].as_str(), Some("/bin/n"));
        assert_eq!(doc["tui"]["theme"].as_str(), Some("dark"));
        assert_eq!(doc["model"].as_str(), Some("o"));
        let again = edit_codex(&e.text, &desired, &e.entries).expect("edit");
        assert_eq!(again.text, e.text);
        let gone = edit_codex(&e.text, &Desired::default(), &e.entries).expect("edit");
        let doc: toml_edit::DocumentMut = gone.text.parse().expect("toml");
        assert!(
            doc.as_table().get("notify").is_none() && doc.as_table().get("tui").is_none(),
            "empty parents go too"
        );
        assert_eq!(doc["mcp_servers"]["mine"]["command"].as_str(), Some("x"));
        let theirs =
            edit_codex("notify = [\"mine\"]\n", &desired, &Entries::default()).expect("edit");
        assert!(theirs.text.contains("mine") && theirs.refused.len() == 1);
    }

    // ---- H4: parents the owner made are the owner's ---------------------------------

    fn settings(keys: &[(&str, Value)]) -> Desired {
        let mut d = Desired::default();
        for (k, v) in keys {
            d.settings.insert((*k).to_owned(), claim("a", v.clone()));
        }
        d
    }

    #[test]
    fn h4_codex_keeps_a_table_the_owner_made_when_our_key_in_it_goes() {
        let owner = "[tui]\n# my tui prefs\n";
        let desired = settings(&[("tui.theme", json!("dark"))]);
        let e = edit_codex(owner, &desired, &Entries::default()).expect("edit");
        assert_eq!(
            e.entries.settings["tui.theme"].created_parents,
            Vec::<String>::new()
        );
        let gone = edit_codex(&e.text, &Desired::default(), &e.entries).expect("edit");
        let doc: toml_edit::DocumentMut = gone.text.parse().expect("toml");
        assert!(
            doc["tui"].is_table(),
            "the owner's [tui] stays: {}",
            gone.text
        );
        assert!(gone.text.contains("# my tui prefs"), "{}", gone.text);
        assert!(doc["tui"]
            .as_table()
            .is_some_and(toml_edit::Table::is_empty));
    }

    #[test]
    fn h4_json_keeps_an_object_the_owner_made_when_our_key_in_it_goes() {
        let desired = settings(&[("permissions.defaultMode", json!("plan"))]);
        let e = edit_json(
            Target::ClaudeSettings,
            r#"{"permissions":{}}"#,
            &desired,
            &Entries::default(),
        )
        .expect("edit");
        let gone = edit_json(
            Target::ClaudeSettings,
            &e.text,
            &Desired::default(),
            &e.entries,
        )
        .expect("edit");
        let v: Value = serde_json::from_str(&gone.text).expect("json");
        assert_eq!(v, json!({"permissions": {}}));
    }

    #[test]
    fn h4_parents_we_made_go_with_the_last_key_in_them_in_either_order() {
        let both = settings(&[
            ("permissions.allow", json!(["a"])),
            ("permissions.deny", json!(["b"])),
        ]);
        let e = edit_json(Target::ClaudeSettings, "{}", &both, &Entries::default()).expect("edit");
        // Both at once.
        let gone = edit_json(
            Target::ClaudeSettings,
            &e.text,
            &Desired::default(),
            &e.entries,
        )
        .expect("edit");
        assert_eq!(
            serde_json::from_str::<Value>(&gone.text).expect("json"),
            json!({})
        );
        // One, then the other: the parent is handed to the key that stays.
        for (keep, drop) in [
            ("permissions.deny", "permissions.allow"),
            ("permissions.allow", "permissions.deny"),
        ] {
            let mut only = Desired::default();
            only.settings
                .insert(keep.to_owned(), both.settings[keep].clone());
            let step = edit_json(Target::ClaudeSettings, &e.text, &only, &e.entries).expect("edit");
            let v: Value = serde_json::from_str(&step.text).expect("json");
            assert!(v["permissions"]
                .get(drop.rsplit('.').next().expect("leaf"))
                .is_none());
            let end = edit_json(
                Target::ClaudeSettings,
                &step.text,
                &Desired::default(),
                &step.entries,
            )
            .expect("edit");
            assert_eq!(
                serde_json::from_str::<Value>(&end.text).expect("json"),
                json!({}),
                "keeping {keep} then dropping it leaves nothing behind"
            );
        }
    }

    #[test]
    fn h4_a_ledger_without_the_field_means_the_projector_created_no_parents() {
        let rec: SettingRecord = serde_json::from_str(r#"{"features":["a"],"sha256":"x"}"#)
            .expect("an older ledger's record");
        assert_eq!(rec.created_parents, Vec::<String>::new());
        let desired = settings(&[("permissions.defaultMode", json!("plan"))]);
        let e =
            edit_json(Target::ClaudeSettings, "{}", &desired, &Entries::default()).expect("edit");
        let mut old = e.entries.clone();
        if let Some(r) = old.settings.get_mut("permissions.defaultMode") {
            r.created_parents.clear();
        }
        let gone =
            edit_json(Target::ClaudeSettings, &e.text, &Desired::default(), &old).expect("edit");
        assert_eq!(
            serde_json::from_str::<Value>(&gone.text).expect("json"),
            json!({"permissions": {}}),
            "no record of creating it, so it is left"
        );
    }
}
