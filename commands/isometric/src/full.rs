//! The full form: the model the FossFLOW library validates when it loads a
//! diagram.
//!
//! Written from the schema definitions of that library (`src/schemas/` of
//! `packages/fossflow-lib` at the commit `NOTICE` names): the same fields,
//! types, limits and cross-references, and the same order of work. First
//! the shape of every value; then, unless a value had the wrong type, was
//! missing, or was a word outside a fixed list, the references between
//! values. A key the schema does not know is dropped by the editor without
//! a word and is reported here as a warning.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use crate::{
    check::{kind, utf16_len, Counts, Findings, Path},
    report::escape,
};

const NAME_MAX: usize = 100;
const DESCRIPTION_MAX: usize = 1000;
const VERSION_MAX: usize = 10;
const COLOUR_VALUE_MAX: usize = 7;
const LABELS_MAX: usize = 256;
const STYLES: [&str; 3] = ["SOLID", "DOTTED", "DASHED"];
const LINE_TYPES: [&str; 3] = ["SINGLE", "DOUBLE", "DOUBLE_WITH_CIRCLE"];
const LABEL_LINES: [&str; 2] = ["1", "2"];
const ORIENTATIONS: [&str; 2] = ["X", "Y"];

/// Keys the schema does not hold and that the library or the application
/// around it reads beside the model.
const TOP_EXTRA: [&str; 3] = ["fitToView", "fitToScreen", "view"];

type Object = Map<String, Value>;

// ---- shape ---------------------------------------------------------------

fn object<'a>(value: Option<&'a Value>, path: &Path, f: &mut Findings) -> Option<&'a Object> {
    match value {
        Some(Value::Object(map)) => Some(map),
        Some(other) => {
            f.fatal(
                "invalid_type",
                path,
                format!("expected object, found {}", kind(other)),
            );
            None
        }
        None => {
            f.fatal("invalid_type", path, "required, and missing".to_owned());
            None
        }
    }
}

fn array<'a>(map: &'a Object, key: &str, path: &Path, f: &mut Findings) -> Option<&'a Vec<Value>> {
    let path = path.key(key);
    match map.get(key) {
        Some(Value::Array(list)) => Some(list),
        Some(other) => {
            f.fatal(
                "invalid_type",
                &path,
                format!("expected array, found {}", kind(other)),
            );
            None
        }
        None => {
            f.fatal("invalid_type", &path, "required, and missing".to_owned());
            None
        }
    }
}

fn optional_array<'a>(
    map: &'a Object,
    key: &str,
    path: &Path,
    f: &mut Findings,
) -> Option<&'a Vec<Value>> {
    if map.contains_key(key) {
        array(map, key, path, f)
    } else {
        None
    }
}

/// Whether a key must be there.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Need {
    Required,
    Optional,
}

fn string<'a>(
    map: &'a Object,
    key: &str,
    need: Need,
    max: Option<usize>,
    path: &Path,
    f: &mut Findings,
) -> Option<&'a str> {
    let path = path.key(key);
    match map.get(key) {
        Some(Value::String(text)) => {
            if let Some(max) = max {
                let len = utf16_len(text);
                if len > max {
                    f.error(
                        "too_big",
                        &path,
                        format!("{len} UTF-16 code units, and at most {max} are allowed"),
                    );
                }
            }
            Some(text)
        }
        Some(other) => {
            f.fatal(
                "invalid_type",
                &path,
                format!("expected string, found {}", kind(other)),
            );
            None
        }
        None => {
            if need == Need::Required {
                f.fatal("invalid_type", &path, "required, and missing".to_owned());
            }
            None
        }
    }
}

fn number(
    map: &Object,
    key: &str,
    need: Need,
    range: Option<(f64, f64)>,
    path: &Path,
    f: &mut Findings,
) -> Option<f64> {
    let path = path.key(key);
    match map.get(key) {
        Some(Value::Number(n)) => {
            let n = n.as_f64()?;
            if let Some((low, high)) = range {
                if n < low {
                    f.error("too_small", &path, format!("less than {low}"));
                }
                if n > high {
                    f.error("too_big", &path, format!("more than {high}"));
                }
            }
            Some(n)
        }
        Some(other) => {
            f.fatal(
                "invalid_type",
                &path,
                format!("expected number, found {}", kind(other)),
            );
            None
        }
        None => {
            if need == Need::Required {
                f.fatal("invalid_type", &path, "required, and missing".to_owned());
            }
            None
        }
    }
}

fn optional_bool(map: &Object, key: &str, path: &Path, f: &mut Findings) {
    match map.get(key) {
        None | Some(Value::Bool(_)) => {}
        Some(other) => f.fatal(
            "invalid_type",
            &path.key(key),
            format!("expected boolean, found {}", kind(other)),
        ),
    }
}

/// An optional word from a fixed list. `code` is the schema library's name
/// for the failure: a list written as an enumeration and one written as a
/// union of literals fail under different names.
fn optional_word(
    map: &Object,
    key: &str,
    words: &[&str],
    code: &'static str,
    path: &Path,
    f: &mut Findings,
) {
    let path = path.key(key);
    match map.get(key) {
        None => {}
        Some(Value::String(word)) if words.contains(&word.as_str()) => {}
        Some(Value::String(_)) => f.fatal(code, &path, format!("not one of {}", words.join(", "))),
        Some(other) if code == "invalid_enum_value" => f.fatal(
            "invalid_type",
            &path,
            format!("expected string, found {}", kind(other)),
        ),
        Some(other) => f.fatal(
            code,
            &path,
            format!(
                "expected one of {}, found {}",
                words.join(", "),
                kind(other)
            ),
        ),
    }
}

/// A pair of grid coordinates. Returns them when both are numbers.
fn coords(value: Option<&Value>, path: &Path, f: &mut Findings) -> Option<(f64, f64)> {
    let map = object(value, path, f)?;
    let x = number(map, "x", Need::Required, None, path, f);
    let y = number(map, "y", Need::Required, None, path, f);
    unknown_keys(map, &["x", "y"], path, f);
    Some((x?, y?))
}

fn unknown_keys(map: &Object, known: &[&str], path: &Path, f: &mut Findings) {
    for key in map.keys() {
        if !known.contains(&key.as_str()) {
            f.warn(
                "unknown_key",
                &path.key(key),
                "the schema has no such key here, and the editor drops it".to_owned(),
            );
        }
    }
}

/// The date and time form the schema library accepts for `lastUpdated`:
/// `YYYY-MM-DDTHH:MM`, optional `:SS` and fraction, and a final `Z`; the
/// day must exist in the month, leap years counted.
fn is_datetime(text: &str) -> bool {
    let bytes = text.as_bytes();
    let digits = |from: usize, len: usize| -> Option<u32> {
        let part = bytes.get(from..from + len)?;
        if !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(part).ok()?.parse().ok()
    };
    let at = |i: usize| bytes.get(i).copied();
    let (Some(year), Some(month), Some(day)) = (digits(0, 4), digits(5, 2), digits(8, 2)) else {
        return false;
    };
    if at(4) != Some(b'-') || at(7) != Some(b'-') || at(10) != Some(b'T') {
        return false;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    if day < 1 || day > days {
        return false;
    }
    let (Some(hour), Some(minute)) = (digits(11, 2), digits(14, 2)) else {
        return false;
    };
    if at(13) != Some(b':') || hour > 23 || minute > 59 {
        return false;
    }
    let mut i = 16;
    if at(i) == Some(b':') {
        match digits(i + 1, 2) {
            Some(second) if second <= 59 => i += 3,
            _ => return false,
        }
        if at(i) == Some(b'.') {
            let start = i + 1;
            i = start;
            while at(i).is_some_and(|b| b.is_ascii_digit()) {
                i += 1;
            }
            if i == start {
                return false;
            }
        }
    }
    at(i) == Some(b'Z') && i + 1 == bytes.len()
}

fn icon(value: &Value, path: &Path, f: &mut Findings) {
    let Some(map) = object(Some(value), path, f) else {
        return;
    };
    string(map, "id", Need::Required, None, path, f);
    string(map, "name", Need::Required, Some(NAME_MAX), path, f);
    string(map, "url", Need::Required, None, path, f);
    string(map, "collection", Need::Optional, Some(NAME_MAX), path, f);
    optional_bool(map, "isIsometric", path, f);
    number(map, "scale", Need::Optional, Some((0.1, 3.0)), path, f);
    unknown_keys(
        map,
        &["id", "name", "url", "collection", "isIsometric", "scale"],
        path,
        f,
    );
}

fn colour(value: &Value, path: &Path, f: &mut Findings) {
    let Some(map) = object(Some(value), path, f) else {
        return;
    };
    string(map, "id", Need::Required, None, path, f);
    string(
        map,
        "value",
        Need::Required,
        Some(COLOUR_VALUE_MAX),
        path,
        f,
    );
    unknown_keys(map, &["id", "value"], path, f);
}

fn model_item(value: &Value, path: &Path, f: &mut Findings) {
    let Some(map) = object(Some(value), path, f) else {
        return;
    };
    string(map, "id", Need::Required, None, path, f);
    string(map, "name", Need::Required, Some(NAME_MAX), path, f);
    string(
        map,
        "description",
        Need::Optional,
        Some(DESCRIPTION_MAX),
        path,
        f,
    );
    string(map, "icon", Need::Optional, None, path, f);
    unknown_keys(map, &["id", "name", "description", "icon"], path, f);
}

fn view_item(value: &Value, path: &Path, f: &mut Findings) {
    let Some(map) = object(Some(value), path, f) else {
        return;
    };
    string(map, "id", Need::Required, None, path, f);
    coords(map.get("tile"), &path.key("tile"), f);
    number(map, "labelHeight", Need::Optional, None, path, f);
    unknown_keys(map, &["id", "tile", "labelHeight"], path, f);
}

fn rectangle(value: &Value, path: &Path, f: &mut Findings) {
    let Some(map) = object(Some(value), path, f) else {
        return;
    };
    string(map, "id", Need::Required, None, path, f);
    string(map, "color", Need::Optional, None, path, f);
    string(map, "customColor", Need::Optional, None, path, f);
    coords(map.get("from"), &path.key("from"), f);
    coords(map.get("to"), &path.key("to"), f);
    unknown_keys(map, &["id", "color", "customColor", "from", "to"], path, f);
}

fn text_box(value: &Value, path: &Path, f: &mut Findings) {
    let Some(map) = object(Some(value), path, f) else {
        return;
    };
    string(map, "id", Need::Required, None, path, f);
    coords(map.get("tile"), &path.key("tile"), f);
    string(map, "content", Need::Required, Some(NAME_MAX), path, f);
    number(map, "fontSize", Need::Optional, None, path, f);
    optional_word(map, "orientation", &ORIENTATIONS, "invalid_union", path, f);
    unknown_keys(
        map,
        &["id", "tile", "content", "fontSize", "orientation"],
        path,
        f,
    );
}

fn label(value: &Value, path: &Path, f: &mut Findings) {
    let Some(map) = object(Some(value), path, f) else {
        return;
    };
    string(map, "id", Need::Required, None, path, f);
    string(map, "text", Need::Required, Some(DESCRIPTION_MAX), path, f);
    number(map, "position", Need::Required, Some((0.0, 100.0)), path, f);
    number(map, "height", Need::Optional, None, path, f);
    optional_word(map, "line", &LABEL_LINES, "invalid_enum_value", path, f);
    optional_bool(map, "showLine", path, f);
    unknown_keys(
        map,
        &["id", "text", "position", "height", "line", "showLine"],
        path,
        f,
    );
}

fn anchor(value: &Value, path: &Path, f: &mut Findings) {
    let Some(map) = object(Some(value), path, f) else {
        return;
    };
    string(map, "id", Need::Required, None, path, f);
    let ref_path = path.key("ref");
    if let Some(target) = object(map.get("ref"), &ref_path, f) {
        string(target, "item", Need::Optional, None, &ref_path, f);
        string(target, "anchor", Need::Optional, None, &ref_path, f);
        if target.contains_key("tile") {
            coords(target.get("tile"), &ref_path.key("tile"), f);
        }
        unknown_keys(target, &["item", "anchor", "tile"], &ref_path, f);
    }
    unknown_keys(map, &["id", "ref"], path, f);
}

fn connector(value: &Value, path: &Path, f: &mut Findings) {
    let Some(map) = object(Some(value), path, f) else {
        return;
    };
    string(map, "id", Need::Required, None, path, f);
    for key in ["description", "startLabel", "endLabel"] {
        string(map, key, Need::Optional, Some(DESCRIPTION_MAX), path, f);
    }
    for key in [
        "startLabelHeight",
        "centerLabelHeight",
        "endLabelHeight",
        "width",
    ] {
        number(map, key, Need::Optional, None, path, f);
    }
    if let Some(labels) = optional_array(map, "labels", path, f) {
        let labels_path = path.key("labels");
        if labels.len() > LABELS_MAX {
            f.error(
                "too_big",
                &labels_path,
                format!(
                    "{} labels, and at most {LABELS_MAX} are allowed",
                    labels.len()
                ),
            );
        }
        for (i, one) in labels.iter().enumerate() {
            label(one, &labels_path.index(i), f);
        }
    }
    string(map, "color", Need::Optional, None, path, f);
    string(map, "customColor", Need::Optional, None, path, f);
    optional_word(map, "style", &STYLES, "invalid_enum_value", path, f);
    optional_word(map, "lineType", &LINE_TYPES, "invalid_enum_value", path, f);
    optional_bool(map, "showArrow", path, f);
    if let Some(anchors) = array(map, "anchors", path, f) {
        let anchors_path = path.key("anchors");
        for (i, one) in anchors.iter().enumerate() {
            anchor(one, &anchors_path.index(i), f);
        }
    }
    unknown_keys(
        map,
        &[
            "id",
            "description",
            "startLabel",
            "endLabel",
            "startLabelHeight",
            "centerLabelHeight",
            "endLabelHeight",
            "labels",
            "color",
            "customColor",
            "width",
            "style",
            "lineType",
            "showArrow",
            "anchors",
        ],
        path,
        f,
    );
}

fn view(value: &Value, path: &Path, f: &mut Findings) {
    let Some(map) = object(Some(value), path, f) else {
        return;
    };
    string(map, "id", Need::Required, None, path, f);
    if let Some(stamp) = string(map, "lastUpdated", Need::Optional, None, path, f) {
        if !is_datetime(stamp) {
            f.error(
                "invalid_string",
                &path.key("lastUpdated"),
                "not a date and time of the form 2026-01-31T09:30:00Z".to_owned(),
            );
        }
    }
    string(map, "name", Need::Required, Some(NAME_MAX), path, f);
    string(
        map,
        "description",
        Need::Optional,
        Some(DESCRIPTION_MAX),
        path,
        f,
    );
    if let Some(items) = array(map, "items", path, f) {
        for (i, one) in items.iter().enumerate() {
            view_item(one, &path.key("items").index(i), f);
        }
    }
    type Part = fn(&Value, &Path, &mut Findings);
    let parts: [(&str, Part); 3] = [
        ("rectangles", rectangle),
        ("connectors", connector),
        ("textBoxes", text_box),
    ];
    for (key, part) in parts {
        if let Some(list) = optional_array(map, key, path, f) {
            for (i, one) in list.iter().enumerate() {
                part(one, &path.key(key).index(i), f);
            }
        }
    }
    unknown_keys(
        map,
        &[
            "id",
            "lastUpdated",
            "name",
            "description",
            "items",
            "rectangles",
            "connectors",
            "textBoxes",
        ],
        path,
        f,
    );
}

// ---- references ----------------------------------------------------------

fn text<'a>(map: &'a Object, key: &str) -> Option<&'a str> {
    map.get(key).and_then(Value::as_str)
}

/// A reference the editor follows: present and not the empty string.
fn reference<'a>(map: &'a Object, key: &str) -> Option<&'a str> {
    text(map, key).filter(|id| !id.is_empty())
}

fn objects<'a>(map: &'a Object, key: &str) -> impl Iterator<Item = (usize, &'a Object)> {
    map.get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(i, v)| v.as_object().map(|o| (i, o)))
}

fn ids<'a>(map: &'a Object, key: &str) -> HashSet<&'a str> {
    objects(map, key)
        .filter_map(|(_, o)| text(o, "id"))
        .collect()
}

/// The cross-references, in the order the library checks them. Only called
/// when every value has its type.
fn references(root: &Object, f: &mut Findings) {
    let top = Path::default();
    let icons = ids(root, "icons");
    let colours = ids(root, "colors");
    let items = ids(root, "items");

    for (i, item) in objects(root, "items") {
        if let Some(icon) = reference(item, "icon") {
            if !icons.contains(icon) {
                f.error(
                    "INVALID_MODEL_TO_ICON_REF",
                    &top.key("items").index(i).key("icon"),
                    format!("no icon with the id \"{}\" is in `icons`", escape(icon)),
                );
            }
        }
    }

    for (v, view) in objects(root, "views") {
        let view_path = top.key("views").index(v);
        let placed = ids(view, "items");
        let anchors: HashSet<&str> = objects(view, "connectors")
            .flat_map(|(_, c)| objects(c, "anchors"))
            .filter_map(|(_, a)| text(a, "id"))
            .collect();

        for (c, connector) in objects(view, "connectors") {
            let path = view_path.key("connectors").index(c);
            if let Some(colour) = reference(connector, "color") {
                if !colours.contains(colour) {
                    f.error(
                        "INVALID_CONNECTOR_COLOR_REF",
                        &path.key("color"),
                        format!(
                            "no colour with the id \"{}\" is in `colors`",
                            escape(colour)
                        ),
                    );
                }
            }
            let count = objects(connector, "anchors").count();
            if count < 2 {
                f.error(
                    "CONNECTOR_TOO_FEW_ANCHORS",
                    &path.key("anchors"),
                    format!("{count} anchors, and a connector needs a first and a last"),
                );
            }
            for (a, anchor) in objects(connector, "anchors") {
                let ref_path = path.key("anchors").index(a).key("ref");
                let Some(target) = anchor.get("ref").and_then(Value::as_object) else {
                    continue;
                };
                let named = ["item", "anchor", "tile"]
                    .iter()
                    .filter(|key| target.contains_key(**key))
                    .count();
                if named != 1 {
                    f.error(
                        "INVALID_ANCHOR_REF",
                        &ref_path,
                        format!("names {named} of `item`, `anchor` and `tile`, and must name exactly one"),
                    );
                }
                if let Some(item) = reference(target, "item") {
                    if !placed.contains(item) {
                        f.error(
                            "INVALID_ANCHOR_TO_VIEW_ITEM_REF",
                            &ref_path.key("item"),
                            format!(
                                "no item with the id \"{}\" is placed in this view",
                                escape(item)
                            ),
                        );
                    }
                }
                if let Some(other) = reference(target, "anchor") {
                    if !anchors.contains(other) {
                        f.error(
                            "INVALID_ANCHOR_TO_ANCHOR_REF",
                            &ref_path.key("anchor"),
                            format!(
                                "no anchor with the id \"{}\" is in this view",
                                escape(other)
                            ),
                        );
                    }
                }
            }
        }

        for (r, rectangle) in objects(view, "rectangles") {
            if let Some(colour) = reference(rectangle, "color") {
                if !colours.contains(colour) {
                    f.error(
                        "INVALID_RECTANGLE_COLOR_REF",
                        &view_path.key("rectangles").index(r).key("color"),
                        format!(
                            "no colour with the id \"{}\" is in `colors`",
                            escape(colour)
                        ),
                    );
                }
            }
        }

        for (i, item) in objects(view, "items") {
            if let Some(id) = text(item, "id") {
                if !items.contains(id) {
                    f.error(
                        "INVALID_VIEW_ITEM_TO_MODEL_ITEM_REF",
                        &view_path.key("items").index(i).key("id"),
                        format!(
                            "no item with the id \"{}\" is in the top-level `items`",
                            escape(id)
                        ),
                    );
                }
            }
        }
    }
}

// ---- warnings ------------------------------------------------------------

fn duplicates(map: &Object, key: &str, path: &Path, f: &mut Findings) {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for (i, one) in objects(map, key) {
        let Some(id) = text(one, "id") else { continue };
        if let Some(first) = seen.get(id) {
            f.warn(
                "duplicate_id",
                &path.key(key).index(i).key("id"),
                format!(
                    "\"{}\" is also the id at index {first}; the editor finds the first only",
                    escape(id)
                ),
            );
        } else {
            seen.insert(id, i);
        }
    }
}

/// Things the schema accepts that a reader of the picture would not want.
/// Only called when every value has its type.
fn advice(root: &Object, f: &mut Findings) {
    let top = Path::default();
    for key in ["icons", "colors", "items", "views"] {
        duplicates(root, key, &top, f);
    }

    let views: Vec<(usize, &Object)> = objects(root, "views").collect();
    if views.is_empty() {
        f.warn(
            "no_view",
            &top.key("views"),
            "no view: the editor opens an empty canvas, whatever `items` holds".to_owned(),
        );
        return;
    }

    let mut placed_anywhere: HashSet<&str> = HashSet::new();
    for (v, view) in &views {
        let view_path = top.key("views").index(*v);
        for key in ["items", "rectangles", "connectors", "textBoxes"] {
            duplicates(view, key, &view_path, f);
        }
        let mut tiles: HashMap<(u64, u64), usize> = HashMap::new();
        for (i, item) in objects(view, "items") {
            if let Some(id) = text(item, "id") {
                placed_anywhere.insert(id);
            }
            let tile = item.get("tile").and_then(Value::as_object);
            let at = |key: &str| tile.and_then(|t| t.get(key)).and_then(Value::as_f64);
            if let (Some(x), Some(y)) = (at("x"), at("y")) {
                // Adding zero makes the two zeros one.
                let spot = ((x + 0.0).to_bits(), (y + 0.0).to_bits());
                if let Some(first) = tiles.get(&spot) {
                    f.warn(
                        "shared_tile",
                        &view_path.key("items").index(i).key("tile"),
                        format!("the same tile as the item at index {first} of this view"),
                    );
                } else {
                    tiles.insert(spot, i);
                }
            }
        }
    }
    for (i, item) in objects(root, "items") {
        if let Some(id) = text(item, "id") {
            if !placed_anywhere.contains(id) {
                f.warn(
                    "unplaced_item",
                    &top.key("items").index(i),
                    format!(
                        "\"{}\" is placed in no view, so it is not drawn",
                        escape(id)
                    ),
                );
            }
        }
    }
}

// ---- the whole file ------------------------------------------------------

pub fn check(root: &Value, f: &mut Findings) -> Counts {
    let top = Path::default();
    let Some(map) = object(Some(root), &top, f) else {
        return Counts::default();
    };

    string(map, "version", Need::Optional, Some(VERSION_MAX), &top, f);
    string(map, "title", Need::Required, Some(NAME_MAX), &top, f);
    string(
        map,
        "description",
        Need::Optional,
        Some(DESCRIPTION_MAX),
        &top,
        f,
    );
    type Part = fn(&Value, &Path, &mut Findings);
    let parts: [(&str, Part); 4] = [
        ("items", model_item),
        ("views", view),
        ("icons", icon),
        ("colors", colour),
    ];
    for (key, part) in parts {
        if let Some(list) = array(map, key, &top, f) {
            for (i, one) in list.iter().enumerate() {
                part(one, &top.key(key).index(i), f);
            }
        }
    }
    let mut known = vec![
        "version",
        "title",
        "description",
        "items",
        "views",
        "icons",
        "colors",
    ];
    known.extend(TOP_EXTRA);
    unknown_keys(map, &known, &top, f);

    if !f.aborted {
        references(map, f);
        advice(map, f);
    }

    Counts {
        items: objects(map, "items").count(),
        views: objects(map, "views").count(),
        connectors: objects(map, "views")
            .map(|(_, view)| objects(view, "connectors").count())
            .sum(),
    }
}

#[cfg(test)]
mod tests {
    use super::is_datetime;

    #[test]
    fn datetime_forms() {
        for good in [
            "2026-01-31T09:30:00Z",
            "2026-01-31T09:30Z",
            "2024-02-29T23:59:59.123456Z",
            "2000-02-29T00:00:00Z",
        ] {
            assert!(is_datetime(good), "{good}");
        }
        for bad in [
            "2026-01-31T09:30:00",
            "2026-01-31T09:30:00+01:00",
            "2026-02-29T09:30:00Z",
            "1900-02-29T09:30:00Z",
            "2026-13-01T09:30:00Z",
            "2026-04-31T09:30:00Z",
            "2026-01-31T24:00:00Z",
            "2026-01-31T09:60:00Z",
            "2026-01-31T09:30:60Z",
            "2026-01-31T09:30:00.Z",
            "2026-01-31 09:30:00Z",
            "2026-01-31T09:30:00Z\n",
            "2026-01-31",
            "",
        ] {
            assert!(!is_datetime(bad), "{bad}");
        }
    }
}
