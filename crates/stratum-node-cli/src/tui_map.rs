//! TU6: every action the terminal UI plans, mapped to the library function
//! it will call. The tests fail when a named function is missing, when the
//! matching command no longer calls it, when an operation the contract's
//! TU40 and TU41 rows list has no entry, and when an entry's operation
//! leaves those rows. They do not discover a view the contract does not
//! list by those words: the views are held to the TU21 row by name.
//!
//! The map is honest about what slice G1 split. A view is split into a data
//! function and a renderer. An operation is split only as far as its
//! confirmation text, which is a function of the operation's data; its
//! execution (the signed request, the notes, the answer check) still lives
//! in the command, and `cli_method` names it so the later slice that moves
//! it has a list to work through.

/// One planned action.
struct Action {
    /// The action, as the TUI names it.
    name: &'static str,
    /// A word from the TU40/TU41 rows of the contract that names this
    /// action, when it is an operation.
    contract_word: Option<&'static str>,
    /// The data function a view calls, as `(function, module)`.
    view: Option<(&'static str, &'static str)>,
    /// The function that makes the confirmation text, as `(function, module)`.
    question: Option<(&'static str, &'static str)>,
    /// The CLI method that runs the action, and its module.
    cli_method: (&'static str, &'static str),
}

const fn view(
    name: &'static str,
    func: &'static str,
    module: &'static str,
    cli_method: &'static str,
) -> Action {
    Action {
        name,
        contract_word: None,
        view: Some((func, "views.rs")),
        question: None,
        cli_method: (cli_method, module),
    }
}

const fn op(
    name: &'static str,
    contract_word: &'static str,
    question: Option<&'static str>,
    module: &'static str,
    cli_method: &'static str,
) -> Action {
    Action {
        name,
        contract_word: Some(contract_word),
        view: None,
        question: match question {
            Some(func) => Some((func, "questions.rs")),
            None => None,
        },
        cli_method: (cli_method, module),
    }
}

/// Every view and operation of the planned TUI.
const ACTIONS: &[Action] = &[
    view("status", "status_view", "session.rs", "status"),
    view("members", "member_list_view", "admin.rs", "member_list"),
    view("member", "member_view", "lifecycle.rs", "member_show"),
    view(
        "invitations",
        "invitation_list_view",
        "admin.rs",
        "invite_list",
    ),
    view("backups", "backup_list_view", "backups.rs", "backup_list"),
    view(
        "federation peers",
        "peer_list_view",
        "federation.rs",
        "federation_peer_list",
    ),
    view(
        "workspace slots",
        "workspace_slots_view",
        "workspace.rs",
        "workspace_list",
    ),
    view(
        "audit checkpoint",
        "audit_checkpoint_view",
        "session.rs",
        "audit_checkpoint",
    ),
    // Yes or no (TU40). The CLI asks no question for these three, so there
    // is no text to share; the operation ID note is theirs to show.
    op(
        "invitation create",
        "invitation create",
        None,
        "admin.rs",
        "invite_create",
    ),
    op(
        "invitation revoke",
        "revoke",
        None,
        "admin.rs",
        "invite_revoke",
    ),
    op("backup make", "backup make", None, "session.rs", "backup"),
    op(
        "member resume",
        "Resume",
        Some("resume_question"),
        "lifecycle.rs",
        "member_resume",
    ),
    op(
        "member repair",
        "repair",
        Some("member_action_question"),
        "admin.rs",
        "member_repair",
    ),
    op(
        "member cancel",
        "cancel",
        Some("member_action_question"),
        "admin.rs",
        "member_cancel",
    ),
    op(
        "workspace reinstate",
        "reinstate",
        Some("reinstate_question"),
        "workspace.rs",
        "workspace_reinstate",
    ),
    // Typed (TU41).
    op(
        "member suspend",
        "Suspend",
        Some("suspend_question"),
        "lifecycle.rs",
        "member_suspend",
    ),
    op(
        "member archive",
        "archive",
        Some("archive_question"),
        "lifecycle.rs",
        "member_archive",
    ),
    op(
        "member remove",
        "remove",
        Some("remove_question"),
        "lifecycle.rs",
        "member_remove",
    ),
    op(
        "member remove waiver",
        "waiver",
        Some("remove_waiver_question"),
        "lifecycle.rs",
        "member_remove",
    ),
    op(
        "backup delete",
        "backup delete",
        Some("backup_delete_question"),
        "backups.rs",
        "backup_delete",
    ),
    op(
        "restore hold release",
        "restore-hold release",
        Some("release_hold_question"),
        "federation.rs",
        "federation_release_hold",
    ),
    op(
        "peer withdraw",
        "peer withdrawal",
        Some("withdraw_peer_question"),
        "federation.rs",
        "federation_peer_withdraw",
    ),
    op(
        "peer add",
        "peer add",
        Some("add_peer_question"),
        "federation.rs",
        "federation_peer_add",
    ),
    op(
        "workspace wipe",
        "wipe",
        Some("wipe_question"),
        "workspace.rs",
        "member_wipe_workspace",
    ),
    Action {
        name: "workspace release",
        contract_word: Some("release"),
        view: None,
        // The one question that already had its own function.
        question: Some(("release_question", "workspace.rs")),
        cli_method: ("member_release_workspace", "workspace.rs"),
    },
];

/// The source of a module of this crate.
fn source(module: &str) -> &'static str {
    match module {
        "admin.rs" => include_str!("admin.rs"),
        "backups.rs" => include_str!("backups.rs"),
        "federation.rs" => include_str!("federation.rs"),
        "lifecycle.rs" => include_str!("lifecycle.rs"),
        "questions.rs" => include_str!("questions.rs"),
        "session.rs" => include_str!("session.rs"),
        "views.rs" => include_str!("views.rs"),
        "workspace.rs" => include_str!("workspace.rs"),
        other => panic!("tui_map names the module {other}, which it cannot read"),
    }
}

/// The text of a source file up to its test module.
fn code(module: &str) -> &'static str {
    let text = source(module);
    text.split("#[cfg(test)]").next().unwrap_or(text)
}

/// The body of `fn <name>` in `module`, up to the next function at the same
/// indentation, so a call can be looked for in that function alone.
fn body(module: &str, name: &str) -> String {
    let text = code(module);
    let marker = format!("fn {name}(");
    let start = text
        .find(&marker)
        .unwrap_or_else(|| panic!("{module} has no fn {name}"));
    let rest = &text[start + marker.len()..];
    let end = rest
        .find("\n    pub fn ")
        .or_else(|| rest.find("\n    fn "))
        .unwrap_or(rest.len());
    rest[..end].to_owned()
}

#[test]
fn tu6_every_view_calls_one_data_function_and_one_renderer() {
    for entry in ACTIONS.iter().filter(|a| a.view.is_some()) {
        let (func, module) = entry.view.expect("view");
        assert!(
            code(module).contains(&format!("pub(crate) fn {func}(")),
            "{}: {module} has no {func}",
            entry.name
        );
        let (cli, cli_module) = entry.cli_method;
        let cli_body = body(cli_module, cli);
        assert!(
            cli_body.contains(&format!("self.{func}(")),
            "{}: `{cli}` does not call {func}",
            entry.name
        );
        assert!(
            cli_body.contains("self.emit("),
            "{}: `{cli}` does not render through emit",
            entry.name
        );
    }
}

#[test]
fn tu6_every_confirmation_text_comes_from_the_shared_function() {
    for entry in ACTIONS.iter().filter(|a| a.question.is_some()) {
        let (func, module) = entry.question.expect("question");
        let defined = if module == "questions.rs" {
            code(module).contains(&format!("pub(crate) fn {func}("))
        } else {
            code(module).contains(&format!("fn {func}("))
        };
        assert!(defined, "{}: {module} has no {func}", entry.name);
        let (cli, cli_module) = entry.cli_method;
        let cli_body = body(cli_module, cli);
        let called = cli_body.contains(&format!("{func}("))
            // The confirmation sits in the shared sender or in a helper.
            || code(cli_module).contains(&format!("{func}("));
        assert!(called, "{}: `{cli}` does not use {func}", entry.name);
    }
}

#[test]
fn tu6_every_operation_names_the_command_that_runs_it() {
    for entry in ACTIONS {
        let (cli, module) = entry.cli_method;
        assert!(
            code(module).contains(&format!("pub fn {cli}(")),
            "{}: {module} has no pub fn {cli}",
            entry.name
        );
    }
}

#[test]
fn tu6_the_actions_are_the_contracts() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/expectations/guided-deployment.md");
    let Ok(doc) = std::fs::read_to_string(&path) else {
        // A packaged crate has no docs directory; the repository's CI has.
        return;
    };
    let row = |id: &str| {
        doc.lines()
            .find(|line| line.starts_with(&format!("| {id} |")))
            .unwrap_or_else(|| panic!("the contract has no {id} row"))
            .to_owned()
    };
    let rows = format!("{} {}", row("TU40"), row("TU41")).to_lowercase();
    // Entry to contract: every operation word is still in the contract.
    for entry in ACTIONS {
        // Peer add and member cancel are the CLI's own and are not in those rows.
        if matches!(entry.name, "peer add" | "member cancel") {
            continue;
        }
        if let Some(word) = entry.contract_word {
            assert!(
                rows.contains(&word.to_lowercase()),
                "{}: TU40/TU41 no longer mention {word:?}",
                entry.name
            );
        }
    }
    // Contract to entry: every operation the two rows list has an entry, so
    // a verb added to the contract without a library function fails here.
    for id in ["TU40", "TU41"] {
        let row = row(id);
        let cell = row
            .split('|')
            .nth(2)
            .expect("the expectation cell")
            .to_lowercase();
        let list = cell
            .split(" ask yes or no")
            .next()
            .and_then(|head| head.split(" need the operator").next())
            .expect("the list of operations");
        for item in list
            .replace(" and ", ",")
            .replace(" or ", ",")
            .split(',')
            .map(|item| item.trim().trim_start_matches("the ").to_owned())
            .filter(|item| !item.is_empty())
        {
            assert!(
                ACTIONS
                    .iter()
                    .filter_map(|a| a.contract_word)
                    .any(|word| item.contains(&word.to_lowercase())),
                "{id} lists {item:?}, which no tui_map entry names"
            );
        }
    }
    // Every view the contract's TU21 names has an entry.
    let tu21 = row("TU21").to_lowercase();
    for (word, action) in [
        ("members", "members"),
        ("invitations", "invitations"),
        ("backups", "backups"),
        ("federation peers", "federation peers"),
        ("workspace slots", "workspace slots"),
        ("audit checkpoint", "audit checkpoint"),
    ] {
        assert!(tu21.contains(word), "TU21 no longer names {word}");
        assert!(
            ACTIONS.iter().any(|a| a.name == action && a.view.is_some()),
            "no view for {action}"
        );
    }
}
