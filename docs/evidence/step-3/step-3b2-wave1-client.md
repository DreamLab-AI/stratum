# Step 3b-2, wave 1, engineer G: the client

Date: 2026-12-05. Contract: `docs/expectations/step-3b.md` revision 2 ("Catalogue, manifest, consent", "The offered grant and the client's write", "Grant", "Withdrawal, step by step", the administrator and tenant route tables, the Revision 2 rows of "Contract changes", E3b.7, E3b.24, E3b.35). Plan: `docs/evidence/step-3/step-3b2-plan.md` §3.11, Q6, Q10, Q11, row G of §5.2. Types: `docs/evidence/step-3/step-3b2-wave0-types.md`.

Status: done for every file this part owns. All checks pass (below). Nothing was built against a real controller or pod server; wave 2 runs E3b.7 and E3b.24 end to end.

---

## What other crates see

### Commands (binary `stratum`, crate `stratum-node-cli`, published)

Every command signs as before (NIP-98 over the exact URL, method and body, fresh nonce), honours `--json` (one JSON value on standard output) and, where it changes anything, asks unless `--yes`.

| Command | Routes called, in order | Answer it requires |
|---|---|---|
| `stratum app catalogue` | `GET /api/v1/catalogue` | `Catalogue` |
| `stratum app install <application> [--schedule <secs>] [--workspace none\|read\|write] [--operation-id id] [--yes]` | `GET /api/v1/catalogue`; `POST /api/v1/installations`; per container: pod `GET` of its ACL and ancestors; then per container: `GET /api/v1/installations/<id>`, ACL rereads, `PUT <container>.acl`, `GET <container>.acl`; then `POST /api/v1/installations/<id>/consent` | `Catalogue`, `CreateInstallationResponse`, `InstallationView`, `ConsentResponse` |
| `stratum app list` | `GET /api/v1/installations` | `InstallationList` |
| `stratum app show <installation>` | `GET /api/v1/installations/<id>` | `InstallationView` |
| `stratum app jobs <installation>` | `GET /api/v1/installations/<id>/jobs` | `JobList` |
| `stratum app run <installation> --period <n> [--operation-id id] [--yes]` | `POST …/<id>/run` | `RunResponse` |
| `stratum app withdraw <installation> [--operation-id id] [--yes]` | `POST …/<id>/withdraw`; `GET …/<id>`; then the cleanup below | `WithdrawResponse`, `InstallationView` |
| `stratum app cleanup <installation> [--yes]` | `GET …/<id>`; per pending container: `GET <container>.acl`, `PUT` with `If-Match`, `GET` (read-back), `POST …/<id>/cleanup` with that one container | `InstallationView`, `CleanupResponse` |
| `stratum app resume <installation> [--operation-id id] [--yes]` | `POST …/<id>/resume` | `ResumeInstallationResponse` |
| `stratum application add <manifest.json> [--operation-id id] [--yes]` | `POST /api/v1/applications` (loopback) | `ApproveApplicationResponse` |
| `stratum application list` | `GET /api/v1/applications` | `ApplicationList` |
| `stratum application withdraw\|approve\|disable <id> [--operation-id id] [--yes]` | `POST /api/v1/applications/<id>/<action>` | `ApplicationStateResponse` |
| `stratum installations` | `GET /api/v1/installations` (loopback) | `InstallationList` |

Every `app` command ends with one more `GET /api/v1/installations` and prints, on standard error, each withdrawn installation whose cleanup is pending (`installation <id> was withdrawn and its ACL cleanup is pending for <paths>: run \`stratum app cleanup <id>\``). A refused list (a suspended owner) prints nothing.

Every `POST` body is node-core's request type, serialised once and signed: `operation_id` plus the contract's members, **no `node` member** (wave-0 decision 6). Consent is `{"operation_id","grant_sha256","read_back":true}`; cleanup is `{"operation_id","containers":[<one path>],"read_back":true}`.

### Exit codes (`stratum_node_cli::exit`)

| Code | Constant | Meaning |
|---|---|---|
| 39 | `WORKSPACE_UNAVAILABLE` | server `workspace_unavailable` |
| 40 | `APPLICATION_UNAVAILABLE` | server `application_unavailable` |
| 41 | `IMAGE_REFUSED` | server `image_absent` or `image_has_volumes` |
| 42 | `GRANT_NOT_CONFIRMED` | `app install`: a read-back mismatch, or consent refused (by the node, or because the installation left `pending_consent`); what was written is removed |
| 43 | `CLEANUP_PENDING` | `app withdraw`/`app cleanup`: cleanup still pending |
| 44 | `ACL_NOT_EVALUATED` | an ACL the client would rewrite holds a statement it does not evaluate |

`pub const JOB_ONLY_CODES: [&str; 12]`: `lease_revoked`, `outside_grant`, `lease_starting`, `lease_expired`, `busy`, `pod_auth_refused`, `key_disabled`, `no_window`, `outside_pod`, `payload_rule`, `container_identity_conflict`, `create_expired`. These have no exit code of their own and give 21. 37 stays unassigned. The `--help` table, the `exit` module table and the README table all list 39–44.

### Library items (new, public)

```rust
pub struct InstallOptions { pub application: ApplicationId, pub schedule_secs: u64, pub workspace: WorkspaceMode,
                            pub operation_id: Option<String>, pub confirmation: Confirmation }
pub const OPERATOR_STATEMENT: &str;          // the D12 statement printed before the install question
#[non_exhaustive] pub enum ApplicationAction { Withdraw, Approve, Disable }
impl Session {
    pub fn app_catalogue(&self, &GateTarget) -> Result<u8, CliError>;
    pub fn app_install(&self, &GateTarget, &InstallOptions) -> Result<u8, CliError>;
    pub fn app_list(&self, &GateTarget) -> Result<u8, CliError>;
    pub fn app_show(&self, &GateTarget, &InstallationId) -> Result<u8, CliError>;
    pub fn app_jobs(&self, &GateTarget, &InstallationId) -> Result<u8, CliError>;
    pub fn app_run(&self, &GateTarget, &InstallationId, period: u64, Option<&str>, Confirmation) -> Result<u8, CliError>;
    pub fn app_withdraw(&self, &GateTarget, &InstallationId, Option<&str>, Confirmation) -> Result<u8, CliError>;
    pub fn app_cleanup(&self, &GateTarget, &InstallationId, Confirmation) -> Result<u8, CliError>;
    pub fn app_resume(&self, &GateTarget, &InstallationId, Option<&str>, Confirmation) -> Result<u8, CliError>;
    pub fn application_add(&self, &Path, Option<&str>, Confirmation) -> Result<u8, CliError>;
    pub fn application_list(&self) -> Result<u8, CliError>;
    pub fn application_action(&self, &ApplicationId, ApplicationAction, Option<&str>, Confirmation) -> Result<u8, CliError>;
    pub fn installations(&self) -> Result<u8, CliError>;
}
// CliError (non_exhaustive) gains ReadBackMismatch(String), ConsentRefused(String) -> 42,
// CleanupPending(String) -> 43, AclNotEvaluated(String) -> 44; codes "read_back_mismatch",
// "consent_refused", "cleanup_pending", "acl_not_evaluated"; each has a hint.
```

`CliError::hint` now also covers `workspace_unavailable`, `application_unavailable`, `image_absent` and `image_has_volumes`. An error envelope's `error.field` (the controller's `invalid` naming a manifest rule) is now printed as a `field: …` detail line.

### What the written ACLs look like

The client writes one layout: `@prefix acl:` (and `foaf:` when used), then one block per authorisation, subjects as `<#fragment>`, pod paths relative (`</pods/<pk>/…>`), agents absolute (`<did:nostr:…>`). The application's rule keeps node-core's subject `<#app-<app hex>>`; cleanup finds it by that subject and the agent.

---

## Decisions I took

1. **What "evaluate" means.** A statement is evaluated only on a subject typed `acl:Authorization`, with predicate `rdf:type` (object `acl:Authorization`), `acl:agent` (an IRI), `acl:agentClass` (`foaf:Agent` only), `acl:accessTo` and `acl:default` (paths in the same pod on the canonical origin), or `acl:mode` (`Read`, `Write`, `Append`, `Control`). The client refuses, naming the ACL and the statement:
   - the contract's list (an agent group, an origin, another agent class, an unknown predicate);
   - `acl:condition`, which this pod server evaluates;
   - any other type;
   - a literal or blank node where an IRI belongs;
   - statements about a subject that is not an authorisation;
   - a target on another origin or in another pod;
   - an `acl:default` naming a resource rather than a container;
   - a document that is not Turtle. The pod server also accepts JSON-LD ACLs, and the client refuses those.

   Exit 44.
2. **The walk-up.** The client probes `C.acl`, then each ancestor's ACL, then `/pods/<pk>.acl`. Only a 404 moves up a level. Any other answer is an error, never a miss, as the pod server's own resolver treats it. The nearest ACL that exists governs, even if it has no `acl:default`.
3. **Which inherited rules are materialised.** The pod server matches `acl:default <T>` on T and everything beneath it (`wac/evaluator.rs` `path_matches`).
   - A rule with any `acl:default` target that covers C is copied with `acl:accessTo <C>` and `acl:default <C>`, as the contract says.
   - A rule whose `acl:default` targets lie only *beneath* C is copied with those targets alone. Writing `C.acl` would otherwise cut it off from its subtree. Widening it to C would break the contract's "never widens".
   - A rule with only `acl:accessTo`, or with `acl:default` elsewhere, is not copied.
4. **No subject merges.** Every subject the client adds is a fragment not used in the document: `#owner`, `#owner-2`, `#inherited`, `#inherited-2` and so on. Blank-node subjects of an own ACL are given such fragments, so the written text has no blank nodes and a read-back compares exactly.
   - The owner rule is not added when an identical grant is already kept or materialised.
   - The offered rule is not added when the identical authorisation is already there, which makes a re-run idempotent.
   - An own ACL that names the application key any other way is refused. So is a taken `#app-<hex>` subject with other statements.
5. **The application never gets `Control`.** The whole built document is checked before the write, and the read-back is checked again. A rule naming the key, or a `foaf:Agent` rule, with `acl:Control` is refused (exit 7). An offer whose application key is the owner's own key is refused too. An inherited rule naming only the application key, which is its grant on an ancestor granted earlier in the same install, is not copied down, because the container's own offered rule replaces it.
6. **Comparison is by statements.** A read-back is parsed with the ACL's URL as base. It matches when its set of authorisations equals the set written, with subjects, agents, classes, targets and modes all included.
7. **Preview before asking; reread before writing.** The client plans every container before it asks. A granted container nested in another sees that one's planned ACL, so the preview matches what is written.
   - At write time, for each container, it reads what governs C and rebuilds. If the text differs from the approved preview, it shows the new diff and asks again (`--yes` answers).
   - It then checks `pending_consent` and rereads the governing ACL. If the governing ACL or its entity tag changed, it starts again.
   - It writes with `If-Match` or `If-None-Match: *` and starts again on 412, at most 5 times; after that it exits 31 `precondition_failed`.
8. **Removing what was written.** An ACL the client created is deleted, and one it replaced gets its earlier bytes back, byte for byte. Each step uses `If-Match` with the read-back entity tag. Anything that cannot be removed is listed in the error. If consent's answer is lost to a transport failure, the consent may have been recorded, so the ACLs stay and the client says how to check.
8a. **Which consent failures count as refused.** A consent failure counts as a definite refusal, so the client removes what it wrote (exit 42), in two cases: a 4xx, or the gate's 503 `gate_unavailable`, which forwarded nothing. Everything else leaves the outcome unknown: a transport failure, or another 5xx (`bad_gateway`, `gateway_timeout`, `internal`). In that case the node may already have committed `active` and enabled the key, so the ACLs stay, the client says how to check (`app show`, `app withdraw`), and the server error keeps its own exit code (for example 33).
9. **Declining.** The installation stays `pending_consent` with nothing written. The printed operation ID, given with the same flags, continues it: the controller's stored answer returns the same installation.
10. **A refused consent and a lost `pending_consent` share exit 42 with a read-back mismatch**, as plan §3.11 groups them. Declining at the prompt stays exit 6.
11. **Cleanup** edits the installation's authorisation out: the key comes out of `#app-<hex>`, and the rule is dropped when no one else is named. It writes with `If-Match`, reads back, and reports each container in its own `POST` as soon as it is clean, so an interruption keeps progress in the store. An ACL that is absent, or no longer holds the authorisation, counts as clean. Other authorisations naming the key are left and noted. The rest of the ACL keeps its statements; formatting and comments are not kept, because the ACL is rewritten in the client's layout. An unevaluable ACL is left untouched and the exit is 44; otherwise a pending container gives exit 43. No local state is kept.
12. **An application missing from the catalogue** is refused locally with exit 64 (usage) before any `POST`. A node that refuses at create still gives 40.
13. **`application add`** checks shape locally against the *widest* ceilings any node can be configured with (64 CPUs, 1 TiB, 65536 processes, 1 TiB, 43200 s), so it never refuses what the node would accept. It sends the manifest bytes as written, parsed to a JSON value.
14. **`error.field` is printed.** I made a three-line edit to the crate's error-envelope reading in `wire.rs`, `client.rs` and `gate.rs`, as the "error/hint code as needed" allowance permits. `ErrorDetail` gains an optional `field`, which is shown as a `field: …` detail line, so an `invalid` manifest names its rule (plan Q6 d). Nothing else in those files changed.
15. **`oxrdf` is not nameable** (not re-exported by `oxttl`, and not a dependency). The parser uses `Display`, `is_named_node()` and `as_str()` instead. No `Cargo.toml` change was needed.

---

## Expectations

| ID | Tests | Mutation that fails them (✔ tried and reverted) |
|---|---|---|
| E3b.7 | `tests/app.rs`: `e3b_7_install_previews_writes_reads_back_and_consents`, `…_install_json_reports_the_preview_and_the_result`, `…_an_access_to_only_ancestor_rule_is_not_copied`, `…_an_agent_group_in_the_governing_acl_is_refused_and_nothing_is_written`, `…_an_etag_change_between_the_reread_and_the_write_starts_again`, `…_an_inherited_acl_changed_before_the_reread_starts_again`, `…_a_read_back_mismatch_sends_no_consent_and_says_which_container`, `…_an_installation_no_longer_pending_stops_the_writes`, `…_a_refused_consent_restores_what_was_there`, `…_an_offer_the_manifest_does_not_render_is_refused`, `…_the_application_is_never_given_control`, `…_declining_writes_nothing_and_the_operation_id_continues_it`, `…_nested_granted_containers_take_only_their_own_offer`, `…_only_an_absent_acl_moves_the_walk_up_a_level`, `…_workspace_and_unavailable_applications_have_their_exit_codes`; unit `acl::tests::e3b_7_*` (6) | ✔ Control check disabled → `…_the_application_is_never_given_control`; ✔ reread skipped → `…_an_inherited_acl_changed_before_the_reread_starts_again`; ✔ `accessTo`-only rules copied → `…_an_access_to_only_ancestor_rule_is_not_copied`; ✔ `pending_consent` check skipped → `…_an_installation_no_longer_pending_stops_the_writes`; ✔ a 403 on the walk-up treated as absent → `…_only_an_absent_acl_moves_the_walk_up_a_level`; ✔ read-back not compared → `…_a_read_back_mismatch_sends_no_consent…` |
| E3b.7 (consent outcome) | `tests/app.rs`: `e3b_7_a_consent_with_an_unknown_outcome_leaves_the_acls` (504 → exit 33, both ACLs kept, nothing deleted) | ✔ classifying a 5xx as a refusal → this test fails |
| E3b.24 | `tests/app.rs`: `e3b_24_withdraw_cleans_every_container_and_keeps_other_rules`, `…_an_interrupted_cleanup_stays_pending_until_cleanup_finishes_it` (an interruption between containers, then a fresh process), `…_cleanup_is_refused_while_suspended_and_resumes_after`, `…_every_app_command_shows_a_pending_cleanup` (all nine subcommands), `…_an_acl_the_client_cannot_evaluate_is_not_cleaned`; unit `acl::tests::e3b_24_cleanup_removes_only_the_installations_authorisation` | ✔ cleanup clearing the whole ACL → `…_withdraw_cleans_every_container_and_keeps_other_rules`; ✔ a cleaned container not reported → `…_an_interrupted_cleanup_stays_pending…` |
| E3b.35 (client half) | doctests for `InstallOptions`, `OPERATOR_STATEMENT`, `exit::JOB_ONLY_CODES`, `exit::for_server_code`; `RUSTDOCFLAGS=-D warnings cargo doc` clean; README updated | — (the release is wave 5) |
| Error codes | `tests/lifecycle.rs::no_step_3a_error_code_is_unknown_to_the_client` restored: the person-facing codes (9) and `JOB_ONLY_CODES` (12) are disjoint, together equal `ErrorCode::ALL`, the 9 have their own exit code and a one-line hint, and the 12 give 21 with no hint; `the_help_lists_the_new_exit_codes` | dropping a hint or an exit arm for any of the nine fails it |

Also: `application_commands_approve_list_and_move_applications` (exits 41, 17 with `field:`, 14 and 6), `installations_lists_every_installation_for_the_administrator`, and `app_reads_runs_and_resume`, which asserts no `POST` body carries `node`.

E3b.7's end-to-end half (a real pod server, a pre-existing `acl:default` grant to another member on the pod root, no `Control` for the key) and E3b.24's controller restart belong to wave 2.

---

## Check results

Run with this part's own target directory, the shipped pod server binary in `STRATUM_TEST_POD_SERVER`.

| Check | Result |
|---|---|
| `cargo fmt -p stratum-node-cli -- --check` | clean |
| `cargo clippy -p stratum-node-cli --all-targets --locked -- -D warnings` | clean |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-node-cli --no-deps --locked` | clean |
| `cargo test -p stratum-node-cli --locked --no-fail-fast` | 268 passed, 0 failed (17 suites, doctests included): unit 46, `app` 25, `config` 14, `export` 7, `key_files` 12, `lifecycle` 18, `membership` 7, `profile` 15, `round3` 20, `secrets` 2, `setup` 12, `sign_audit_backup` 15, `status_and_errors` 10, `tenant` 30, `url` 6, doctests 29 (+ the empty binary suite) |
| Mutations | 9 tried, 9 caught, all reverted (table above) |

---

## Not done

- Nothing in my file list is unfinished.
- Tests ran only against the stand-in gate, stub pod and scripted controller. Wave 2 still has to run against the real controller routes, gate and pod server, as plan §5.2 says.
- One test build early on went into the shared `target/` directory by mistake, because a shell chain that set the target directory failed. It changed no files. Every check above used this part's own target directory.

## Needs the lead

Nothing blocks me.

**Contract reading to ratify, or to log under "Contract changes":** decision 3. The contract's text copies inherited rules "that have `acl:default` on the ancestor". The client goes further in two ways:

- it copies any inherited rule whose `acl:default` covers the container (equal to it, or a containing path, which is how the pod server matches `acl:default`);
- it copies a rule whose `acl:default` targets lie only beneath the container, with those targets unchanged.

Both follow the contract's "preserves every principal's effective access and never widens it" and the pod server's `path_matches`. The E3b.7 end-to-end author should build from this reading, not the literal one.

**Source reads for wave 2.** Both were read, not observed.

- The pod-root ACL the pod server writes at provisioning (`/_admin/provision`, solid-pod-rs-server `lib.rs` around line 5685) has one `<#owner>` authorisation. It uses relative `</pods/<pk>/>` targets and only `acl:agent`, `acl:accessTo`, `acl:default` and `acl:mode`. The client evaluates all of it, so a real install does not exit 44 on it.
- The pod server's `PUT` of `/pods/<pk>/<container>.acl` checks write authorisation, then runs the lockout guard. The guard requires the caller's own Control over the protected resource, which is the path without the trailing slash. It then validates the RDF body and checks the precondition. None of these steps reads whether the container exists, and the ACL file sits in the pod root, which does exist. So an install that grants a container no job has created yet should be accepted. Wave 2 should confirm this against the real server.

**Route-table interpretations** the controller engineer (D) should confirm:

1. **The manifest comes from the catalogue.** `CreateInstallationResponse` carries no name, version, image ID or containers. The client reads them from `GET /api/v1/catalogue` before `POST /installations` and renders the grant from those containers. This assumes an application ID's manifest never changes, which holds because a new version is a new application.
2. **`app_did` for cleanup.** After withdraw, the client reads `GET /api/v1/installations/<id>` and takes `app_did` from it. A withdrawn installation's view must keep `app_did`. When it is `null`, the client treats every pending container as clean without touching the pod, since no grant naming a key could have been written.
3. **One container per cleanup report.** Each `POST …/cleanup` names a single container with a fresh operation ID. The controller must accept a partial list and answer `grant: "withdrawn"` with the remaining `cleanup_pending`, then `cleanup_reported` when it is empty. The client never reports a container that the view does not list as pending.
4. **Consent uses a fresh operation ID** and always `read_back: true`. Retrying a lost consent answer is not automatic: the client tells the person to run `app show`.
5. **Tenant answers are checked.** The client refuses (exit 7) an installation view whose `installation` or `owner` differs from what it asked for, and a tenant list that holds another owner's installation.
6. **Error bodies on tenant routes must be the envelope.** The client reads them as admission routes, and a body that is not the envelope is exit 5. `error.field` is shown as a detail line.
7. **`JOB_ONLY_CODES`.** If any route a person calls can answer one of these twelve codes, it will exit 21 with no hint. In particular the runner's `container_identity_conflict` and `create_expired` must not reach a tenant or administrator answer.
8. **For the release notes (wave 5): exit 41 covers two codes**, `image_absent` and `image_has_volumes`, as plan §3.11 says. The JSON `error.code` still tells them apart.
