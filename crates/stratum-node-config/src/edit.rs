//! Change previews: comment-preserving edits, diffs and change lists.

use std::fmt;

use serde::ser::{Serialize, SerializeStruct, Serializer};
use toml_edit::{DocumentMut, Item, Table};

use crate::document::{analyse, parse_toml, ConfigDocument, MAX_DOCUMENT_BYTES};
use crate::error::{PreviewError, ValidationError};
use crate::schema::{schema, ApplyClass, FieldDescriptor};
use crate::value::Value;

/// The text that stands in for a secret-reference value in change lists and
/// `Debug` output.
pub const REDACTED: &str = "<redacted>";

/// File name used in both headers of the unified diff.
const DIFF_FILE_NAME: &str = "stratum.toml";

/// Lines of unchanged context around each hunk of the unified diff.
const DIFF_CONTEXT_LINES: usize = 3;

/// A requested edit: set the field at `path` to `value`.
///
/// Deserialises from `{"path": "...", "value": ...}`, the shape of each entry
/// in the HTTP `changes` array. The path is checked by [`preview`], not here.
///
/// # Serialisation and redaction
///
/// `Serialize` writes the same shape back with the value **verbatim**, a
/// secret reference included, so a request round-trips unchanged. `Debug`
/// redacts the value of a secret-reference field to [`REDACTED`], so a
/// change can be logged with `{:?}`. Do not log or persist the serialised
/// form where secret references must not appear; build a [`FieldChange`]
/// list through [`preview`] instead, which is redacted. A reference names a
/// secret held by a custody service and is not the secret itself, but it
/// still tells a reader where to look, so it stays out of logs by default.
///
/// # Examples
///
/// ```
/// use stratum_node_config::Change;
///
/// let change = Change::new("limits.max_body_bytes", 65_536);
/// assert_eq!(change.path(), "limits.max_body_bytes");
/// ```
#[derive(Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Change {
    path: String,
    value: Value,
}

impl Change {
    /// Creates a change.
    pub fn new(path: impl Into<String>, value: impl Into<Value>) -> Self {
        Self {
            path: path.into(),
            value: value.into(),
        }
    }

    /// Returns the dotted path the change targets.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Returns the requested value.
    pub fn value(&self) -> &Value {
        &self.value
    }
}

/// Redacts the value when the path names a secret-reference field.
impl fmt::Debug for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secret = schema()
            .field(&self.path)
            .is_some_and(FieldDescriptor::is_secret_ref);
        let mut s = f.debug_struct("Change");
        s.field("path", &self.path);
        if secret {
            s.field("value", &REDACTED);
        } else {
            s.field("value", &self.value);
        }
        s.finish()
    }
}

/// One entry of a preview's change list: a field whose effective value the
/// edit changes.
///
/// For secret-reference fields both values are replaced by
/// `Value::String("<redacted>")` (see [`REDACTED`]) when the entry is built,
/// so the reference never enters the change list.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FieldChange {
    path: &'static str,
    apply_class: ApplyClass,
    old: Option<Value>,
    new: Value,
    redacted: bool,
}

impl FieldChange {
    fn new(field: &'static FieldDescriptor, old: Option<Value>, new: Value) -> Self {
        let redacted = field.is_secret_ref();
        let hide = |v: Value| if redacted { Value::from(REDACTED) } else { v };
        Self {
            path: field.path(),
            apply_class: field.apply_class(),
            old: old.map(hide),
            new: hide(new),
            redacted,
        }
    }

    /// Returns the dotted path of the changed field.
    pub fn path(&self) -> &'static str {
        self.path
    }

    /// Returns when this change takes effect.
    pub fn apply_class(&self) -> ApplyClass {
        self.apply_class
    }

    /// Returns the effective value before the edit (the default when the
    /// base omitted the field), or `None` when the base held a value of a
    /// type that has no [`Value`] shape, such as a float.
    pub fn old(&self) -> Option<&Value> {
        self.old.as_ref()
    }

    /// Returns the value after the edit.
    pub fn new_value(&self) -> &Value {
        &self.new
    }

    /// Returns `true` if the values were replaced by [`REDACTED`].
    pub fn is_redacted(&self) -> bool {
        self.redacted
    }
}

impl Serialize for FieldChange {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("FieldChange", 5)?;
        s.serialize_field("path", self.path)?;
        s.serialize_field("apply_class", &self.apply_class)?;
        s.serialize_field("old", &self.old)?;
        s.serialize_field("new", &self.new)?;
        s.serialize_field("redacted", &self.redacted)?;
        s.end()
    }
}

/// The result of [`preview`]: what an edit would do, computed without side
/// effects.
///
/// Serialises as `{"text", "diff", "changes", "strictest_apply_class",
/// "errors", "valid"}`.
///
/// # Serialisation and redaction
///
/// The serialised `text` and `diff` show secret-reference values exactly as
/// they appear in the TOML: the diff must be faithful (contract E1.3), and a
/// diff that hid lines would not be one. The serialised `changes` are
/// [`FieldChange`]s, redacted when built, and `errors` never contain a
/// secret-reference value. `Debug` shows only the change list, the strictest
/// class and the errors, never the text or diff, so `{:?}` is safe to log.
/// Send the serialised form only to a caller entitled to read the whole
/// configuration file, such as the administrator previewing an edit.
#[derive(Clone, PartialEq, Eq)]
pub struct Preview {
    text: String,
    diff: String,
    changes: Vec<FieldChange>,
    errors: Vec<ValidationError>,
    document: Option<ConfigDocument>,
}

impl Preview {
    /// Returns the edited TOML text. Outside the edited values it is
    /// byte-identical to the base, comments and blank lines included.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns a unified diff from the base text to [`Preview::text`], empty
    /// when nothing changed. Unlike the change list, the diff shows
    /// secret-reference values as they appear in the TOML.
    pub fn diff(&self) -> &str {
        &self.diff
    }

    /// Returns the changed fields in schema order. Requested changes that
    /// leave a field's effective value as it was are omitted.
    pub fn changes(&self) -> &[FieldChange] {
        &self.changes
    }

    /// Returns the most disruptive apply class among the changes, or `None`
    /// when there are none.
    pub fn strictest_apply_class(&self) -> Option<ApplyClass> {
        self.changes.iter().map(FieldChange::apply_class).max()
    }

    /// Returns every validation error in the edited document; empty when it
    /// is valid.
    pub fn errors(&self) -> &[ValidationError] {
        &self.errors
    }

    /// Returns `true` if the edited document passed validation.
    pub fn is_valid(&self) -> bool {
        self.document.is_some()
    }

    /// Returns the edited document when it is valid.
    pub fn document(&self) -> Option<&ConfigDocument> {
        self.document.as_ref()
    }

    /// Consumes the preview and returns the edited document when it is valid.
    pub fn into_document(self) -> Option<ConfigDocument> {
        self.document
    }
}

/// Shows the change list and errors; the text and diff are elided because
/// they may contain secret references.
impl fmt::Debug for Preview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Preview")
            .field("changes", &self.changes)
            .field("strictest_apply_class", &self.strictest_apply_class())
            .field("errors", &self.errors)
            .finish_non_exhaustive()
    }
}

impl Serialize for Preview {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("Preview", 6)?;
        s.serialize_field("text", &self.text)?;
        s.serialize_field("diff", &self.diff)?;
        s.serialize_field("changes", &self.changes)?;
        s.serialize_field("strictest_apply_class", &self.strictest_apply_class())?;
        s.serialize_field("errors", &self.errors)?;
        s.serialize_field("valid", &self.is_valid())?;
        s.end()
    }
}

/// Computes what applying `changes` to `base_text` would produce.
///
/// The function is pure: it reads only its arguments and returns the same
/// bytes for the same input. Changes are applied in schema order, whatever
/// order they are given in. Each edit replaces only the value: comments,
/// blank lines, key order and the decoration around the value (including a
/// trailing comment on the same line) are kept. Editing a list keeps the
/// comments inside it: elements present before and after keep their own
/// comments (the lines above them and a comment on their own line), a
/// removed (or replaced) element's comments go with it, new elements follow
/// the surrounding style, and comments on the `[` line or before the closing
/// `]` stay with the list. A field absent from the base
/// is appended to its table, and a missing table is appended to the
/// document. A change that leaves the field's effective value unchanged
/// (counting defaults) is dropped and does not touch the text.
///
/// The base need not be valid, only parseable, so a preview can repair an
/// invalid document. A change value of the wrong type for its field is
/// written as given and then reported in [`Preview::errors`].
///
/// # Errors
///
/// Returns [`PreviewError::TooLarge`] if `base_text`, or the text the
/// changes produce, is longer than [`MAX_DOCUMENT_BYTES`] (checked before
/// parsing the base and before diffing the result),
/// [`PreviewError::Syntax`] if `base_text` is not valid TOML,
/// [`PreviewError::UnknownPath`] if a change names a path not in the schema,
/// [`PreviewError::DuplicatePath`] if two changes name the same path, and
/// [`PreviewError::NotEditable`] if the base holds a non-table where the
/// field's table belongs, or a table where the field's value belongs.
///
/// # Examples
///
/// ```
/// use stratum_node_config::{preview, ApplyClass, Change, Value};
///
/// let base = "schema_version = 1\n\n[limits]\n# Per-request cap.\nmax_body_bytes = 262144\n";
/// let p = preview(base, &[
///     Change::new("limits.max_body_bytes", 65_536),
///     Change::new("node.name", "alpha"),
/// ])?;
/// assert!(p.is_valid());
/// assert!(p.text().contains("# Per-request cap.\nmax_body_bytes = 65536\n"));
/// assert_eq!(p.changes()[0].path(), "node.name"); // schema order
/// assert_eq!(p.changes()[1].old(), Some(&Value::Integer(262_144)));
/// assert_eq!(p.strictest_apply_class(), Some(ApplyClass::Restart));
/// assert!(p.diff().contains("-max_body_bytes = 262144\n+max_body_bytes = 65536\n"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn preview(base_text: &str, changes: &[Change]) -> Result<Preview, PreviewError> {
    let mut resolved: Vec<(usize, &'static FieldDescriptor, &Value)> =
        Vec::with_capacity(changes.len());
    for change in changes {
        let Some(index) = schema().index_of(&change.path) else {
            return Err(PreviewError::UnknownPath {
                path: change.path.clone(),
            });
        };
        if resolved.iter().any(|(i, _, _)| *i == index) {
            return Err(PreviewError::DuplicatePath {
                path: change.path.clone(),
            });
        }
        resolved.push((index, &schema().table()[index], &change.value));
    }
    resolved.sort_by_key(|(i, _, _)| *i);

    let too_large = PreviewError::TooLarge {
        limit: MAX_DOCUMENT_BYTES,
    };
    if base_text.len() > MAX_DOCUMENT_BYTES {
        return Err(too_large);
    }
    let mut doc = parse_toml(base_text).map_err(PreviewError::Syntax)?;
    let base = analyse(&doc);

    let mut list = Vec::new();
    for (index, field, value) in resolved {
        let old = base.values.get(index).cloned().flatten();
        if old.as_ref() == Some(value) {
            continue;
        }
        set_value(&mut doc, field, value)?;
        list.push(FieldChange::new(field, old, value.clone()));
    }

    let text = if list.is_empty() {
        base_text.to_owned()
    } else {
        doc.to_string()
    };
    if text.len() > MAX_DOCUMENT_BYTES {
        return Err(too_large);
    }
    let diff = unified_diff(base_text, &text);
    let (errors, document) = match parse_toml(&text) {
        Err(e) => (vec![e], None),
        Ok(edited) => match ConfigDocument::from_toml(text.clone(), &edited) {
            Ok(document) => (Vec::new(), Some(document)),
            Err(errors) => (errors.into_vec(), None),
        },
    };
    Ok(Preview {
        text,
        diff,
        changes: list,
        errors,
        document,
    })
}

/// Writes `value` into the document, keeping the old value's decoration.
fn set_value(
    doc: &mut DocumentMut,
    field: &'static FieldDescriptor,
    value: &Value,
) -> Result<(), PreviewError> {
    let section = field.section();
    if doc.get(section).is_none() {
        doc.insert(section, Item::Table(Table::new()));
    }
    let table = doc
        .get_mut(section)
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| PreviewError::NotEditable {
            path: section.to_owned(),
        })?;
    let mut new = value.to_toml();
    match table.get_mut(field.key()) {
        None => {
            table.insert(field.key(), Item::Value(new));
        }
        Some(item) => {
            let old = item
                .as_value_mut()
                .ok_or_else(|| PreviewError::NotEditable {
                    path: field.path().to_owned(),
                })?;
            match (old, value) {
                (toml_edit::Value::Array(array), Value::StringList(list)) => {
                    edit_array(array, list);
                }
                (old, _) => {
                    *new.decor_mut() = old.decor().clone();
                    *old = new;
                }
            }
        }
    }
    Ok(())
}

/// Rewrites `array` in place to hold `list`, keeping its comments.
///
/// Elements are matched by value with a sequence diff. Policy:
///
/// - an element present before and after keeps its own comments: the lines
///   written above it and a comment on its own line after it;
/// - a removed element takes its comments with it, and replacing an element
///   counts as removing it and inserting another;
/// - a new element takes the surrounding style: in a multiline array, a new
///   line at the indentation of the existing elements; in a single-line array,
///   one space after the comma; never a neighbour's comment;
/// - the array's own decoration belongs to the array and is kept: the text
///   around the brackets, a comment on the `[` line, any comment before the
///   closing `]` and the trailing comma. Clearing the array collapses
///   whitespace-only space inside the brackets to `[]` and drops the trailing
///   comma, but keeps a comment.
///
/// `toml_edit` stores the text between two elements as the *next* element's
/// prefix, so a comment on element `i`'s line sits in element `i + 1`'s
/// prefix (or, after the last element, in the array's trailing text, or in
/// the last element's suffix when there is no trailing comma). Each
/// element's decoration is therefore re-split into a *head* (the lines above
/// it, ending in its indentation) and a *tail* (the rest of its own line,
/// up to and including the newline), and the prefixes are rebuilt from the
/// new neighbours.
fn edit_array(array: &mut toml_edit::Array, list: &[String]) {
    let old: Vec<toml_edit::Value> = array.iter().cloned().collect();
    let old_keys: Vec<Option<&str>> = old.iter().map(toml_edit::Value::as_str).collect();
    let new_keys: Vec<Option<&str>> = list.iter().map(|s| Some(s.as_str())).collect();
    let mut source: Vec<Option<usize>> = vec![None; list.len()];
    for op in similar::capture_diff_slices(similar::Algorithm::Myers, &old_keys, &new_keys) {
        if let similar::DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = op
        {
            for k in 0..len {
                source[new_index + k] = Some(old_index + k);
            }
        }
    }

    let trailing = raw(Some(array.trailing())).to_owned();
    let trailing_comma = array.trailing_comma();
    let multiline =
        old.iter().any(|v| raw(v.decor().prefix()).contains('\n')) || trailing.contains('\n');
    let indent = element_indent(&old, &trailing);

    // Split the old decoration into the `[` line, per-element heads, tails
    // and suffixes, and what follows the last element's line.
    let mut opening = String::new();
    let mut heads = Vec::with_capacity(old.len());
    let mut tails = vec![String::new(); old.len()];
    let mut suffixes: Vec<String> = old
        .iter()
        .map(|v| raw(v.decor().suffix()).to_owned())
        .collect();
    for (i, v) in old.iter().enumerate() {
        let (line_end, head) = split_first_line(raw(v.decor().prefix()));
        if i == 0 {
            line_end.clone_into(&mut opening);
        } else {
            line_end.clone_into(&mut tails[i - 1]);
        }
        heads.push(head.to_owned());
    }
    let after_last = match (old.len().checked_sub(1), trailing_comma) {
        (None, _) => {
            let (line_end, rest) = split_first_line(&trailing);
            line_end.clone_into(&mut opening);
            rest.to_owned()
        }
        (Some(end), true) => {
            let (line_end, rest) = split_first_line(&trailing);
            line_end.clone_into(&mut tails[end]);
            rest.to_owned()
        }
        (Some(end), false) => {
            // Without a trailing comma, the text up to `]` is the last
            // element's suffix.
            let suffix = std::mem::take(&mut suffixes[end]);
            let (line_end, rest) = split_first_line(&suffix);
            line_end.clone_into(&mut tails[end]);
            rest.to_owned()
        }
    };

    array.clear();
    let mut previous_tail = opening.clone();
    for (j, s) in list.iter().enumerate() {
        let position_head = if j == 0 { "" } else { " " };
        let (mut element, head, tail) = if let Some(i) = source[j] {
            let mut v = old[i].clone();
            v.decor_mut().set_suffix(suffixes[i].as_str());
            let head = if !multiline && is_blank(&heads[i]) {
                position_head.to_owned()
            } else {
                heads[i].clone()
            };
            (v, head, tails[i].clone())
        } else {
            let mut v = toml_edit::Value::from(s.as_str());
            v.decor_mut().set_suffix("");
            if multiline {
                (v, indent.clone(), "\n".to_owned())
            } else {
                (v, position_head.to_owned(), String::new())
            }
        };
        element
            .decor_mut()
            .set_prefix(format!("{previous_tail}{head}"));
        array.push_formatted(element);
        previous_tail = tail;
    }

    if list.is_empty() {
        array.set_trailing_comma(false);
        let inside = format!("{opening}{after_last}");
        array.set_trailing(if is_blank(&inside) {
            String::new()
        } else {
            inside
        });
    } else if trailing_comma {
        array.set_trailing(format!("{previous_tail}{after_last}"));
    } else if let Some(last) = array.iter_mut().last() {
        let own = raw(last.decor().suffix()).to_owned();
        last.decor_mut()
            .set_suffix(format!("{own}{previous_tail}{after_last}"));
    }
}

/// Splits `s` after its first newline: the end of the current line
/// (including the newline) and the rest. Without a newline the whole of `s`
/// is the rest.
fn split_first_line(s: &str) -> (&str, &str) {
    match s.find('\n') {
        Some(i) => s.split_at(i + 1),
        None => ("", s),
    }
}

/// The text of a parsed decoration, or `""` when it is unset.
fn raw(s: Option<&toml_edit::RawString>) -> &str {
    s.and_then(toml_edit::RawString::as_str).unwrap_or_default()
}

fn is_blank(s: &str) -> bool {
    s.chars().all(char::is_whitespace)
}

/// The indentation of the existing elements of a multiline array: the text
/// after the last newline of the first element prefix that has one, else the
/// indentation of the first line inside the trailing space, else four spaces.
fn element_indent(old: &[toml_edit::Value], trailing: &str) -> String {
    let after_newline = |p: &str| p.rfind('\n').map(|i| p[i + 1..].to_owned());
    old.iter()
        .find_map(|v| after_newline(raw(v.decor().prefix())))
        .or_else(|| {
            trailing.split('\n').nth(1).map(|line| {
                line.chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .collect()
            })
        })
        .unwrap_or_else(|| "    ".to_owned())
}

fn unified_diff(old: &str, new: &str) -> String {
    if old == new {
        return String::new();
    }
    similar::TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(DIFF_CONTEXT_LINES)
        .header(DIFF_FILE_NAME, DIFF_FILE_NAME)
        .to_string()
}
