//! What each tool the gateway exposes can do: one table, and nothing else
//! decides it.
//!
//! The class assignments are the coordinator's recommendation, applied under
//! the owner's general instruction; the owner may reverse it.

/// What calling a tool can change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum ToolClass {
    /// It returns information and changes nothing.
    ReadOnly,
    /// It changes something the member can put right without anyone else.
    Write,
    /// It publishes, spends, deletes, sends or changes access: one call
    /// needs one signed decision.
    NeedsDecision,
}

impl ToolClass {
    /// The class as the log and `stratum-gateway check` write it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Write => "write",
            Self::NeedsDecision => "needs_decision",
        }
    }
}

/// Every tool a shipped route file or the documentation offers, with its
/// class. A tool that is not here is unclassified, and is treated as one
/// that needs a decision.
///
/// The key is the tool's name alone, so an upstream whose tool has the name
/// of one below is given that class: name in a route's `tools` only what you
/// know the upstream to do.
pub const TOOL_CLASSES: &[(&str, ToolClass)] = &[
    ("loom.browse", ToolClass::ReadOnly),
    ("loom.manifest", ToolClass::ReadOnly),
    ("loom.neighbours", ToolClass::ReadOnly),
    ("loom.paths", ToolClass::ReadOnly),
    ("loom.resolve", ToolClass::ReadOnly),
    ("loom.sparql", ToolClass::ReadOnly),
];

/// The class of `tool`, or `None` when nobody has given it one.
///
/// ```
/// use stratum_gateway::{tool_class, ToolClass};
///
/// assert_eq!(tool_class("loom.browse"), Some(ToolClass::ReadOnly));
/// assert_eq!(tool_class("wallet.pay"), None);
/// ```
#[must_use]
pub fn tool_class(tool: &str) -> Option<ToolClass> {
    TOOL_CLASSES
        .iter()
        .find(|(name, _)| *name == tool)
        .map(|&(_, class)| class)
}

/// Whether a call of a tool of `class` needs a signed decision: the class
/// says so, or there is none.
pub(crate) fn needs_decision(class: Option<ToolClass>) -> bool {
    !matches!(class, Some(ToolClass::ReadOnly | ToolClass::Write))
}

#[cfg(test)]
mod tests {
    use super::{needs_decision, ToolClass, TOOL_CLASSES};

    #[test]
    fn g56_only_a_known_harmless_class_needs_no_decision() {
        assert!(!needs_decision(Some(ToolClass::ReadOnly)));
        assert!(!needs_decision(Some(ToolClass::Write)));
        assert!(needs_decision(Some(ToolClass::NeedsDecision)));
        assert!(needs_decision(None));
    }

    #[test]
    fn g56_the_table_names_each_tool_once() {
        let mut names: Vec<_> = TOOL_CLASSES.iter().map(|(name, _)| name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), TOOL_CLASSES.len());
    }
}
