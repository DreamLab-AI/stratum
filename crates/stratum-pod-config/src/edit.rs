//! Change previews: comment-preserving edits, diffs and change lists.

use std::fmt;

use serde::ser::{Serialize, SerializeStruct, Serializer};
use toml_edit::{DocumentMut, Item, Table};

use crate::document::{analyse, parse_toml, ConfigDocument};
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
/// # Examples
///
/// ```
/// use stratum_pod_config::Change;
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
/// trailing comment on the same line) are kept. A field absent from the base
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
/// Returns [`PreviewError::Syntax`] if `base_text` is not valid TOML,
/// [`PreviewError::UnknownPath`] if a change names a path not in the schema,
/// [`PreviewError::DuplicatePath`] if two changes name the same path, and
/// [`PreviewError::NotEditable`] if the base holds a non-table where the
/// field's table belongs, or a table where the field's value belongs.
///
/// # Examples
///
/// ```
/// use stratum_pod_config::{preview, ApplyClass, Change, Value};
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
            *new.decor_mut() = old.decor().clone();
            *old = new;
        }
    }
    Ok(())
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
