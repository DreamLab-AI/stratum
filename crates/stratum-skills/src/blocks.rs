//! Managed blocks in the harnesses' instruction files.
//!
//! Each block sits between a begin and an end marker. Adding one appends it
//! after the owner's text, separated by newlines that are *counted*, so
//! removing it takes away exactly what was added and leaves the owner's text
//! byte for byte as it was.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use crate::ledger::BlockRecord;

/// Begin marker of the skills block.
pub(crate) const SKILLS_BEGIN: &str = "<!-- stratum:skills:begin -->";
/// End marker of the skills block.
pub(crate) const SKILLS_END: &str = "<!-- stratum:skills:end -->";

/// The markers of a feature's block. The name is followed by `:begin` or
/// `:end`, so one feature's markers are never a prefix of another's.
pub(crate) fn feature_markers(feature: &str) -> (String, String) {
    (
        format!("<!-- stratum:feature:{feature}:begin -->"),
        format!("<!-- stratum:feature:{feature}:end -->"),
    )
}

/// A feature's block: its instruction texts between its markers.
pub(crate) fn feature_block(feature: &str, texts: &[&str]) -> String {
    let (begin, end) = feature_markers(feature);
    let body: Vec<&str> = texts.iter().map(|t| t.trim()).collect();
    format!("{begin}\n{}\n{end}\n", body.join("\n\n"))
}

/// Hex sha256 of a string.
pub(crate) fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// The byte range of the block between `begin` and `end`, including one
/// trailing newline.
fn find(text: &str, begin: &str, end: &str) -> Option<(usize, usize)> {
    let b = text.find(begin)?;
    let e = b + text[b..].find(end)? + end.len();
    let e = if text[e..].starts_with('\n') {
        e + 1
    } else {
        e
    };
    Some((b, e))
}

/// Puts `block` in the text: replaced where it already is, else appended.
/// Returns the new text and, when appended, how many newlines separate it
/// from what came before.
pub(crate) fn upsert(text: &str, begin: &str, end: &str, block: &str) -> (String, Option<usize>) {
    if let Some((b, e)) = find(text, begin, end) {
        return (format!("{}{block}{}", &text[..b], &text[e..]), None);
    }
    let sep = if text.is_empty() {
        0
    } else if text.ends_with('\n') {
        1
    } else {
        2
    };
    (format!("{text}{}{block}", "\n".repeat(sep)), Some(sep))
}

/// Takes the block out, with the `sep` newlines that were added before it.
pub(crate) fn remove(text: &str, begin: &str, end: &str, sep: usize) -> String {
    let Some((b, e)) = find(text, begin, end) else {
        return text.to_owned();
    };
    let before = &text[..b];
    let keep = before.len()
        - before
            .bytes()
            .rev()
            .take(sep)
            .take_while(|&c| c == b'\n')
            .count();
    format!("{}{}", &before[..keep], &text[e..])
}

/// Brings an instruction file in line with the plan: the skills block, then
/// each feature's block. Blocks the ledger records but the plan no longer
/// wants are removed. Returns the text and what is now recorded.
pub(crate) fn edit_md(
    text: &str,
    skills_block: &str,
    desired: &BTreeMap<String, String>,
    old: &BTreeMap<String, BlockRecord>,
) -> (String, BTreeMap<String, BlockRecord>) {
    let (mut text, _) = upsert(text, SKILLS_BEGIN, SKILLS_END, skills_block);
    for (feature, record) in old {
        if !desired.contains_key(feature) {
            let (begin, end) = feature_markers(feature);
            text = remove(&text, &begin, &end, record.sep);
        }
    }
    let mut now = BTreeMap::new();
    for (feature, block) in desired {
        let (begin, end) = feature_markers(feature);
        let (next, appended) = upsert(&text, &begin, &end, block);
        text = next;
        let sep = appended
            .or_else(|| old.get(feature).map(|r| r.sep))
            .unwrap_or(0);
        now.insert(
            feature.clone(),
            BlockRecord {
                sha256: sha256_hex(block),
                sep,
            },
        );
    }
    (text, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adding_then_removing_restores_the_owner_text_exactly() {
        for owner in ["", "# Mine", "# Mine\n", "# Mine\n\n", "a\n\nb  \n\n\n"] {
            let block = feature_block("f", &["one", "two"]);
            let (with, sep) = upsert(
                owner,
                &feature_markers("f").0,
                &feature_markers("f").1,
                &block,
            );
            let (begin, end) = feature_markers("f");
            assert!(with.contains("one\n\ntwo"));
            assert_eq!(
                remove(&with, &begin, &end, sep.expect("appended")),
                owner,
                "owner {owner:?}"
            );
        }
    }

    #[test]
    fn a_block_is_replaced_in_place_and_prefix_names_do_not_collide() {
        let (b1, e1) = feature_markers("estate");
        let (b2, e2) = feature_markers("estate-memory");
        let (t, _) = upsert("top\n", &b1, &e1, &feature_block("estate", &["x"]));
        let (t, _) = upsert(&t, &b2, &e2, &feature_block("estate-memory", &["y"]));
        let (t, again) = upsert(&t, &b1, &e1, &feature_block("estate", &["z"]));
        assert!(again.is_none());
        assert!(t.contains("\nz\n") && t.contains("\ny\n") && !t.contains("\nx\n"));
        assert_eq!(t.matches("stratum:feature:estate:begin").count(), 1);
        assert!(
            t.find('z').expect("z") < t.find('y').expect("y"),
            "stays where it was"
        );
    }

    #[test]
    fn a_middle_block_goes_without_disturbing_its_neighbours() {
        let owner = "mine";
        let desired = |names: &[&str]| -> BTreeMap<String, String> {
            names
                .iter()
                .map(|n| ((*n).to_owned(), feature_block(n, &[n])))
                .collect()
        };
        let skills = format!("{SKILLS_BEGIN}\ns\n{SKILLS_END}\n");
        let (t1, r1) = edit_md(owner, &skills, &desired(&["a", "b", "c"]), &BTreeMap::new());
        let (t2, r2) = edit_md(&t1, &skills, &desired(&["a", "b", "c"]), &r1);
        assert_eq!(t1, t2, "second pass changes nothing");
        assert_eq!(r1, r2);
        let (t3, _) = edit_md(&t2, &skills, &desired(&["a", "c"]), &r2);
        assert!(
            !t3.contains("stratum:feature:b:")
                && t3.contains("feature:a:")
                && t3.contains("feature:c:")
        );
        let (t4, _) = edit_md(&t3, &skills, &BTreeMap::new(), &r2);
        let (only_skills, _) = edit_md(owner, &skills, &BTreeMap::new(), &BTreeMap::new());
        assert_eq!(t4, only_skills, "everything of the features is gone");
        assert!(t4.starts_with(owner));
    }
}
