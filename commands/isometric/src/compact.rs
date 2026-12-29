//! The compact form: a title, a list of items and, for each view, where
//! the items stand and which are joined.
//!
//! The FossFLOW library has no schema for this form. When a file's `_.f`
//! is `"compact"` it builds a full model from it and validates that
//! (`transformFromCompactFormat` in `src/utils/exportOptions.ts` of
//! `packages/fossflow-lib`, at the commit `NOTICE` names). The rules below
//! say directly what a file must be for that model to pass, and are a
//! little stricter where the library accepts a value by accident of
//! JavaScript: `README.md` lists where.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::{
    check::{kind, utf16_len, Counts, Findings, Path, GENERIC_ICONS, VENDOR_PREFIXES},
    report::escape,
};

const NAME_MAX: usize = 100;
const DESCRIPTION_MAX: usize = 1000;

fn wrong(f: &mut Findings, path: &Path, expected: &str, found: Option<&Value>) {
    let found = found.map_or("nothing", kind);
    f.fatal(
        "compact_type",
        path,
        format!("expected {expected}, found {found}"),
    );
}

fn limited(f: &mut Findings, path: &Path, text: &str, max: usize) {
    let len = utf16_len(text);
    if len > max {
        f.error(
            "too_big",
            path,
            format!("{len} UTF-16 code units, and at most {max} are allowed"),
        );
    }
}

/// An index into the items: a whole number from 0 to one less than their
/// count.
fn index(value: Option<&Value>, count: usize) -> Option<usize> {
    let n = value?.as_f64()?;
    if n.fract() != 0.0 || n < 0.0 || n >= count as f64 {
        return None;
    }
    Some(n as usize)
}

fn known_icon(id: &str) -> bool {
    let bare = id.strip_prefix('_').unwrap_or(id);
    GENERIC_ICONS.contains(&id)
        || VENDOR_PREFIXES
            .iter()
            .any(|prefix| bare.starts_with(prefix))
}

pub fn check(root: &Value, f: &mut Findings) -> Counts {
    let top = Path::default();
    let mut counts = Counts::default();
    // `_.f` was read to get here, so the root is an object.
    let Some(map) = root.as_object() else {
        return counts;
    };

    match map.get("t") {
        Some(Value::String(title)) => limited(f, &top.key("t"), title, NAME_MAX),
        other => wrong(f, &top.key("t"), "the title as a string", other),
    }

    if let Some(version) = map.get("_").and_then(|meta| meta.get("v")) {
        if version.as_str() != Some("1.0") {
            f.warn(
                "compact_version",
                &top.key("_").key("v"),
                "the library writes \"1.0\" here and does not read it".to_owned(),
            );
        }
    }

    let item_count = match map.get("i") {
        Some(Value::Array(items)) => {
            for (i, item) in items.iter().enumerate() {
                let path = top.key("i").index(i);
                let Value::Array(fields) = item else {
                    wrong(
                        f,
                        &path,
                        "an array of name, icon and description",
                        Some(item),
                    );
                    continue;
                };
                match fields.first() {
                    Some(Value::String(name)) => limited(f, &path.index(0), name, NAME_MAX),
                    other => wrong(f, &path.index(0), "the name as a string", other),
                }
                match fields.get(1) {
                    None => {}
                    Some(Value::String(icon)) => {
                        if !icon.is_empty() && !known_icon(icon) {
                            f.warn(
                                "unknown_icon",
                                &path.index(1),
                                format!(
                                    "\"{}\" is not an id of the Isoflow collection and has no prefix of the other four; the library gives an id it does not know an empty picture",
                                    escape(icon)
                                ),
                            );
                        }
                    }
                    other => wrong(f, &path.index(1), "the icon id as a string", other),
                }
                match fields.get(2) {
                    None => {}
                    Some(Value::String(description)) => {
                        limited(f, &path.index(2), description, DESCRIPTION_MAX);
                    }
                    other => wrong(f, &path.index(2), "the description as a string", other),
                }
                if fields.len() > 3 {
                    f.warn(
                        "unknown_key",
                        &path.index(3),
                        "the library reads three values of an item and no more".to_owned(),
                    );
                }
            }
            items.len()
        }
        other => {
            wrong(f, &top.key("i"), "the items as an array", other);
            0
        }
    };
    counts.items = item_count;

    let mut placed_anywhere: HashSet<usize> = HashSet::new();
    match map.get("v") {
        Some(Value::Array(views)) => {
            counts.views = views.len();
            if views.is_empty() {
                f.warn(
                    "no_view",
                    &top.key("v"),
                    "no view: the editor opens an empty canvas, whatever `i` holds".to_owned(),
                );
            }
            for (v, view) in views.iter().enumerate() {
                let path = top.key("v").index(v);
                let Value::Array(parts) = view else {
                    wrong(
                        f,
                        &path,
                        "an array of positions and connections",
                        Some(view),
                    );
                    continue;
                };

                let mut placed: HashSet<usize> = HashSet::new();
                let mut tiles: HashMap<(u64, u64), usize> = HashMap::new();
                match parts.first() {
                    Some(Value::Array(positions)) => {
                        for (p, position) in positions.iter().enumerate() {
                            let path = path.index(0).index(p);
                            let Value::Array(triple) = position else {
                                wrong(f, &path, "an array of item index, x and y", Some(position));
                                continue;
                            };
                            match index(triple.first(), item_count) {
                                Some(item) => {
                                    if !placed.insert(item) {
                                        f.warn(
                                            "duplicate_id",
                                            &path.index(0),
                                            format!(
                                                "item {item} is placed more than once in this view"
                                            ),
                                        );
                                    }
                                    placed_anywhere.insert(item);
                                }
                                None => f.error(
                                    "compact_index",
                                    &path.index(0),
                                    format!(
                                        "not the index of an item: a whole number from 0 to {}",
                                        item_count.saturating_sub(1)
                                    ),
                                ),
                            }
                            let mut tile = [None, None];
                            for (axis, slot) in tile.iter_mut().enumerate() {
                                match triple.get(axis + 1) {
                                    Some(Value::Number(n)) => *slot = n.as_f64(),
                                    other => wrong(f, &path.index(axis + 1), "a number", other),
                                }
                            }
                            if let [Some(x), Some(y)] = tile {
                                let spot = ((x + 0.0).to_bits(), (y + 0.0).to_bits());
                                if let Some(first) = tiles.get(&spot) {
                                    f.warn(
                                        "shared_tile",
                                        &path,
                                        format!("the same tile as position {first} of this view"),
                                    );
                                } else {
                                    tiles.insert(spot, p);
                                }
                            }
                            if triple.len() > 3 {
                                f.warn(
                                    "unknown_key",
                                    &path.index(3),
                                    "the library reads three values of a position and no more"
                                        .to_owned(),
                                );
                            }
                        }
                    }
                    other => wrong(f, &path.index(0), "the positions as an array", other),
                }

                match parts.get(1) {
                    Some(Value::Array(connections)) => {
                        counts.connectors += connections.len();
                        for (c, connection) in connections.iter().enumerate() {
                            let path = path.index(1).index(c);
                            let Value::Array(pair) = connection else {
                                wrong(f, &path, "an array of two item indices", Some(connection));
                                continue;
                            };
                            for end in 0..2 {
                                match index(pair.get(end), item_count) {
                                    Some(item) if placed.contains(&item) => {}
                                    Some(item) => f.error(
                                        "compact_index",
                                        &path.index(end),
                                        format!("item {item} has no position in this view, so nothing can be joined to it"),
                                    ),
                                    None => f.error(
                                        "compact_index",
                                        &path.index(end),
                                        format!("not the index of an item: a whole number from 0 to {}", item_count.saturating_sub(1)),
                                    ),
                                }
                            }
                            if pair.len() > 2 {
                                f.warn(
                                    "unknown_key",
                                    &path.index(2),
                                    "the library reads two values of a connection and no more"
                                        .to_owned(),
                                );
                            }
                        }
                    }
                    other => wrong(f, &path.index(1), "the connections as an array", other),
                }
                if parts.len() > 2 {
                    f.warn(
                        "unknown_key",
                        &path.index(2),
                        "the library reads two values of a view and no more".to_owned(),
                    );
                }
            }
        }
        other => wrong(f, &top.key("v"), "the views as an array", other),
    }

    if !f.aborted && counts.views > 0 {
        for item in 0..item_count {
            if !placed_anywhere.contains(&item) {
                f.warn(
                    "unplaced_item",
                    &top.key("i").index(item),
                    "placed in no view, so it is not drawn".to_owned(),
                );
            }
        }
    }
    for key in map.keys() {
        if !["t", "i", "v", "_"].contains(&key.as_str()) {
            f.warn(
                "unknown_key",
                &top.key(key),
                "the compact form has no such key, and the library does not read it".to_owned(),
            );
        }
    }
    counts
}
