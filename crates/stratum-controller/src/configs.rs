//! Helpers over `stratum-node-config` that need the store: the text a
//! revision number stands for, and which apply class separates two
//! documents.

use stratum_node_config::{schema, ApplyClass, ConfigDocument};
use stratum_node_core::Revision;
use stratum_store::{DatabaseError, Store};

/// Returns the text revision `revision` stands for: the generated seed for
/// revision 0 (no configuration yet), the stored text otherwise, or `None`
/// for a revision that does not exist.
pub(crate) fn revision_text(
    store: &Store,
    revision: Revision,
) -> Result<Option<String>, DatabaseError> {
    if revision.get() == 0 {
        return Ok(Some(schema().seed_text()));
    }
    store.config_text(revision)
}

/// Parses text that came from the store, which was validated before it was
/// committed.
pub(crate) fn parse_stored(text: &str) -> Option<ConfigDocument> {
    ConfigDocument::parse(text).ok()
}

/// The seed document: the effective configuration of an unconfigured node.
pub(crate) fn seed_document() -> Option<ConfigDocument> {
    parse_stored(&schema().seed_text())
}

/// Returns the strictest apply class among the fields whose effective value
/// differs between `running` and `next`, or `None` when none differ.
pub(crate) fn strictest_difference(
    running: &ConfigDocument,
    next: &ConfigDocument,
) -> Option<ApplyClass> {
    schema()
        .fields()
        .filter(|field| running.value(field.path()) != next.value(field.path()))
        .map(stratum_node_config::FieldDescriptor::apply_class)
        .max()
}
