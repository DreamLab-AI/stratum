//! TU6: every action the terminal UI plans, mapped to the library function
//! it will call, so the TUI and the command cannot show different words.
//!
//! The tests fail when:
//!
//! - a view's data function is missing, or its command stops calling it, or
//!   the command stops passing the named line builder to `emit`;
//! - an operation's question function is missing, or is no longer called
//!   inside that operation's own function (or the one helper it names);
//! - a notice an operation prints outside its question is no longer made by
//!   the shared function;
//! - an operation named in the contract's TU40 or TU41 row has no entry, or
//!   an entry's operation is not in the row it names. The two rows are held
//!   to a literal sentence, so changing the contract forces a change here.
//!
//! The checks read the source text of the crate. They do not run a TUI, and
//! they do not prove that a call is reached; they prove that the command
//! has not gone back to building its own text.

use std::collections::BTreeSet;

/// One planned action.
struct Action {
    /// The action, as the TUI names it.
    name: &'static str,
    /// `(row, item)`: the contract row and the item in it that names the
    /// action, when the contract lists it.
    contract: Option<(&'static str, &'static str)>,
    /// The data function of a view, in `views.rs` or its own module.
    data: Option<(&'static str, &'static str)>,
    /// The line builder of a view, as `(function, module)`.
    renderer: Option<(&'static str, &'static str)>,
    /// The function that makes the confirmation text, as `(function, module)`.
    question: Option<(&'static str, &'static str)>,
    /// The functions in `questions.rs` that make the notices the operation
    /// prints outside its question.
    notices: &'static [&'static str],
    /// The CLI method that runs the action, as `(method, module)`.
    cli: (&'static str, &'static str),
    /// A private helper of that module that holds the calls, when the
    /// method hands them to one.
    helper: Option<&'static str>,
}

const fn view(
    name: &'static str,
    data: &'static str,
    renderer: (&'static str, &'static str),
    cli: (&'static str, &'static str),
) -> Action {
    Action {
        name,
        contract: None,
        data: Some((data, "views.rs")),
        renderer: Some(renderer),
        question: None,
        notices: &[],
        cli,
        helper: None,
    }
}

const fn op(
    name: &'static str,
    contract: Option<(&'static str, &'static str)>,
    question: Option<(&'static str, &'static str)>,
    cli: (&'static str, &'static str),
) -> Action {
    Action {
        name,
        contract,
        data: None,
        renderer: None,
        question,
        notices: &[],
        cli,
        helper: None,
    }
}

const Q: &str = "questions.rs";

/// Every view and operation of the planned TUI.
const ACTIONS: &[Action] = &[
    view(
        "status",
        "status_view",
        ("status_lines", "views.rs"),
        ("status", "session.rs"),
    ),
    view(
        "members",
        "member_list_view",
        ("member_list_lines", "views.rs"),
        ("member_list", "admin.rs"),
    ),
    view(
        "member",
        "member_view",
        ("describe_view", "lifecycle.rs"),
        ("member_show", "lifecycle.rs"),
    ),
    view(
        "invitations",
        "invitation_list_view",
        ("invitation_list_lines", "views.rs"),
        ("invite_list", "admin.rs"),
    ),
    view(
        "backups",
        "backup_list_view",
        ("backup_list_lines", "views.rs"),
        ("backup_list", "backups.rs"),
    ),
    view(
        "federation peers",
        "peer_list_view",
        ("peer_list_lines", "views.rs"),
        ("federation_peer_list", "federation.rs"),
    ),
    view(
        "workspace slots",
        "workspace_slots_view",
        ("workspace_slot_lines", "views.rs"),
        ("workspace_list", "workspace.rs"),
    ),
    view(
        "audit checkpoint",
        "audit_checkpoint_view",
        ("checkpoint_lines", "views.rs"),
        ("audit_checkpoint", "session.rs"),
    ),
    view(
        "audit tail",
        "audit_tail_view",
        ("audit_tail_lines", "views.rs"),
        ("audit_tail", "session.rs"),
    ),
    // TU40. The CLI asks no question for invitation create, invitation
    // revoke and backup make, so there is no text to share.
    op(
        "invitation create",
        Some(("TU40", "invitation create")),
        None,
        ("invite_create", "admin.rs"),
    ),
    op(
        "invitation revoke",
        Some(("TU40", "invitation revoke")),
        None,
        ("invite_revoke", "admin.rs"),
    ),
    op(
        "backup make",
        Some(("TU40", "backup make")),
        None,
        ("backup", "session.rs"),
    ),
    op(
        "member resume",
        Some(("TU40", "resume")),
        Some(("resume_question", Q)),
        ("member_resume", "lifecycle.rs"),
    ),
    Action {
        helper: Some("member_action"),
        ..op(
            "member repair",
            Some(("TU40", "repair")),
            Some(("member_action_question", Q)),
            ("member_repair", "admin.rs"),
        )
    },
    op(
        "workspace reinstate",
        Some(("TU40", "workspace reinstate")),
        Some(("reinstate_question", Q)),
        ("workspace_reinstate", "workspace.rs"),
    ),
    // TU41.
    op(
        "member suspend",
        Some(("TU41", "suspend")),
        Some(("suspend_question", Q)),
        ("member_suspend", "lifecycle.rs"),
    ),
    op(
        "member archive",
        Some(("TU41", "archive")),
        Some(("archive_question", Q)),
        ("member_archive", "lifecycle.rs"),
    ),
    Action {
        notices: &["remove_notice_after"],
        ..op(
            "member remove",
            Some(("TU41", "remove")),
            Some(("remove_question", Q)),
            ("member_remove", "lifecycle.rs"),
        )
    },
    Action {
        notices: &["remove_notice_before"],
        ..op(
            "member remove waiver",
            Some(("TU41", "the remove waiver")),
            Some(("remove_waiver_question", Q)),
            ("member_remove", "lifecycle.rs"),
        )
    },
    op(
        "backup delete",
        Some(("TU41", "backup delete")),
        Some(("backup_delete_question", Q)),
        ("backup_delete", "backups.rs"),
    ),
    op(
        "restore hold release",
        Some(("TU41", "the restore-hold release")),
        Some(("release_hold_question", Q)),
        ("federation_release_hold", "federation.rs"),
    ),
    op(
        "peer withdraw",
        Some(("TU41", "peer withdrawal")),
        Some(("withdraw_peer_question", Q)),
        ("federation_peer_withdraw", "federation.rs"),
    ),
    Action {
        notices: &["quarantine_note"],
        helper: Some("note_quarantined"),
        ..op(
            "workspace wipe",
            Some(("TU41", "workspace wipe")),
            Some(("wipe_question", Q)),
            ("member_wipe_workspace", "workspace.rs"),
        )
    },
    op(
        "workspace release",
        Some(("TU41", "workspace release")),
        Some(("release_question", "workspace.rs")),
        ("member_release_workspace", "workspace.rs"),
    ),
    // Not in the contract's rows: the CLI's own.
    Action {
        helper: Some("member_action"),
        ..op(
            "member cancel",
            None,
            Some(("member_action_question", Q)),
            ("member_cancel", "admin.rs"),
        )
    },
    op(
        "peer add",
        None,
        Some(("add_peer_question", Q)),
        ("federation_peer_add", "federation.rs"),
    ),
    op(
        "federation send",
        None,
        Some(("send_question", Q)),
        ("federation_send", "federation.rs"),
    ),
];

/// The source of a module of this crate, up to its test module.
fn code(module: &str) -> &'static str {
    let text = match module {
        "admin.rs" => include_str!("admin.rs"),
        "backups.rs" => include_str!("backups.rs"),
        "federation.rs" => include_str!("federation.rs"),
        "lifecycle.rs" => include_str!("lifecycle.rs"),
        "questions.rs" => include_str!("questions.rs"),
        "session.rs" => include_str!("session.rs"),
        "views.rs" => include_str!("views.rs"),
        "workspace.rs" => include_str!("workspace.rs"),
        other => panic!("tui_map names the module {other}, which it cannot read"),
    };
    text.split("#[cfg(test)]").next().unwrap_or(text)
}

/// Whether a line begins a new item at method level: another function,
/// its doc comment or its attribute, or the end of the impl.
fn starts_item(line: &str) -> bool {
    let method = line.starts_with("    ") && !line.starts_with("     ");
    let trimmed = line.trim_start();
    (method
        && [
            "fn ",
            "pub fn ",
            "pub(crate) fn ",
            "pub(super) fn ",
            "///",
            "#[",
            "const ",
            "pub const ",
        ]
        .iter()
        .any(|start| trimmed.starts_with(start)))
        || (!line.starts_with(' ') && !line.is_empty())
}

/// The text of `fn <name>` in `module`, from its signature to the line that
/// starts the next item of any visibility.
fn body(module: &str, name: &str) -> String {
    let text = code(module);
    let needle = format!("fn {name}(");
    let at = text
        .find(&needle)
        .unwrap_or_else(|| panic!("{module} has no fn {name}"));
    let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let mut out = String::new();
    for (index, line) in text[line_start..].lines().enumerate() {
        if index > 0 && starts_item(line) {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// The call text of the operation: its own body and its helper's.
fn operation_text(entry: &Action) -> String {
    let (cli, module) = entry.cli;
    let mut text = body(module, cli);
    if let Some(helper) = entry.helper {
        assert!(
            text.contains(&format!("{helper}(")),
            "{}: `{cli}` no longer calls its helper {helper}",
            entry.name
        );
        text.push_str(&body(module, helper));
    }
    text
}

#[test]
fn tu6_every_view_calls_its_data_function_and_passes_its_line_builder_to_emit() {
    for entry in ACTIONS.iter().filter(|a| a.data.is_some()) {
        let (data, data_module) = entry.data.expect("data");
        let (renderer, renderer_module) = entry.renderer.expect("renderer");
        assert!(
            code(data_module).contains(&format!("pub(crate) fn {data}(")),
            "{}: {data_module} has no {data}",
            entry.name
        );
        assert!(
            code(renderer_module).contains(&format!("pub(crate) fn {renderer}(")),
            "{}: {renderer_module} has no {renderer}",
            entry.name
        );
        let text = operation_text(entry);
        assert!(
            text.contains(&format!("self.{data}(")),
            "{}: `{}` does not call {data}",
            entry.name,
            entry.cli.0
        );
        let emit = text.split("self.emit(").nth(1).unwrap_or_else(|| {
            panic!(
                "{}: `{}` does not render through emit",
                entry.name, entry.cli.0
            )
        });
        let emit = emit.split(';').next().unwrap_or(emit);
        assert!(
            emit.contains(&format!("{renderer}(")),
            "{}: `{}` does not pass {renderer} to emit: {emit}",
            entry.name,
            entry.cli.0
        );
    }
}

#[test]
fn tu6_every_confirmation_text_is_made_inside_its_operation() {
    for entry in ACTIONS.iter().filter(|a| a.question.is_some()) {
        let (func, module) = entry.question.expect("question");
        let defined = if module == Q {
            format!("pub(crate) fn {func}(")
        } else {
            format!("fn {func}(")
        };
        assert!(
            code(module).contains(&defined),
            "{}: {module} has no {func}",
            entry.name
        );
        let text = operation_text(entry);
        assert!(
            text.contains(&format!("{func}(")),
            "{}: `{}` does not call {func} itself",
            entry.name,
            entry.cli.0
        );
    }
}

#[test]
fn tu6_the_notices_an_operation_prints_come_from_the_shared_functions() {
    for entry in ACTIONS.iter().filter(|a| !a.notices.is_empty()) {
        let text = operation_text(entry);
        for notice in entry.notices {
            assert!(
                code(Q).contains(&format!("pub(crate) fn {notice}(")),
                "{}: {Q} has no {notice}",
                entry.name
            );
            assert!(
                text.contains(&format!("{notice}(")),
                "{}: `{}` does not call {notice}",
                entry.name,
                entry.cli.0
            );
        }
    }
    // The constants behind the notices live in one place.
    for constant in ["GRANTS_NOTICE", "WAIVER_NOTICE"] {
        assert!(
            code(Q).contains(&format!("const {constant}: &str")),
            "{constant}"
        );
        assert!(
            !code("lifecycle.rs").contains(&format!("const {constant}: &str")),
            "{constant} is defined again in lifecycle.rs"
        );
    }
}

#[test]
fn tu6_every_entry_names_a_command_that_exists() {
    for entry in ACTIONS {
        let (cli, module) = entry.cli;
        assert!(
            code(module).contains(&format!("pub fn {cli}(")),
            "{}: {module} has no pub fn {cli}",
            entry.name
        );
    }
}

/// What TU40 says, as its first sentence.
const TU40_SENTENCE: &str = "Resume, repair, invitation create and revoke, backup make and workspace reinstate ask yes or no";

/// What TU41 says, as its first sentence.
const TU41_SENTENCE: &str = "Suspend, archive, remove, the remove waiver, backup delete, the restore-hold release, peer withdrawal and workspace wipe or release need the operator to type the target's name or the last 8 characters of its DID";

#[test]
fn tu6_the_operations_are_the_contracts_in_both_directions() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/expectations/guided-deployment.md");
    let Ok(doc) = std::fs::read_to_string(&path) else {
        // A packaged crate has no docs directory; the repository's CI has.
        return;
    };
    let cell = |id: &str| {
        let line = doc
            .lines()
            .find(|line| line.starts_with(&format!("| {id} |")))
            .unwrap_or_else(|| panic!("the contract has no {id} row"));
        line.split('|')
            .nth(2)
            .expect("expectation cell")
            .trim()
            .to_owned()
    };
    // The rows are held to their sentences: a new verb in the contract
    // changes the sentence and fails here until the lists below follow it.
    assert!(
        cell("TU40").starts_with(TU40_SENTENCE),
        "TU40 changed: {}",
        cell("TU40")
    );
    assert!(
        cell("TU41").starts_with(TU41_SENTENCE),
        "TU41 changed: {}",
        cell("TU41")
    );
    let expected = |row: &str| -> BTreeSet<&str> {
        match row {
            "TU40" => [
                "resume",
                "repair",
                "invitation create",
                "invitation revoke",
                "backup make",
                "workspace reinstate",
            ]
            .into(),
            _ => [
                "suspend",
                "archive",
                "remove",
                "the remove waiver",
                "backup delete",
                "the restore-hold release",
                "peer withdrawal",
                "workspace wipe",
                "workspace release",
            ]
            .into(),
        }
    };
    for row in ["TU40", "TU41"] {
        let mapped: BTreeSet<&str> = ACTIONS
            .iter()
            .filter_map(|a| a.contract)
            .filter(|(r, _)| *r == row)
            .map(|(_, item)| item)
            .collect();
        assert_eq!(
            mapped,
            expected(row),
            "{row}: the map and the contract differ"
        );
    }
    // Every view the contract's TU21 row names has an entry.
    let tu21 = cell("TU21").to_lowercase();
    for word in [
        "members",
        "invitations",
        "backups",
        "federation peers",
        "workspace slots",
        "audit checkpoint",
    ] {
        assert!(tu21.contains(word), "TU21 no longer names {word}");
        assert!(
            ACTIONS.iter().any(|a| a.name == word && a.data.is_some()),
            "no view for {word}"
        );
    }
}
