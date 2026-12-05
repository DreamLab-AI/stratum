# Step 3b-3 wave 1, engineer C: client and deployment

Date: 2026-12-05. Baseline `7edb798`. Plan: [`step-3b3-plan.md`](step-3b3-plan.md) §3.7 and §3.9, row C of §6.2.

Status in one paragraph. `stratum-node-cli` builds, lints, tests and documents clean, with the three new commands, exit codes 47 to 50, the workspace lines of `app install` and `member show`, and the 503-at-consent handling. `no_step_3a_error_code_is_unknown_to_the_client` passes. The workspace override, the label, the host script's three gaps, the READMEs and the Compose tests are in. Nothing was run against the real controller, the host script was not run, and Docker was not used. Three things need the lead's eye before the release: the client crate's README (not in my row), one plan question that changes a wire behaviour (the consent's operation ID, question 1), and one formatting run that reached files I do not own (§6).

---

## 1. What other crates see

### 1.1 `stratum-node-cli`: public items added

```rust
pub const WIPE_REQUEST_TIMEOUT: Duration;          // 40 minutes
pub const WORKSPACE_STATEMENT: &str;               // "the exact size is given after consent. Workspaces are not backed up, and the operator can read them."
pub struct WipeWorkspaceOptions {
    pub member: Option<DidNostr>,
    pub slot: Option<String>,
    pub quarantined: bool,
    pub operation_id: Option<String>,
    pub confirmation: Confirmation,
}
impl Session {
    pub fn member_wipe_workspace(&self, options: &WipeWorkspaceOptions) -> Result<u8, CliError>;
    pub fn workspace_list(&self) -> Result<u8, CliError>;
    pub fn workspace_reinstate(&self, slot: &str, operation_id: Option<&str>, confirmation: Confirmation) -> Result<u8, CliError>;
}
pub mod exit {
    pub const WORKSPACE_PRESENT: u8 = 47;
    pub const WORKSPACE_IN_USE: u8 = 48;
    pub const WORKSPACE_WIPE_INCOMPLETE: u8 = 49;
    pub const WORKSPACE_MISMATCH: u8 = 50;
}
```

Each has rustdoc with a compiling example. `CliError::hint` answers for the four new codes, and its text for `workspace_unavailable` and `runner_unavailable` changed. `CliError::details` now also carries a blocked wipe's entries.

### 1.2 What the client sends (the controller, engineer B, depends on these)

| Command | Request | Body, byte for byte |
|---|---|---|
| `member wipe-workspace <did>` | `POST /api/v1/members/<pk>/wipe-workspace` | `{"operation_id":"…","slot":null,"quarantined":false}` |
| `member wipe-workspace <did> --slot slot1` | the same route | `{"operation_id":"…","slot":"slot1","quarantined":false}` |
| `member wipe-workspace <did> --slot slot2 --quarantined` | the same route | `{"operation_id":"…","slot":"slot2","quarantined":true}` |
| `member wipe-workspace --slot slot2 --quarantined` | `POST /api/v1/workspace/slots/slot2/wipe` | `{"operation_id":"…","slot":null,"quarantined":true}` |
| `workspace reinstate slot1` | `POST /api/v1/workspace/slots/slot1/reinstate` | `{"operation_id":"…"}` |
| `workspace list` | `GET /api/v1/workspace/slots` | none |

- Every request is signed by the administrator. No body carries `node`, as the wave 0 types have none.
- Both wipe forms use `post_with_timeout` of 40 minutes. A quarantined wipe first sends one `GET /api/v1/workspace/slots`.
- A slot name is checked as `slot` and one to three digits before it goes into a path.
- **A blocked wipe.** The client reads `error.errors` as a list of `WipeBlockedEntry` (`{"path", "reason"}`) when `error.code` is `workspace_wipe_incomplete`, and prints each as `path: reason`. The list must be inside `error`.
- **Create answer.** `workspace_min_usable_bytes` is read when present and shown before consent. Absent, the client says the node did not state a size and goes on.
- **Consent.** The consent's operation ID is no longer random. It is `consent-` and 32 hex digits of a SHA-256 over the create's operation ID, so the same `--operation-id` gives the same consent body, byte for byte. See question 1.
- **Consent answer.** `workspace: {slot, usable_bytes}` prints the slot; `workspace: null` for a workspace installation prints that none could be prepared, exit 0.

### 1.3 Deployment: what the runner is started with

- Base file: one new key on `runner`, `labels: {org.stratum.runner: ${STRATUM_NODE_DID:?…}}`. Nothing else changed; no slot flag.
- Override (`deploy/tenant-compose.workspace.yml`): the same label; the base command word for word, then `--workspace-root /run/workspaces --workspace-source ${STRATUM_WORKSPACE_ROOT:?…} --slots=${STRATUM_SLOTS:?…}`; one bind, `${STRATUM_WORKSPACE_ROOT:?…}` at `/run/workspaces`, read-write, long form, `create_host_path: false`, `propagation: rslave`.
- Two new variables in the tenant env file: `STRATUM_WORKSPACE_ROOT` and `STRATUM_SLOTS` (slot names, comma-separated).
- Host script output: the overhead is now `overhead <bytes> bytes (<per cent>%)`. Anything that parses the old line needs the new shape.

---

## 2. Expectations and their tests

### 2.1 Client (`crates/stratum-node-cli`)

`tests/workspace.rs` (new, 15 tests) runs the built binary against the crate's fake loopback node and stand-in gate.

| Expectation | Test | What it shows |
|---|---|---|
| E3b.29 | `e3b_29_wipe_workspace_prints_the_result_and_maps_each_code` | "wiped slot1: 1234 entries removed"; the exact body; signed; `workspace_in_use` 48, `workspace_mismatch` 50, `conflict` 14, `runner_unavailable` 45, `not_found` 13 |
| E3b.29 | `e3b_29_a_blocked_wipe_exits_49_and_prints_each_entry` | Exit 49; each entry as `path: reason`; a control sequence in a file name is escaped; the JSON error report carries the entries |
| E3b.29 | `e3b_29_a_quarantined_slot_is_shown_then_wiped_on_the_slot_route_or_the_members` | The list is read and the cause and marker shown first; the slot route without a DID, the members route with one; `--json`; an answer for another slot is refused (exit 7) |
| E3b.29 | `e3b_29_a_wipe_asks_first_and_sends_nothing_that_names_no_slot` | Without `--yes` and no terminal: exit 6, nothing sent; eight malformed command lines exit 64 with no request at all |
| E3b.29 | `e3b_29_a_wipe_outlasts_the_ordinary_request_timeout` | A node that holds the request 32 s is still answered (every other request gives up at 30 s); the constant is 40 minutes |
| E3b.29 | `e3b_29_workspace_present_is_exit_47_at_invite_and_at_join` | `invite create` and `join` both exit 47; the hint names `member wipe-workspace` |
| E3b.28 | `e3b_28_workspace_list_prints_one_line_per_slot` | The exact line for an assigned, a free, a quarantined and a wipe-begun slot; `--json` is the node's answer; an empty list; `wiping` |
| E3b.28 | `e3b_28_workspace_reinstate_prints_the_owner_and_generation` | "slot1 is assigned to <did> generation 3"; the exact body; `workspace_mismatch` 50; an answer for another slot or state is refused |
| E3b.28 | `e3b_28_member_show_has_a_workspace_line` | Slot, state and usable bytes; a departed member's `wipe_pending` slot; no size; no slot |
| E3b.28 | `e3b_28_install_states_the_least_usable_size_before_consent_and_the_slot_after` | The size and "not backed up" line comes before the active line and the slot line after; the create carries `workspace: write`; `--json` |
| E3b.28 | `e3b_28_an_install_with_no_slot_prepared_says_so_and_succeeds` | `workspace: null` prints the notice and exits 0; a node that states no size; an install without a workspace says nothing of slots |
| E3b.28 | `e3b_28_a_503_after_a_recorded_consent_keeps_the_grants_and_exits_45` | Exit 45; "consent recorded"; the grant stays, nothing deleted. The same command again writes nothing to the pod, sends the same consent byte for byte, and exits 0 |
| E3b.28 | `e3b_28_a_503_from_the_signer_after_a_recorded_consent_exits_46_and_says_so_in_json` | The same for `signer_unavailable`: exit 46, the message in the JSON report |
| E3b.28 | `e3b_28_a_503_before_consent_was_recorded_keeps_the_grants_and_asks_for_a_resend` | Exit 45; "was not recorded"; the grant stays. The same command again succeeds, and the ACL holds the grant once |
| E3b.28 | `e3b_28_only_a_4xx_refusal_of_consent_removes_what_was_written` | A 409 at consent removes the ACL (exit 42); a 503 of another kind leaves it and says the outcome is unknown |

Unit tests: `src/workspace.rs`, three (each wipe form's route and retry flags; what names nothing to wipe is a usage error; the slot-name grammar, including `slot1/..` and a full-width digit). `src/app.rs`, two (the consent ID is derived, stable, distinct from the create's and valid for the longest create ID; the preview line).

Existing tests changed: `tests/lifecycle.rs`, one line: the count of person-facing codes is 15, with the four names added to its message.

How "the node committed, then answered 503" is played: the stand-in gate has no such mode and is not my file, so `tests/workspace.rs` puts a small relay in front of it. The relay passes every request and answer through unchanged, except a consent the gate accepted: the gate has then recorded it, and the client is answered 503. The rerun goes to the gate directly, which answers a repeated operation ID only for the same route and bytes, so the test also proves the derived consent ID.

### 2.2 Deployment

`crates/stratum-e2e/tests/e2e/compose.rs`: 14 tests added, 55 pass under the `compose` filter.

| Plan §3.9 rule | Tests |
|---|---|
| The override's command is the base command plus exactly the three flags | `e3b_33_workspace_override_adds_only_the_workspace_root_and_its_flags`; refusals: `…_an_override_command_that_drifted_from_the_base`, `…_an_override_with_other_flags`, `…_an_override_whose_slots_may_be_unset` |
| The workspace bind is long form, `create_host_path: false`, `propagation: rslave` | the same positive test; refusals: `…_a_workspace_bind_without_rslave`, `…_a_workspace_bind_creating_the_host_path`, `…_a_workspace_bind_that_is_not_the_named_root` |
| The override adds nothing else | `e3b_33_the_runner_with_the_override_has_exactly_four_mounts`; refusal: `…_an_override_that_adds_anything_else` |
| No service of the node project mounts the workspace root | the positive test; refusal: `…_a_node_service_mounting_the_workspace_root` |
| The label, in the base file too; the base file has no slot flag | `e3b_33_tenant_compose_runner_matches_contract` (extended); refusals: `…_runner_without_its_label`, `…_a_slot_flag_in_the_base_file` |
| No Dockerfile build line carries `--features` or `--all-features` | `e3b_29_no_dockerfile_build_line_turns_a_feature_on`; refusal: `e3b_29_check_refuses_a_build_line_with_a_feature` |

Each refusal applies one change to the real file and requires the check to name it, as the file's existing tests do.

**Host script.** There is no harness for it, and it was not run. The three changes:

- `undo`: before `markers/` is removed, `clear_runner_scratch` deletes `markers/reports/*.json` and `markers/.tmp-*` and removes `markers/reports/`. It acts only when nothing else is in `markers/`, so it never deletes a marker.
- `add-slots` ends, on both its "done" and its "nothing to do" paths, by printing `STRATUM_WORKSPACE_ROOT`, `STRATUM_SLOTS` as the comma-separated names, the Compose command with the override, and the value `limits.workspace_bytes_per_tenant` must have.
- The slot line prints the overhead in bytes and per cent.

The two new functions were lifted out of the script, with five one-line helpers, into a scratch harness and exercised as an unprivileged user on a temporary directory. Eight cases for the clearing step: scratch only (cleared, `markers/` left empty); a marker present (nothing touched); an unknown file in `reports/` (nothing touched); `reports` a symbolic link (nothing touched, the target kept); an empty `markers/` (silent); a `.json` symbolic link (the link removed, its target kept); a dry run (three "would run" lines, nothing changed); a directory named like a report (nothing touched). The next-steps text was printed once with stub values. This is not a test in the repository.

---

## 3. Checks run

All with a private target directory.

| Check | Result |
|---|---|
| `cargo fmt -p stratum-node-cli -- --check` | clean |
| `cargo clippy -p stratum-node-cli --all-targets --locked -- -D warnings` | clean |
| `cargo test -p stratum-node-cli --locked --no-fail-fast` | 298 passed, 0 failed (unit 51, integration 208 across 15 files, doctests 39) |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-node-cli --no-deps --locked` | no warnings |
| `cargo test -p stratum-e2e --locked compose` | 55 passed, 0 failed |
| `rustfmt --edition 2021 --check crates/stratum-e2e/tests/e2e/compose.rs` | clean |
| `bash -n deploy/host/stratum-host.sh` | no error |
| `shellcheck` | not installed here; not run |

`cargo clippy -p stratum-e2e --all-targets --locked -- -D warnings` fails with nine errors, all in `tests/e2e/support/work.rs` and `support/binaries.rs` (unused functions and one unused `self`): engineer W's files, whose callers arrive in wave 2. None is in `compose.rs`. The e2e crate compiled every time I built it.

---

## 4. Plan questions

Each is the reading taken, with the reason.

1. **The consent's operation ID is derived, not random.** The plan says a rerun of `app install` with the same operation ID finishes a consent the node recorded. The controller answers a resent consent from its stored response only for the same operation ID, and the client drew a fresh random one for every run, so a rerun could never attach. The consent ID is now `consent-<32 hex of SHA-256("stratum app install consent\n" + create ID)>`, through core's `Sha256Digest`. It is 40 characters, inside the 64 allowed, and differs from the create's ID, which the node bound to the create. This changes what an existing client sends.
2. **A continued run that finds the installation `active` writes nothing.** After the create answer, and only when `--operation-id` was given, the client reads the installation. If it is `active`, an earlier run's consent stands: the client skips the preview, the prompt and every ACL write, and sends the same consent again for the node's answer. Without this the rerun would stop at "no longer pending_consent" and remove nothing but also finish nothing. A run with a random operation ID cannot be a continuation, so it makes no extra request.
3. **Exit 45's "the client says which" is in the error message**, not a separate note: `runner_unavailable: <the node's message>; consent recorded; the node is still preparing the workspace. The ACLs were kept: run … again with --operation-id … to finish`. So it is in the `--json` error report too. Other states have their own sentence: `pending_consent` ("was not recorded and nothing was committed"), any other state, and a read that failed.
4. **After a 503 with nothing committed, the grant stays in the ACLs**, as the plan says. The installation is then `pending_consent` with ACLs that name its key. The key is not enabled, so the grant is inert, and `app withdraw` removes it. Worth stating in the contract.
5. **The slot route's body is `WipeWorkspaceRequest` with `"slot":null`.** The plan writes the body as `{operation_id, quarantined: true}`, and wave 0 says the type serialises all three members. If B's route requires the member to be absent, or to equal the path, one of us changes one line.
6. **No `/readyz` call and no `node` member** in the three new requests. Every Step 3a administrator action reads `/readyz` to put the node's DID in its body; these bodies have none (wave 0, question 10). If the owner wants a wipe bound to its node, the client needs the read back.
7. **A quarantined wipe reads the slot list first** and shows the cause and whom the marker names, before it asks. The contract's row 6 says the administrator acts "after reading what the marker names"; this puts that in front of the prompt. One extra signed `GET`.
8. **The preview line begins `workspace:` in lower case**, as every other preview line does, where the plan writes "Workspace:". The rest of the sentence is the plan's.
9. **`workspace_unavailable`'s hint** no longer says "in this release no slot exists at all".
10. **`STRATUM_SLOTS` means two things.** The host script reads it as a count; the plan gives the Compose override the same name for the list of names. They live in different env files, and the READMEs, the example and the override's header say so. A different name for one of them would be safer; I kept the plan's.
11. **The override sets no project `name`**, so the base file's, or `COMPOSE_PROJECT_NAME`, stands. A test refuses one.
12. **The Dockerfile rule covers every `RUN` that calls cargo**, `install` as well as `build`, and `-F` as well as the two long flags.
13. **`add-slots` also prints `STRATUM_WORKSPACE_ROOT` and the size the node must be set to**, beyond the two things the plan names. This closes gap (c) of the plan's §1 as far as a message can.

---

## 5. Needed from others

1. **B (controller).**
   - Answer a consent sent again with the same operation ID and bytes, also once the installation is `active`, with `workspace` filled in once the slot is assigned (question 1).
   - Put a blocked wipe's entries in `error.errors`, each `{"path", "reason"}`.
   - Accept `"slot":null` on `POST /api/v1/workspace/slots/{slot}/wipe` (question 5).
2. **The lead: `crates/stratum-node-cli/README.md` is not in my row and is now out of date.** It is the published crate's README and lists commands and exit codes. It needs `member wipe-workspace`, `workspace list`, `workspace reinstate`, the workspace lines of `app install` and `member show`, and exit codes 47 to 50 with 45's new meaning.
3. **The lead: other documents that list exit codes or commands** and were not touched: anything under `docs/`, and the contract (rows for questions 1, 2 and 4).
4. **The lead: `deploy/examples/host.env.example`** is not in my row. It has no slot variables (`STRATUM_SLOT_DIR`, `STRATUM_WORKSPACE_ROOT`, `STRATUM_SLOTS` as a count, `STRATUM_USABLE_SIZE`). The READMEs give them as command-line arguments.
5. **Whoever next edits `tests/gate_support`:** a "record the consent, then answer 503" mode there would replace the relay in `tests/workspace.rs`. The shared error envelope in `src/wire.rs` requires `message` on each entry of `errors`, so it cannot read a blocked wipe; the wipe commands read their own. If a tenant route ever answers `workspace_wipe_incomplete`, `src/gate.rs` needs the same.
6. **W:** the nine lint errors in the e2e support files (§3), and §6 below.

---

## 6. Unfinished, and said plainly

- **A formatting run reached files I do not own.** I ran `cargo fmt -p stratum-e2e` once, which formats the whole crate, not only `compose.rs`. W's `tests/e2e/support/binaries.rs` was modified in the checkout at the time, and other support files may have been. If any was unformatted, my run rewrote it; formatting only, but W should reread those files before editing. After that I formatted `compose.rs` alone.
- **Nothing was tested against the real controller.** The routes were being built at the same time. The client's tests prove what it sends and how it reads each answer, from the plan's §3.6.5 and the wave 0 types.
- **The 40-minute timeout is shown only to outlast 30 seconds.** The test holds a request for 32 s. Nothing here waits 40 minutes.
- **The host script was not run**, as briefed. `bash -n` passes; `shellcheck` is not installed. The scratch harness of §2.2 covers two functions, not the script.
- **`propagation: rslave` on a rootless daemon is unproven** (the plan's risk 9). The host README lists it under "Not verified" with the fallback.
- **No advisor consultation was held** before declaring done: no advisor tool was available in this session. The same for a message tool: this report and my final reply are the only channel I had.
- Nothing was committed, staged or stashed; no branch or worktree was made; no `Cargo.toml` or `Cargo.lock` was edited; no dependency was added.

Files changed. Client: `src/{exit.rs, error.rs, app.rs, lifecycle.rs, admin.rs, join.rs, lib.rs, main.rs}`, `src/workspace.rs` (new), `tests/workspace.rs` (new), `tests/lifecycle.rs` (one line). Deployment: `deploy/tenant-compose.yml`, `deploy/tenant-compose.workspace.yml` (new), `deploy/README.md`, `deploy/host/{stratum-host.sh, README.md}`, `deploy/examples/{tenant.env.example, README.md}`, `crates/stratum-e2e/tests/e2e/compose.rs`.
