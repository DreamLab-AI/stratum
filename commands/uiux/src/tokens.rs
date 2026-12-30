//! Reading a design token file, and the colour pairs of its roles.
//!
//! The format is the Design Tokens Format Module 2025.10 and its Color
//! Module, Final Community Group Reports of 28 October 2025
//! (<https://www.designtokens.org/TR/2025.10/format/> and
//! <https://www.designtokens.org/TR/2025.10/color/>). Neither is a W3C
//! standard. A finding names the section that it rests on.
//!
//! The file is read whole and bounded, its references are resolved without
//! recursion, and every token is held to the rules of its type. Two things
//! of the format are not read: `$extends`, which copies one group into
//! another, and `$ref`, the JSON Pointer form of a reference. A file that
//! uses either is refused, because a check that left them out would report
//! missing tokens that are there and pass values that it had not seen.
//!
//! The format has no field that says which colour sits on which, so nothing
//! here guesses: the pairs are the ones the caller names.

use crate::{
    contrast::{parse_colour, printable, PAIR_LIMIT},
    json_text,
};
use anyhow::{bail, ensure, Context, Result};
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{json, Map, Number, Value};
use std::{
    collections::{HashMap, HashSet},
    fmt::{self, Write as _},
    io::{ErrorKind, Read as _},
    path::Path,
};

/// The largest token file read, in bytes.
pub(crate) const FILE_LIMIT: usize = 4 << 20;
/// The longest path of a token or group, in bytes. Every token carries its
/// path, so without a bound one long group name would be copied into each.
pub(crate) const PATH_LIMIT: usize = 512;
/// The most tokens and groups, counted together. Each keeps its path, and
/// `--json` prints up to three paths for each token, so a file of
/// [`FILE_LIMIT`] with one long group name would be copied many times over.
pub(crate) const ENTRY_LIMIT: usize = 20_000;
/// The most errors, and the most notes, kept and printed. The rest are
/// counted.
pub(crate) const FINDING_LIMIT: usize = 1000;

/// The most characters of a value in the table; `--json` has all of it.
const VALUE_WIDTH: usize = 80;

/// What stands in the colour column of a pair that has no colour. It holds
/// no `#`, so `contrast` reports the line as unchecked.
const UNCOMPUTED: &str = "uncomputed";

/// The types of the format, sections 8 and 9.
const TYPES: [&str; 13] = [
    "color",
    "dimension",
    "fontFamily",
    "fontWeight",
    "duration",
    "cubicBezier",
    "number",
    "strokeStyle",
    "border",
    "transition",
    "shadow",
    "gradient",
    "typography",
];

/// The names a font weight may have, section 8.4.
const WEIGHTS: [&str; 18] = [
    "thin",
    "hairline",
    "extra-light",
    "ultra-light",
    "light",
    "normal",
    "regular",
    "book",
    "medium",
    "semi-bold",
    "demi-bold",
    "bold",
    "extra-bold",
    "ultra-bold",
    "black",
    "heavy",
    "extra-black",
    "ultra-black",
];

/// The line styles that are a word, section 9.3.1.
const LINES: [&str; 8] = [
    "solid", "dashed", "dotted", "double", "groove", "ridge", "outset", "inset",
];

/// Read the file named, refusing anything that is not a regular file and
/// anything over `limit` bytes. What is named may be a pipe: it is refused
/// and not waited for.
pub(crate) fn read_file(path: &Path, limit: usize) -> Result<String> {
    let named = || printable(&path.display().to_string());
    let file = stratum_safe_io::open(path).map_err(|error| match error.kind() {
        ErrorKind::InvalidInput => anyhow::anyhow!("{}: {error}", named()),
        kind => anyhow::anyhow!("{}: cannot open: {kind}", named()),
    })?;
    let mut bytes = Vec::new();
    file.take(u64::try_from(limit)?.saturating_add(1))
        .read_to_end(&mut bytes)
        .with_context(|| format!("{}: cannot read", named()))?;
    ensure!(
        bytes.len() <= limit,
        "{}: larger than {limit} bytes",
        named()
    );
    String::from_utf8(bytes)
        .ok()
        .with_context(|| format!("{}: not UTF-8", named()))
}

/// A JSON value read with every object's names held to be different.
/// `serde_json` keeps the last of two equal names without a word, and a
/// token that the file defines twice would be checked once.
struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Any;
        impl<'de> Visitor<'de> for Any {
            type Value = Strict;

            fn expecting(&self, out: &mut fmt::Formatter) -> fmt::Result {
                out.write_str("a JSON value")
            }
            fn visit_bool<E>(self, value: bool) -> Result<Strict, E> {
                Ok(Strict(Value::Bool(value)))
            }
            fn visit_i64<E>(self, value: i64) -> Result<Strict, E> {
                Ok(Strict(value.into()))
            }
            fn visit_u64<E>(self, value: u64) -> Result<Strict, E> {
                Ok(Strict(value.into()))
            }
            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Strict, E> {
                Number::from_f64(value)
                    .map(|number| Strict(Value::Number(number)))
                    .ok_or_else(|| E::custom("a number is not finite"))
            }
            fn visit_str<E>(self, value: &str) -> Result<Strict, E> {
                Ok(Strict(value.into()))
            }
            fn visit_string<E>(self, value: String) -> Result<Strict, E> {
                Ok(Strict(value.into()))
            }
            fn visit_unit<E>(self) -> Result<Strict, E> {
                Ok(Strict(Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Strict, A::Error> {
                let mut items = Vec::new();
                while let Some(Strict(item)) = seq.next_element()? {
                    items.push(item);
                }
                Ok(Strict(Value::Array(items)))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Strict, A::Error> {
                let mut entries = Map::new();
                while let Some(name) = map.next_key::<String>()? {
                    if entries.contains_key(&name) {
                        return Err(de::Error::custom(format!(
                            "the name {} is given twice in one object",
                            quoted(&name)
                        )));
                    }
                    let Strict(value) = map.next_value()?;
                    entries.insert(name, value);
                }
                Ok(Strict(Value::Object(entries)))
            }
        }
        deserializer.deserialize_any(Any)
    }
}

/// Text of the file as a message quotes it: cut to forty characters, and
/// with what cannot be seen written out.
fn quoted(text: &str) -> String {
    let mut short: String = text.chars().take(40).collect();
    if short.len() < text.len() {
        short.push_str("...");
    }
    format!("\"{}\"", printable(&short))
}

/// One thing said about a token or a group.
struct Finding {
    /// The path of the token or group.
    name: String,
    /// The section of the format that it rests on.
    section: &'static str,
    message: String,
}

/// Findings of one kind, bounded, with a count of all of them.
#[derive(Default)]
struct Findings {
    kept: Vec<Finding>,
    count: usize,
}

impl Findings {
    fn add(&mut self, name: &str, section: &'static str, message: impl Into<String>) {
        self.count += 1;
        if self.kept.len() < FINDING_LIMIT {
            self.kept.push(Finding {
                name: name.to_owned(),
                section,
                message: message.into(),
            });
        }
    }

    fn write(&self, out: &mut String, kind: &str) {
        for finding in &self.kept {
            let name = if finding.name.is_empty() {
                "(top level)".to_owned()
            } else {
                printable(&finding.name)
            };
            let _ = writeln!(
                out,
                "{kind}: {name}: {} [{}]",
                finding.message, finding.section
            );
        }
        if self.count > self.kept.len() {
            let _ = writeln!(
                out,
                "{kind}: {} more not shown",
                self.count - self.kept.len()
            );
        }
    }

    fn json(&self) -> Value {
        self.kept
            .iter()
            .map(|finding| {
                json!({
                    "name": finding.name,
                    "section": finding.section,
                    "message": finding.message,
                })
            })
            .collect()
    }
}

/// What a string value is, where a reference may stand.
enum Text<'a> {
    Plain,
    /// The path between the braces.
    Reference(&'a str),
    /// It has a brace at one end and is not a reference.
    Malformed,
}

/// Read the curly brace syntax of section 7.1.1.
fn reference(text: &str) -> Text<'_> {
    let inner = text
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'));
    match inner {
        Some(path) if !path.is_empty() && !path.contains(['{', '}']) => Text::Reference(path),
        None if !text.starts_with('{') && !text.ends_with('}') => Text::Plain,
        _ => Text::Malformed,
    }
}

/// A colour as far as this command can say what it is.
#[derive(Clone, Copy)]
struct Colour {
    /// The 8-bit sRGB value: of the components where the colour space is
    /// sRGB, and otherwise of the `hex` fallback, if there is one.
    rgb: Option<[u8; 3]>,
    /// The value is that of the fallback.
    fallback: bool,
    alpha: f64,
}

/// One token as read, and what became of it.
struct Token<'a> {
    path: String,
    value: &'a Value,
    /// `$type` on the token.
    own_type: Option<&'a str>,
    /// `$type` of the nearest group that sets one.
    group_type: Option<&'a str>,
    deprecated: bool,
    /// The type by the rules of section 5.2.2, where there is one.
    kind: Option<&'a str>,
    /// The token that its value refers to, where the whole value is a
    /// reference that leads somewhere.
    target: Option<usize>,
    /// The token that holds the value in the end: itself, or the last of a
    /// chain of references.
    holder: Option<usize>,
    /// An error was found in the token, so its value is not used.
    broken: bool,
    colour: Option<Colour>,
    /// The notes about its use in a pair have been made.
    noted: bool,
}

/// What a group hands down to what is in it.
#[derive(Clone, Copy)]
struct Inherited<'a> {
    kind: Option<&'a str>,
    deprecated: bool,
}

/// A token file, read, resolved and checked.
pub(crate) struct File<'a> {
    tokens: Vec<Token<'a>>,
    index: HashMap<String, usize>,
    groups: HashSet<String>,
    /// The tokens and groups met so far, held to [`ENTRY_LIMIT`].
    entries: usize,
    errors: Findings,
    notes: Findings,
}

/// Parse the text of a token file as JSON with no name given twice.
pub(crate) fn parse(text: &str) -> Result<Value> {
    // `serde_json` refuses to go 128 or more levels deep, which bounds
    // every walk below.
    let Strict(root) = serde_json::from_str(text).context("not a JSON file this command reads")?;
    ensure!(root.is_object(), "the file is not a JSON object");
    Ok(root)
}

impl<'a> File<'a> {
    /// Check a parsed file. Refused: a file that uses `$extends` or `$ref`,
    /// one with a path over [`PATH_LIMIT`], and one with more tokens and
    /// groups than [`ENTRY_LIMIT`].
    pub(crate) fn check(root: &'a Value) -> Result<Self> {
        let mut file = Self {
            tokens: Vec::new(),
            index: HashMap::new(),
            groups: HashSet::new(),
            entries: 0,
            errors: Findings::default(),
            notes: Findings::default(),
        };
        let top = root.as_object().context("the file is not a JSON object")?;
        if top.contains_key("$value") {
            file.errors.add(
                "",
                "Format 5.1",
                "the top level has a $value, and a token needs a name",
            );
        } else {
            let inherited = Inherited {
                kind: None,
                deprecated: false,
            };
            file.group(top, "", true, inherited)?;
        }
        let order = file.link();
        file.resolve(&order);
        Ok(file)
    }

    /// The properties a group and a token share: `$type`, `$description`,
    /// `$deprecated` and `$extensions`.
    fn properties(
        &mut self,
        object: &'a Map<String, Value>,
        path: &str,
        inherited: Inherited<'a>,
    ) -> (Option<&'a str>, bool) {
        let kind = match object.get("$type") {
            None => None,
            Some(Value::String(kind)) if TYPES.contains(&kind.as_str()) => Some(kind.as_str()),
            Some(Value::String(kind)) => {
                let message = format!("{} is not a type of the format", quoted(kind));
                self.errors.add(path, "Format 5.2.2", message);
                None
            }
            Some(_) => {
                self.errors
                    .add(path, "Format 5.2.2", "$type is not a string");
                None
            }
        };
        if object.get("$description").is_some_and(|v| !v.is_string()) {
            self.errors
                .add(path, "Format 5.2.1", "$description is not a string");
        }
        if object.get("$extensions").is_some_and(|v| !v.is_object()) {
            self.errors
                .add(path, "Format 5.2.3", "$extensions is not an object");
        }
        let deprecated = match object.get("$deprecated") {
            None => inherited.deprecated,
            Some(Value::Bool(flag)) => *flag,
            Some(Value::String(_)) => true,
            Some(_) => {
                self.errors.add(
                    path,
                    "Format 5.2.4",
                    "$deprecated is not true, false or a string",
                );
                inherited.deprecated
            }
        };
        (kind, deprecated)
    }

    /// Read a group. `sound` is false below a name that no reference can
    /// reach, so that nothing in it is found by one.
    fn group(
        &mut self,
        object: &'a Map<String, Value>,
        path: &str,
        sound: bool,
        inherited: Inherited<'a>,
    ) -> Result<()> {
        for word in ["$extends", "$ref"] {
            if object.contains_key(word) {
                bail!(unread(word, path));
            }
        }
        if sound && !path.is_empty() {
            self.groups.insert(path.to_owned());
        }
        let (kind, deprecated) = self.properties(object, path, inherited);
        let below = Inherited {
            kind: kind.or(inherited.kind),
            deprecated,
        };
        let mut folded: HashMap<String, &str> = HashMap::new();
        let mut empty = true;
        for (name, child) in object {
            let known = matches!(
                name.as_str(),
                "$type" | "$description" | "$deprecated" | "$extensions"
            );
            if known {
                continue;
            }
            let root = name == "$root";
            if name.starts_with('$') && !root && !child.is_object() {
                let message = format!("{} is not a property of the format", quoted(name));
                self.notes.add(path, "Format 6.3", message);
                continue;
            }
            empty = false;
            if child.is_object() {
                self.entries += 1;
                ensure!(
                    self.entries <= ENTRY_LIMIT,
                    "the file holds more than {ENTRY_LIMIT} tokens and groups"
                );
            }
            let place = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}.{name}")
            };
            ensure!(
                place.len() <= PATH_LIMIT,
                "a token or group has a path of more than {PATH_LIMIT} bytes, beginning {}",
                quoted(&place)
            );
            let mut reachable = sound;
            if name.starts_with('$') && !root {
                self.errors
                    .add(&place, "Format 5.1.1", "the name begins with $");
            }
            if name.contains(['{', '}', '.']) {
                self.errors.add(
                    &place,
                    "Format 5.1.1",
                    format!("the name {} holds {{, }} or a full stop", quoted(name)),
                );
                reachable = false;
            }
            if name.is_empty() {
                self.errors.add(
                    path,
                    "Format 5.1",
                    "holds a token or a group whose name is empty",
                );
                reachable = false;
            }
            if let Some(other) = folded.insert(name.to_lowercase(), name) {
                let message = format!("differs only in case from {}", quoted(other));
                self.notes.add(&place, "Format 5.1", message);
            }
            match child {
                Value::Object(child) if child.contains_key("$value") => {
                    self.token(child, place, reachable, below)?;
                }
                Value::Object(child) => {
                    if root && !child.contains_key("$ref") {
                        self.errors
                            .add(&place, "Format 6.2", "$root is not a token: no $value");
                    }
                    self.group(child, &place, reachable, below)?;
                }
                _ => self.errors.add(
                    &place,
                    "Format 6.1",
                    "neither a token nor a group: not a JSON object",
                ),
            }
        }
        if empty && kind.is_some() {
            self.notes.add(
                path,
                "Format 6.5",
                "a type and nothing else: an empty group, or a token that lacks its $value",
            );
        }
        Ok(())
    }

    fn token(
        &mut self,
        object: &'a Map<String, Value>,
        path: String,
        reachable: bool,
        inherited: Inherited<'a>,
    ) -> Result<()> {
        let before = self.errors.count;
        for (name, child) in object {
            match name.as_str() {
                "$value" | "$type" | "$description" | "$deprecated" | "$extensions" => {}
                "$ref" | "$extends" => bail!(unread(name, &path)),
                _ if name.starts_with('$') && !child.is_object() => {
                    let message = format!("{} is not a property of the format", quoted(name));
                    self.notes.add(&path, "Format 5.2", message);
                }
                _ => {
                    let message = format!("has a $value and also holds {}", quoted(name));
                    self.errors.add(&path, "Format 6.1", message);
                }
            }
        }
        let value = &object["$value"];
        if holds_ref(value) {
            bail!(unread("$ref", &path));
        }
        let (own_type, deprecated) = self.properties(object, &path, inherited);
        if reachable {
            self.index.insert(path.clone(), self.tokens.len());
        }
        self.tokens.push(Token {
            path,
            value,
            own_type,
            group_type: inherited.kind,
            deprecated,
            kind: None,
            target: None,
            holder: None,
            broken: self.errors.count > before,
            colour: None,
            noted: false,
        });
        Ok(())
    }

    /// Follow every reference one step, report those that lead nowhere or
    /// into a circle, and return the other tokens in an order in which each
    /// comes after all that it refers to. No recursion, and time in
    /// proportion to the file, however long a chain is.
    fn link(&mut self) -> Vec<usize> {
        let mut waiting = vec![0usize; self.tokens.len()];
        let mut users: Vec<Vec<usize>> = vec![Vec::new(); self.tokens.len()];
        for (id, waits) in waiting.iter_mut().enumerate() {
            let mut found = Vec::new();
            references(self.tokens[id].value, &mut found);
            let whole = self.tokens[id].value.is_string();
            for path in found {
                if let Some(&target) = self.index.get(path) {
                    *waits += 1;
                    users[target].push(id);
                    if whole {
                        self.tokens[id].target = Some(target);
                    }
                    continue;
                }
                let message = if self.groups.contains(path) {
                    format!("refers to {}, which is a group", quoted(path))
                } else {
                    format!("refers to {}, which is not in the file", quoted(path))
                };
                self.fault(id, "Format 7.4.5", message);
            }
        }
        let mut order: Vec<usize> = (0..waiting.len()).filter(|&id| waiting[id] == 0).collect();
        let mut next = 0;
        while let Some(&id) = order.get(next) {
            next += 1;
            for &user in &users[id] {
                waiting[user] -= 1;
                if waiting[user] == 0 {
                    order.push(user);
                }
            }
        }
        for (id, &left) in waiting.iter().enumerate() {
            if left > 0 {
                self.fault(
                    id,
                    "Format 7.2.3",
                    "its references lead into a circle, so it has no value",
                );
            }
        }
        order
    }

    fn fault(&mut self, id: usize, section: &'static str, message: impl Into<String>) {
        self.tokens[id].broken = true;
        self.errors.add(&self.tokens[id].path, section, message);
    }

    /// Give every token in `order` its type and its value, and check it.
    fn resolve(&mut self, order: &[usize]) {
        // Types first: a check of one token asks for the types of others.
        for &id in order {
            let token = &self.tokens[id];
            let (kind, holder) = match token.target {
                Some(target) => {
                    let target = &self.tokens[target];
                    (token.own_type.or(target.kind), target.holder)
                }
                None if self.is_dangling(id) => (token.own_type, None),
                None => (token.own_type.or(token.group_type), Some(id)),
            };
            self.tokens[id].kind = kind;
            self.tokens[id].holder = holder;
        }
        for &id in order {
            let (value, kind) = (self.tokens[id].value, self.tokens[id].kind);
            if let Some(target) = self.tokens[id].target {
                let target = &self.tokens[target];
                let (theirs, broken, colour) = (target.kind, target.broken, target.colour);
                match (self.tokens[id].own_type, theirs) {
                    (Some(own), Some(theirs)) if own != theirs => {
                        let message = format!("its $type is {own} and it refers to a {theirs}");
                        self.fault(id, "Format 7.4.5", message);
                    }
                    // The error is the other token's; it is not said twice.
                    _ if broken => self.tokens[id].broken = true,
                    _ => self.tokens[id].colour = colour,
                }
                continue;
            }
            if self.is_dangling(id) {
                continue;
            }
            let Some(kind) = kind else {
                // An unknown $type has been reported already.
                if !self.tokens[id].broken {
                    self.fault(
                        id,
                        "Format 5.2.2",
                        "has no type: none on the token, none on a group around it",
                    );
                }
                continue;
            };
            let mut check = Check {
                file: self,
                errors: Vec::new(),
                notes: Vec::new(),
            };
            check.value(kind, value, "$value", true);
            let Check { errors, notes, .. } = check;
            for (section, message) in errors {
                self.fault(id, section, message);
            }
            for (section, message) in notes {
                self.notes.add(&self.tokens[id].path, section, message);
            }
            if kind == "color" && !self.tokens[id].broken {
                self.tokens[id].colour = colour(value);
            }
        }
    }

    /// The whole value is written as a reference, and it leads nowhere or is
    /// not well formed. A malformed one is reported by the value's check.
    fn is_dangling(&self, id: usize) -> bool {
        let token = &self.tokens[id];
        token.target.is_none()
            && token
                .value
                .as_str()
                .is_some_and(|text| matches!(reference(text), Text::Reference(_)))
    }
}

/// Why a file with `$extends` or `$ref` is refused.
fn unread(word: &str, path: &str) -> String {
    let place = if path.is_empty() {
        "the top level".to_owned()
    } else {
        quoted(path)
    };
    format!("{place} uses {word}, which this command does not read; nothing was checked")
}

/// Whether a value holds a JSON Pointer reference at any depth.
fn holds_ref(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.contains_key("$ref") || map.values().any(holds_ref),
        Value::Array(items) => items.iter().any(holds_ref),
        _ => false,
    }
}

/// Every well-formed reference in a value, at any depth.
fn references<'a>(value: &'a Value, found: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => {
            if let Text::Reference(path) = reference(text) {
                found.push(path);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| references(item, found)),
        Value::Object(map) => map.values().for_each(|item| references(item, found)),
        _ => {}
    }
}

/// The check of one token's value against its type.
struct Check<'c, 'a> {
    file: &'c File<'a>,
    errors: Vec<(&'static str, String)>,
    notes: Vec<(&'static str, String)>,
}

impl Check<'_, '_> {
    fn error(&mut self, section: &'static str, message: impl Into<String>) {
        self.errors.push((section, message.into()));
    }

    /// Check a value, or a part of a composite value, which may be a
    /// reference to a token of the same type.
    fn value(&mut self, kind: &str, value: &Value, at: &str, whole: bool) {
        if let Value::String(text) = value {
            match reference(text) {
                Text::Plain => {}
                Text::Malformed => {
                    self.error(
                        "Format 7.4.5",
                        format!("{at}: {} is not a well-formed reference", quoted(text)),
                    );
                    return;
                }
                Text::Reference(path) => {
                    // One that leads nowhere has been reported.
                    let target = self.file.index.get(path).map(|&id| &self.file.tokens[id]);
                    if let Some(other) = target.and_then(|target| target.kind) {
                        if other != kind {
                            self.error(
                                "Format 7.4.5",
                                format!("{at}: needs a {kind} and refers to a {other}"),
                            );
                        }
                    }
                    return;
                }
            }
        }
        match kind {
            "color" => self.colour(value, at),
            "dimension" => self.measure(value, at, "Format 8.2", ["px", "rem"]),
            "duration" => self.measure(value, at, "Format 8.5", ["ms", "s"]),
            "fontFamily" => self.family(value, at),
            "fontWeight" => {
                let sound = match value {
                    Value::Number(_) => within(value, 1.0, 1000.0),
                    Value::String(name) => WEIGHTS.contains(&name.as_str()),
                    _ => false,
                };
                if !sound {
                    self.error(
                        "Format 8.4",
                        format!("{at}: not a number from 1 to 1000 or a weight's name"),
                    );
                }
            }
            "cubicBezier" => {
                let sound = value.as_array().is_some_and(|points| {
                    points.len() == 4
                        && points.iter().all(Value::is_number)
                        && within(&points[0], 0.0, 1.0)
                        && within(&points[2], 0.0, 1.0)
                });
                if !sound {
                    self.error(
                        "Format 8.6",
                        format!("{at}: not four numbers with the first and third from 0 to 1"),
                    );
                }
            }
            "number" => {
                if !value.is_number() {
                    self.error("Format 8.7", format!("{at}: not a number"));
                }
            }
            "strokeStyle" => self.stroke(value, at),
            "border" => self.parts(
                value,
                at,
                "Format 9.4",
                &[
                    ("color", "color"),
                    ("width", "dimension"),
                    ("style", "strokeStyle"),
                ],
            ),
            "transition" => self.parts(
                value,
                at,
                "Format 9.5",
                &[
                    ("duration", "duration"),
                    ("delay", "duration"),
                    ("timingFunction", "cubicBezier"),
                ],
            ),
            "typography" => self.parts(
                value,
                at,
                "Format 9.8",
                &[
                    ("fontFamily", "fontFamily"),
                    ("fontSize", "dimension"),
                    ("fontWeight", "fontWeight"),
                    ("letterSpacing", "dimension"),
                    ("lineHeight", "number"),
                ],
            ),
            "shadow" => match value {
                Value::Array(layers) if whole => {
                    for (place, layer) in layers.iter().enumerate() {
                        self.value("shadow", layer, &format!("{at}[{place}]"), false);
                    }
                }
                _ => self.parts(
                    value,
                    at,
                    "Format 9.6",
                    &[
                        ("color", "color"),
                        ("offsetX", "dimension"),
                        ("offsetY", "dimension"),
                        ("blur", "dimension"),
                        ("spread", "dimension"),
                        ("inset", "?boolean"),
                    ],
                ),
            },
            // `TYPES` has no other name than this one.
            _ => self.gradient(value, at),
        }
    }

    /// An object whose parts have fixed names and types. A type that begins
    /// with a question mark is that of a part which may be left out.
    fn parts(&mut self, value: &Value, at: &str, section: &'static str, parts: &[(&str, &str)]) {
        let Some(object) = value.as_object() else {
            self.error(section, format!("{at}: not an object"));
            return;
        };
        for &(name, kind) in parts {
            match (object.get(name), kind) {
                (None, "?boolean") => {}
                (None, _) => self.error(section, format!("{at}: has no {name}")),
                (Some(part), "?boolean") => {
                    if !part.is_boolean() {
                        self.error(section, format!("{at}.{name}: not true or false"));
                    }
                }
                (Some(part), _) => self.value(kind, part, &format!("{at}.{name}"), false),
            }
        }
        for name in object.keys() {
            if !parts.iter().any(|(known, _)| known == name) {
                self.error(
                    "Format 9.2",
                    format!("{at}: {} is not a part of this type", quoted(name)),
                );
            }
        }
    }

    /// A number with one of two units.
    fn measure(&mut self, value: &Value, at: &str, section: &'static str, units: [&str; 2]) {
        let Some(object) = value.as_object() else {
            self.error(
                section,
                format!("{at}: not an object with a value and a unit"),
            );
            return;
        };
        if !object.get("value").is_some_and(Value::is_number) {
            self.error(section, format!("{at}.value: not a number"));
        }
        let unit = object.get("unit").and_then(Value::as_str);
        if !unit.is_some_and(|unit| units.contains(&unit)) {
            self.error(
                section,
                format!("{at}.unit: not {} or {}", units[0], units[1]),
            );
        }
        self.spare(object, at, section, &["value", "unit"]);
    }

    /// Say which names of an object the format does not define for it. The
    /// format does not forbid them here, so it is a note.
    fn spare(
        &mut self,
        object: &Map<String, Value>,
        at: &str,
        section: &'static str,
        known: &[&str],
    ) {
        for name in object.keys() {
            if !known.contains(&name.as_str()) {
                self.notes.push((
                    section,
                    format!("{at}: {} is not defined for this type", quoted(name)),
                ));
            }
        }
    }

    fn family(&mut self, value: &Value, at: &str) {
        let sound = match value {
            Value::String(_) => true,
            Value::Array(names) => {
                !names.is_empty()
                    && names.iter().all(|name| {
                        name.as_str()
                            .is_some_and(|name| matches!(reference(name), Text::Plain))
                    })
            }
            _ => false,
        };
        if !sound {
            self.error(
                "Format 8.3",
                format!("{at}: not a font name or a list of font names"),
            );
        }
    }

    fn stroke(&mut self, value: &Value, at: &str) {
        const SECTION: &str = "Format 9.3";
        match value {
            Value::String(style) if LINES.contains(&style.as_str()) => {}
            Value::Object(object) => {
                match object.get("dashArray").and_then(Value::as_array) {
                    Some(dashes) => {
                        for (place, dash) in dashes.iter().enumerate() {
                            let at = format!("{at}.dashArray[{place}]");
                            self.value("dimension", dash, &at, false);
                        }
                    }
                    None => self.error(SECTION, format!("{at}.dashArray: not a list")),
                }
                let cap = object.get("lineCap").and_then(Value::as_str);
                if !cap.is_some_and(|cap| ["round", "butt", "square"].contains(&cap)) {
                    self.error(SECTION, format!("{at}.lineCap: not round, butt or square"));
                }
                for name in object.keys() {
                    if name != "dashArray" && name != "lineCap" {
                        self.error(
                            "Format 9.2",
                            format!("{at}: {} is not a part of this type", quoted(name)),
                        );
                    }
                }
            }
            _ => self.error(
                SECTION,
                format!("{at}: not a line style's name or an object"),
            ),
        }
    }

    fn gradient(&mut self, value: &Value, at: &str) {
        const SECTION: &str = "Format 9.7";
        let Some(stops) = value.as_array() else {
            self.error(SECTION, format!("{at}: not a list of stops"));
            return;
        };
        for (place, stop) in stops.iter().enumerate() {
            let at = format!("{at}[{place}]");
            if stop.is_string() {
                self.value("gradient", stop, &at, false);
                continue;
            }
            self.parts(
                stop,
                &at,
                SECTION,
                &[("color", "color"), ("position", "number")],
            );
            let position = stop.get("position");
            if position.is_some_and(|p| p.is_number() && !within(p, 0.0, 1.0)) {
                self.notes.push((
                    SECTION,
                    format!("{at}.position: outside 0 to 1, so it is read as the nearer end"),
                ));
            }
        }
    }

    fn colour(&mut self, value: &Value, at: &str) {
        const SECTION: &str = "Color 4.1";
        let Some(object) = value.as_object() else {
            self.error(
                SECTION,
                format!("{at}: not an object with a colorSpace and components"),
            );
            return;
        };
        let space = object.get("colorSpace").and_then(Value::as_str);
        let ranges = space.and_then(ranges);
        if ranges.is_none() {
            self.error(
                "Color 4.2",
                format!("{at}.colorSpace: not a colour space of the format"),
            );
        }
        match object.get("components").and_then(Value::as_array) {
            Some(components) if components.len() == 3 => {
                for (place, component) in components.iter().enumerate() {
                    let number = component.as_f64();
                    if number.is_none() && component.as_str() != Some("none") {
                        self.error(
                            SECTION,
                            format!("{at}.components[{place}]: not a number or \"none\""),
                        );
                    } else if number.is_none() && space == Some("srgb") {
                        self.notes.push((
                            "Color 4.1.1",
                            format!("{at}.components[{place}]: \"none\" is read as 0"),
                        ));
                    } else if let (Some(number), Some(ranges)) = (number, ranges) {
                        if !ranges[place].holds(number) {
                            self.error(
                                "Color 4.2",
                                format!("{at}.components[{place}]: {number} is out of range"),
                            );
                        }
                    }
                }
            }
            _ => self.error(SECTION, format!("{at}.components: not a list of three")),
        }
        if object
            .get("alpha")
            .is_some_and(|alpha| !within(alpha, 0.0, 1.0))
        {
            self.error(SECTION, format!("{at}.alpha: not a number from 0 to 1"));
        }
        if let Some(hex) = object.get("hex") {
            let hex = hex.as_str().filter(|hex| hex.len() == 7);
            match hex.and_then(parse_colour) {
                None => self.error(SECTION, format!("{at}.hex: not # and six digits")),
                Some(rgb) if space == Some("srgb") => {
                    if let Some(own) = components(value).filter(|&own| own != rgb) {
                        self.notes.push((
                            SECTION,
                            format!(
                                "{at}.hex: is {} and the components are {}",
                                hexadecimal(rgb),
                                hexadecimal(own)
                            ),
                        ));
                    }
                }
                Some(_) => {}
            }
        }
        self.spare(
            object,
            at,
            SECTION,
            &["colorSpace", "components", "alpha", "hex"],
        );
    }
}

/// Whether a value is a number from `low` to `high`, both included.
fn within(value: &Value, low: f64, high: f64) -> bool {
    value
        .as_f64()
        .is_some_and(|number| (low..=high).contains(&number))
}

/// The values one component of a colour may have, Color Module 4.2.
#[derive(Clone, Copy)]
enum Range {
    /// From 0 to this, which is included.
    To(f64),
    /// From 0 to 360, which is not included.
    Hue,
    /// Any number.
    Any,
}

impl Range {
    fn holds(self, number: f64) -> bool {
        match self {
            Self::To(high) => (0.0..=high).contains(&number),
            Self::Hue => (0.0..360.0).contains(&number),
            Self::Any => true,
        }
    }
}

/// The ranges of a colour space's three components; nothing for a name that
/// is not one.
fn ranges(space: &str) -> Option<[Range; 3]> {
    use Range::{Any, Hue, To};
    Some(match space {
        "srgb" | "srgb-linear" | "display-p3" | "a98-rgb" | "prophoto-rgb" | "rec2020"
        | "xyz-d65" | "xyz-d50" => [To(1.0); 3],
        "hsl" | "hwb" => [Hue, To(100.0), To(100.0)],
        "lab" => [To(100.0), Any, Any],
        "lch" => [To(100.0), To(f64::INFINITY), Hue],
        "oklab" => [To(1.0), Any, Any],
        "oklch" => [To(1.0), To(f64::INFINITY), Hue],
        _ => return None,
    })
}

/// The 8-bit value of a colour's three components, taken as sRGB, each
/// rounded to the nearest step. `none` counts as 0, as CSS renders it.
/// Nothing when they are not three such components in range.
fn components(value: &Value) -> Option<[u8; 3]> {
    let list = value.get("components")?.as_array()?;
    let mut rgb = [0u8; 3];
    if list.len() != rgb.len() {
        return None;
    }
    for (channel, component) in rgb.iter_mut().zip(list) {
        let number = match component {
            Value::String(word) if word == "none" => 0.0,
            other => other.as_f64()?,
        };
        if !(0.0..=1.0).contains(&number) {
            return None;
        }
        // From 0 to 255 after rounding, so nothing is lost.
        *channel = (number * 255.0).round() as u8;
    }
    Some(rgb)
}

/// What is known of a colour that has passed its check.
fn colour(value: &Value) -> Option<Colour> {
    let alpha = value.get("alpha").map_or(Some(1.0), Value::as_f64)?;
    let own = if value.get("colorSpace")?.as_str()? == "srgb" {
        components(value)
    } else {
        None
    };
    let hex = value
        .get("hex")
        .and_then(Value::as_str)
        .and_then(parse_colour);
    Some(Colour {
        rgb: own.or(hex),
        fallback: own.is_none(),
        alpha,
    })
}

fn hexadecimal([red, green, blue]: [u8; 3]) -> String {
    format!("#{red:02x}{green:02x}{blue:02x}")
}

/// One pair of names, as the caller gave it.
pub(crate) struct Named {
    foreground: String,
    background: String,
    label: String,
}

/// Read the pairs of an input: one to a line, `{NAME} {NAME} [LABEL...]`,
/// blank lines and lines that begin with a semicolon skipped. The names are
/// in curly braces, as a reference is written in the file, because a name
/// may hold a space and may not hold a brace.
pub(crate) fn read_pairs(text: &str) -> Result<Vec<Named>> {
    fn name(text: &str) -> Option<(&str, &str)> {
        let (name, rest) = text.strip_prefix('{')?.split_once('}')?;
        let sound = !name.is_empty() && !name.contains('{');
        sound.then(|| (name, rest.trim_start_matches([' ', '\t'])))
    }
    let mut pairs = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim_matches([' ', '\t']);
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        ensure!(
            pairs.len() < PAIR_LIMIT,
            "more than {PAIR_LIMIT} pairs were named"
        );
        let Some(((foreground, background), rest)) =
            name(line).and_then(|(one, rest)| name(rest).map(|(other, rest)| ((one, other), rest)))
        else {
            bail!(
                "pair {}: {} is not '{{NAME}} {{NAME}} [LABEL...]'",
                index + 1,
                quoted(line)
            );
        };
        let words: Vec<&str> = rest.split([' ', '\t']).filter(|w| !w.is_empty()).collect();
        pairs.push(Named {
            foreground: foreground.to_owned(),
            background: background.to_owned(),
            label: if words.is_empty() {
                format!("{foreground} on {background}")
            } else {
                words.join(" ")
            },
        });
    }
    Ok(pairs)
}

/// One pair with its two colours, or why one of them has none.
struct Resolved<'a> {
    named: &'a Named,
    foreground: Result<String, String>,
    background: Result<String, String>,
}

impl Resolved<'_> {
    fn reasons(&self) -> Vec<&str> {
        [&self.foreground, &self.background]
            .into_iter()
            .filter_map(|side| side.as_ref().err().map(String::as_str))
            .collect()
    }
}

/// What `tokens` prints, and whether the file and the pairs were sound.
pub(crate) struct Answer {
    pub(crate) out: String,
    pub(crate) remark: String,
    /// An error was found in the file.
    pub(crate) faulty: bool,
    /// The file has no token, or a pair has no colour.
    pub(crate) incomplete: bool,
}

impl File<'_> {
    /// The colour a pair's name stands for, as `#rrggbb`.
    fn paint(&mut self, name: &str) -> Result<String, String> {
        let shown = quoted(name);
        let Some(&id) = self.index.get(name) else {
            return Err(if self.groups.contains(name) {
                format!("{shown} is a group")
            } else {
                format!("{shown} is not in the file")
            });
        };
        let token = &self.tokens[id];
        if token.broken {
            return Err(format!(
                "{shown} has an error or refers to a token with one"
            ));
        }
        let Some(colour) = token.colour else {
            let kind = token.kind.unwrap_or("token without a type");
            return Err(format!("{shown} is a {kind}, not a color"));
        };
        if colour.alpha < 1.0 {
            return Err(format!("{shown} has alpha {}", colour.alpha));
        }
        let Some(rgb) = colour.rgb else {
            return Err(format!("{shown} is not in srgb and has no hex"));
        };
        let first = !token.noted;
        if first && token.deprecated {
            self.notes
                .add(name, "Format 5.2.4", "is deprecated and is in a pair");
        }
        if first && colour.fallback {
            self.notes.add(
                name,
                "Color 4.1",
                "is not in srgb: its pair is that of its hex fallback",
            );
        }
        self.tokens[id].noted = true;
        Ok(hexadecimal(rgb))
    }

    /// Print the tokens, or the pairs if any were asked for, and say what
    /// was found.
    pub(crate) fn answer(mut self, pairs: Option<&[Named]>, as_json: bool) -> Result<Answer> {
        let resolved: Vec<Resolved> = pairs
            .unwrap_or_default()
            .iter()
            .map(|named| Resolved {
                named,
                foreground: self.paint(&named.foreground),
                background: self.paint(&named.background),
            })
            .collect();
        let unpaired = resolved
            .iter()
            .filter(|pair| !pair.reasons().is_empty())
            .count();
        let empty_list = pairs.is_some_and(<[Named]>::is_empty);
        let out = if as_json {
            self.json(pairs.is_some().then_some(resolved.as_slice()))?
        } else if pairs.is_some() {
            pair_lines(&resolved)
        } else {
            self.table()
        };
        let mut remark = String::new();
        if !as_json {
            self.errors.write(&mut remark, "error");
            self.notes.write(&mut remark, "note");
        }
        if self.tokens.is_empty() {
            remark.push_str("nothing checked: the file holds no token\n");
        } else if !as_json {
            let _ = writeln!(
                remark,
                "{} tokens, {} errors, {} notes",
                self.tokens.len(),
                self.errors.count,
                self.notes.count
            );
        }
        if empty_list {
            remark.push_str("no pair was named\n");
        }
        if unpaired > 0 {
            let _ = writeln!(
                remark,
                "{unpaired} of {} pairs have no two colours to compare",
                resolved.len()
            );
        }
        Ok(Answer {
            out,
            remark,
            faulty: self.errors.count > 0,
            incomplete: self.tokens.is_empty() || empty_list || unpaired > 0,
        })
    }

    /// The token that holds a sound token's value.
    fn holder(token: &Token) -> Option<usize> {
        token.holder.filter(|_| !token.broken)
    }

    fn table(&self) -> String {
        let mut out = String::from("token\ttype\tvalue\trefers to\n");
        // Written once for each value and cut, so that many references to one
        // long value do not multiply it.
        let values: Vec<String> = self
            .tokens
            .iter()
            .enumerate()
            .map(|(id, token)| match token.colour {
                _ if Self::holder(token) != Some(id) => String::new(),
                Some(Colour {
                    rgb: Some(rgb),
                    alpha,
                    ..
                }) if alpha >= 1.0 => hexadecimal(rgb),
                _ => brief(token.value),
            })
            .collect();
        for token in &self.tokens {
            let value = Self::holder(token).map_or("-", |id| &values[id]);
            let target = token.target.map_or("-", |id| &self.tokens[id].path);
            let _ = writeln!(
                out,
                "{}\t{}\t{}\t{}",
                printable(&token.path),
                token.kind.unwrap_or("-"),
                value,
                printable(target)
            );
        }
        out
    }

    fn json(&self, pairs: Option<&[Resolved]>) -> Result<String> {
        let tokens: Vec<Value> = self
            .tokens
            .iter()
            .enumerate()
            .map(|(id, token)| {
                // A value is given where it is held and not again at each
                // reference to it: `value_from` says where to look.
                let holder = Self::holder(token);
                json!({
                    "name": token.path,
                    "type": token.kind,
                    "value": holder.filter(|&other| other == id).map(|_| token.value),
                    "value_from": holder.map(|id| &self.tokens[id].path),
                    "refers_to": token.target.map(|id| &self.tokens[id].path),
                    "deprecated": token.deprecated,
                })
            })
            .collect();
        let mut report = json!({
            "tokens": tokens,
            "error_count": self.errors.count,
            "errors": self.errors.json(),
            "note_count": self.notes.count,
            "notes": self.notes.json(),
        });
        if let Some(pairs) = pairs {
            report["pairs"] = pairs
                .iter()
                .map(|pair| {
                    let reasons = pair.reasons();
                    json!({
                        "foreground_token": pair.named.foreground,
                        "background_token": pair.named.background,
                        "foreground": pair.foreground.as_ref().ok(),
                        "background": pair.background.as_ref().ok(),
                        "label": pair.named.label,
                        "reason": (!reasons.is_empty()).then(|| reasons.join("; ")),
                    })
                })
                .collect();
        }
        json_text(&report)
    }
}

/// A value on one line, safe to print: a number with its unit, or the JSON,
/// cut to [`VALUE_WIDTH`] characters.
fn brief(value: &Value) -> String {
    let whole = match (value.get("value"), value.get("unit")) {
        (Some(Value::Number(number)), Some(Value::String(unit))) => format!("{number}{unit}"),
        _ => value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned),
    };
    let mut short: String = whole.chars().take(VALUE_WIDTH).collect();
    if short.len() < whole.len() {
        short.push_str("...");
    }
    printable(&short)
}

/// The pairs as `contrast` reads them. A side with no colour is a word that
/// `contrast` cannot compute, so that a pair is not lost on the way.
fn pair_lines(pairs: &[Resolved]) -> String {
    let side = |side: &Result<String, String>| -> String {
        side.as_deref().unwrap_or(UNCOMPUTED).to_owned()
    };
    let mut out = String::new();
    for pair in pairs {
        let _ = write!(
            out,
            "{} {} {}",
            side(&pair.foreground),
            side(&pair.background),
            printable(&pair.named.label)
        );
        let reasons = pair.reasons();
        if !reasons.is_empty() {
            let _ = write!(out, " ({})", reasons.join("; "));
        }
        out.push('\n');
    }
    out
}
