# Step 3b-2, wave 1, engineer D: controller catalogue and installation routes, gate tenant forwarding

Date: 2026-12-05. Contract: `docs/expectations/step-3b.md` revision 2 ("Catalogue", "The manifest", "Installation", "The offered grant", "Consent", "Withdrawal, step by step", "Grant", "Application", "Restore", the administrator and tenant route tables, "Gate decisions" step 1; E3b.4a, E3b.5, E3b.6, E3b.24, E3b.28a). Plan: `docs/evidence/step-3/step-3b2-plan.md` §3.5, §3.6, §3.8, Q6, Q11, Q12, Q15, Q18, Q19, row D of §5.2, §5.6, §7 risks 3 and 4. Authorities on what exists: the four wave-0 reports and the wave-1 reports of F (enforcement) and G (client).

Status: **done** for every file this part owns, except the server-start call that finishes rows without a key, which needs a wave-0 file ("Not done", "Needs the lead" 2). One existing gate test fails by design (`s24`, "Needs the lead" 3).

Files (all mine): `crates/stratum-controller/src/api/catalogue.rs`, `crates/stratum-controller/src/api/installations.rs`, `crates/stratum-controller/tests/step3b2/api.rs`, `crates/stratum-gate/src/handler.rs`, `crates/stratum-gate/tests/gate/tenant.rs` (new), the line `mod tenant;` in `crates/stratum-gate/tests/gate/main.rs`, and, as the addendum allows, the removal of the inner `#![allow(dead_code)]` in `crates/stratum-controller/src/work/parts.rs`'s `mod views` (nothing else in that file). `api/lifecycle.rs` was **not** changed (see "Decisions" 1 and "Needs the lead" 1). No `Cargo.toml` or `Cargo.lock` was edited.

---

## What other crates see

### Routes: exact request and answer JSON

Every error body on these routes is the standard envelope `{"error":{"code":str,"message":str}}`; the one addition is `"field":str` on 400 `invalid` (manifest). Every `POST` body is node-core's request type with `deny_unknown_fields`: an unknown member, a missing member or a wrong type is 400 `bad_request`. Every `POST` is idempotent: the same event is answered from the replay table, and the same `operation_id` with the same body from the store's replay binding; the same `operation_id` with another body is 409 `conflict`.

**Administrator routes** (loopback API, signed by the bound administrator; any other signer 403 `forbidden`):

| Route | Request body | Answer (200) | Refusals |
|---|---|---|---|
| `POST /api/v1/applications` | `{"operation_id":str,"manifest":{…manifest…}}` | `{"application":"<32 hex>","state":"approved","image_id":"sha256:<64 hex>"}` | 400 `invalid` + `field` (manifest; message names the rule); 409 `image_absent`; 409 `image_has_volumes`; 503 `runner_unavailable` (no runner, runner unreachable, or any runner refusal) |
| `GET /api/v1/applications` | — | `{"applications":[{"application":str,"state":"approved"\|"withdrawn"\|"disabled","manifest":{…},"image_id":str,"approved_at":int,"installations":int}]}` | — |
| `POST /api/v1/applications/{id}/withdraw` | `{"operation_id":str}` | `{"state":"withdrawn"}` | 404 `not_found` (unknown or malformed id); 409 `conflict` (`application is <state>`) |
| `POST /api/v1/applications/{id}/approve` | `{"operation_id":str}` | `{"state":"approved"}` | as above |
| `POST /api/v1/applications/{id}/disable` | `{"operation_id":str}` | `{"state":"disabled"}` | as above |
| `GET /api/v1/installations` | — | `{"installations":[InstallationView…]}` (every installation) | — |

**Tenant routes** (`tenant.sock`, reached through the gate; signed by the member over `<canonical_origin><path>`). Who may call: the signer must be an `active` member (a `suspended` one 403 `suspended`, anyone else 403 `forbidden`); on a route naming an installation the signer must also be its owner (another key, the administrator's included, 403 `forbidden`) in the member's current generation (an earlier generation's installation is 404).

| Route | Request body | Answer (200) | Refusals besides the above |
|---|---|---|---|
| `GET /api/v1/catalogue` | — | `{"applications":[{"application":str,"manifest":{…}}]}` (approved only) | — |
| `POST /api/v1/installations` | `{"operation_id":str,"application":"<32 hex>","schedule_secs":int,"workspace":"none"\|"read"\|"write"}` (`workspace` optional, default `none`) | `{"installation":str,"app_did":"did:nostr:<hex>","grant":{"turtle":str,"sha256":"<64 hex>","containers":[{"path":str,"turtle":str,"sha256":str}]},"state":"pending_consent"}` | 400 `bad_request` (schedule not 0 or 300–604800; workspace above the manifest's); 409 `application_unavailable` (unknown, withdrawn or disabled application); 409 `workspace_unavailable` (any workspace but `none`); 503 `signer_unavailable` (the row is committed; a resend finishes it); 409 `conflict` if the installation was withdrawn before its key existed |
| `GET /api/v1/installations` | — | `{"installations":[InstallationView…]}` (the signer's, current generation) | — |
| `GET /api/v1/installations/{id}` | — | `InstallationView` | 404; 403 |
| `GET /api/v1/installations/{id}/jobs` | — | `{"installation":str,"jobs":[{"job":str,"period":int,"state":str,"attempts":int,"created_at":int,"next_eligible_at":int\|null,"outcome":str\|null,"resource":str\|null,"sha256":str\|null,"length":int\|null,"exit_code":int\|null}]}` (newest period first) | 404; 403 |
| `POST …/{id}/consent` | `{"operation_id":str,"grant_sha256":"<64 hex>","read_back":true}` | `{"state":"active","workspace":null}` | 400 (`read_back` not `true`); 409 `conflict` (hash is not the offered one; installation not `pending_consent`; no key yet); 409 `workspace_unavailable`; 503 `signer_unavailable` (committed, enable not yet confirmed; a resend answers once confirmed) |
| `POST …/{id}/run` | `{"operation_id":str,"period":int}` | `{"job":"<32 hex>","state":"pending"}` (or the period's existing job and its state) | 409 `conflict` (installation not `active`) |
| `POST …/{id}/withdraw` | `{"operation_id":str}` | `{"state":"withdrawn","authorisation":"enforcing"\|"enforced","cleanup_pending":[str]}` | 409 `conflict` (already `withdrawn` or `removed`) |
| `POST …/{id}/cleanup` | `{"operation_id":str,"containers":[str],"read_back":true}` | `{"grant":"withdrawn"\|"cleanup_reported","cleanup_pending":[str]}` (`cleanup_reported` once none is left) | 400 (`read_back` not `true`; a container the installation never granted); 409 `conflict` (installation not `withdrawn`; nothing named is pending) |
| `POST …/{id}/resume` | `{"operation_id":str}` | `{"keys":"enabled"\|"disabled"\|"destroyed"}` | 409 `conflict` (installation not `active`; key carries no `restore`; no key) |

`InstallationView` is node-core's: `{"installation","application","owner":"did:nostr:…","state","generation","schedule_secs","workspace","app_did":did|null,"created_at","activated_at":int|null,"withdrawn_at":int|null,"key_reasons":[str],"grant","cleanup_pending":[str],"enforcement":{"authorisation","keys","work"}|null,"jobs":{"pending","running","succeeded","failed","cancelled","conflict","skipped"}}`. `enforcement` is engineer F's `views::installation_parts`: an object on a node with work for a `withdrawn` or `removed` installation or one of a `disabled` application, otherwise `null`. A withdrawn installation keeps `app_did`.

### The gate (`crates/stratum-gate/src/handler.rs`)

A tenant route path (unchanged grammar: `/api/v1/catalogue`, `/api/v1/installations`, `/api/v1/installations/<id>`, `/api/v1/installations/<id>/<action>`, segments of `a-z0-9-`, no query) is now forwarded to `tenant.sock`. Refusals, in order, each logged with its decision:

1. the proxy listener: 403 `app_forbidden` (`proxy_tenant_forbidden`, as in 3b-1);
2. a claimed author that is a listed application key or a key listed in both roles: 403 `app_forbidden` (`app_on_tenant`, as in 3b-1);
3. a method the path does not take: 405 `method_not_allowed` with `Allow: GET` (catalogue) or `Allow: GET, POST` (the installation paths); `HEAD` included;
4. the directory lease has run out: 503 `gate_unavailable` (`lease_expired`);
5. no well-formed `Authorization`, or a claimed author whose directory state is not `active`: 403 `suspended` for `suspended` (`suspended_requester`), 403 `forbidden` otherwise (`not_member`);
6. `Content-Length` over 64 KiB (`MAX_ADMISSION_BODY_BYTES`): 413 `payload_too_large`.

Then the request goes to `tenant.sock` with `Authorization`, `Content-Type` and `Content-Length` only, and the answer is relayed exactly as an admission route's (`forward_to_controller`, now shared by both). The gate does not verify the signature on tenant routes, as on admission routes; the controller does. No other gate behaviour changed.

### Functions other controller parts may call

```rust
// api/installations.rs
pub(crate) fn finish_unkeyed(app: &App, owner: Option<DidNostr>, origin: &str, now: UnixTime);
```

Finishes every installation still without a key (of one owner, or of everyone with `None`): takes each owner's lock, then the writer lock, one owner at a time, and runs the key step. Call it on a blocking thread with neither lock held and outside `Core`; `origin` is the canonical origin. The member's list and show call it for their own rows; the one call at server start is the lead's ("Needs the lead" 2).

### Wake-ups sent

| After | Cause |
|---|---|
| a fresh consent | `Installation { installation, owner }` and `Jobs` |
| a fresh run | `Jobs` |
| a fresh withdrawal | `Installation { installation, owner }` (plus `signer.request_sync()`) |
| a fresh application disable | `Application(id)` (plus `signer.request_sync()`) |

Each is sent after the commit, with `Core` released. No route stops a container, closes a window or waits on the runner beyond approval's one image query.

### Engineer F's views, now called

- `views::installation_parts` for every `InstallationView` (both lists and show).
- `views::withdrawal_authorisation(app, id, reservation.next_rev())` for `WithdrawResponse.authorisation`, inside the store's `respond`, under the reservation that then publishes that revision.
- `views::record_application_floor(app, id, reservation.next_rev())` after a fresh disable, before the revision is published.

The inner `allow(dead_code)` on `mod views` is removed.

---

## Decisions I took

1. **Lock order in my routes: owner lock → writer lock (create only) → `Core` → directory reservation.** The brief puts the reservation before `Core`, but every existing holder of both takes `Core` first: `api/lifecycle.rs` (suspend, resume, remove), `quota.rs::record` (not owned by anyone in this wave), and `directory::Directory::reserve`'s own documentation ("the order is always core, then directory"). No code holds the directory state mutex and then takes `Core` (`api/gate.rs::answer` receives a copy of the state). Taking the reservation first in my routes, or reordering `lifecycle.rs` alone, would create the inversion the brief warns of against `quota.rs`. So I kept `lifecycle.rs` as it is and took the reservation after `Core`, which is consistent with all existing code. Details under "Needs the lead" 1.
2. **The signer for the owner lock is read with `RequestCtx::verified_signer`** (signature verified, freshness aside) before any lock, so a stale resend still reaches the replay lookup. A request that does not verify gets the normal 401 and takes no lock.
3. **The create's stored response is the intent, not the answer.** The store commits the row before the key exists, so `respond` stores `{"installation":"<id>"}`. Every path (fresh, a resend by event ID, a resend by operation ID) runs the same "finish the key, then answer from the rows" step, so a resend after a missed signer finishes the row and answers the same installation (store report, decision 2). The answer's `state` is the installation's current state.
4. **`Core` is released around the signer's `create_key`**, with the owner and writer locks still held. If the key is made but the attach fails, `signer.request_sync()` lets the key reconcile destroy the unnamed key once the writer lock is released.
5. **Rows still without a key are finished lazily** by the member's create resend, list and show (`finish_unkeyed`), because no file I own runs at server start. The contract says "a restart finishes a row that has no key"; that one call is the lead's ("Needs the lead" 2).
6. **Consent answers only after the key is confirmed enabled** (`signer_client::key_unsettled` false) on the fresh path *and* both resend paths. If the signer does not confirm, the commit stays, the answer is 503 `signer_unavailable` (not stored), the key sync worker keeps trying, and a resend answers 200 once confirmed. Confirmation uses the existing `SignerBridge::sync_owner_keys`, under `Core`, as member resume already does. When the key sync worker confirms the key after a 503 (or after a resume whose sync failed), `keysync::reconcile_now` publishes the revision itself, because `app_keys` changed, so the key still reaches the directory without a resend.
7. **Consent and cleanup store the `Authorization` header text verbatim as "the signature event"** (`Nostr <base64 of the event>`). It is lossless; decoding would need `base64` as a normal dependency of the controller, which it does not have.
8. **Invalid manifest: 400 `invalid` with `error.field`** (plan Q6 (d)), the message naming the rule (`ManifestRule::as_str`) and the field, never a value. `ApiError::invalid` is 422 with `errors`, so the envelope is built in my file.
9. **Two new codes, both 503:** `runner_unavailable` (approval with no runner, an unreachable runner, or any runner refusal; the runner's own code is never passed on, so `container_identity_conflict` and `create_expired` cannot reach an answer) and `signer_unavailable` (create or consent whose signer step did not finish; the commit stays).
10. **The workspace step is one function, `workspace_slot`, used by create and consent.** In 3b-2 it refuses anything but `none` with 409 `workspace_unavailable` without asking the runner: 3b-2 has no slot methods, so the answer cannot depend on what the runner reports. 3b-3 replaces this one function. A workspace above the manifest's is 400 first.
11. **An unknown application at create is 409 `application_unavailable`**, the same as an unapproved one.
12. **An installation of the member's earlier generation is 404 to show and jobs**, and absent from the list (`installations_of(owner, generation)`): a later generation starts with no installations.
13. **`read_back` must be `true`** on consent and cleanup (400 otherwise), as the contract's bodies say.
14. **The catalogue is a tenant route only.** The administrator's routes are exactly the contract's table; `GET /api/v1/catalogue` on the loopback API is 404.
15. **Gate: the lease must be current before a tenant route is forwarded** (503 `gate_unavailable`, decision `lease_expired`), because the `active` check rests on the directory. The admission routes keep not checking it.
16. **Gate: the method check follows the application-key check**, so an application key gets `app_forbidden` whatever the method; `HEAD` is 405 (the contract lists `GET` and `POST`).
17. **Gate: a provisioned member is refused on tenant routes** (403): the contract says `active`. `Directory::requester` admits a provisioned key on its own pod and is not used here.
18. **A disabled application's floor is recorded after the commit, under the reservation** (`record_application_floor(app, id, next_rev)` then `publish`), so a refused disable records nothing. The withdrawal's `withdrawal_authorisation` must be computed inside `respond`, for the answer.

---

## Expectations

All mutations below were **run**: applied, the named test run and seen to fail at the line given, then reverted and the file checked by SHA-256 against a saved copy.

| ID | Tests | Mutation that fails them |
|---|---|---|
| E3b.5 (validation, image, nothing stored) | `api::e3b_5_approval_refuses_each_invalid_manifest_and_image_and_stores_nothing` (20 manifest cases, each checked against node-core's own `field` and rule; `image_absent`; `image_has_volumes`; runner down 503; audit length unchanged; a resend replays with the runner down) | Covered by node-core's validator tests (wave 0). Dropping the image query would fail it at `image_absent` (not run) |
| E3b.5 (withdraw, approve again, disable) | `api::e3b_5_withdraw_approve_again_and_disable_follow_the_application_table` | Not run; disabling without the store transition fails the `application` reason assertion |
| E3b.6 (controller: only the owner; suspended 403; no administrator route) | `api::e3b_6_only_the_owner_acts_on_an_installation_and_no_administrator_route_does` | ✔ **M1** `require_active_member` always `Ok`: fails at the suspended member's `403 suspended` (api.rs:562; the store's own guard answers `forbidden`). ✔ **M2** `owned` without the owner comparison: fails at "GET … by another key" (api.rs:499) |
| E3b.6 (create, offered grant, consent with confirmed key) | `api::e3b_6_create_offers_the_grant_and_consent_answers_once_the_key_is_confirmed` | ✔ **M3** consent answering without waiting for the confirmation: fails at "confirmed before the answer" (api.rs:654) |
| Contract, Installation (intent first; resend finishes) | `api::e3b_6_a_create_the_signer_misses_is_finished_by_its_resend` | Not run |
| Contract, Schedule (manual run per period) | `api::e3b_6_run_creates_one_job_per_period` | Not run |
| E3b.28a (controller half) | `api::e3b_28a_a_workspace_request_is_refused_workspace_unavailable` | ✔ **M4** `workspace_slot` accepting every mode: fails at the 409 (api.rs:756) |
| E3b.24 (controller half) | `api::e3b_24_cleanup_stays_pending_per_container_across_a_restart_and_a_suspension` | Not run |
| E3b.4a (controller half) | `api::e3b_4a_resume_removes_restore_only_and_only_for_an_active_installation` (the restore's key marking stood in by the store call the restore makes) | Not run; the guard is the store's |
| E3b.6 (gate: only an active member) | `tenant::e3b_6_only_an_active_member_is_forwarded` | ✔ **G1** forwarding any non-suspended state (`_ => {}`): fails (a provisioned key forwarded). ✔ **G2** forwarding a suspended member: fails (forwarded, 200) |
| E3b.6 (gate: paths and methods) | `tenant::e3b_6_only_the_listed_paths_and_methods_are_forwarded` | Not run |
| E3b.6 (gate: forwarding, three headers) | `tenant::e3b_6_an_active_members_tenant_routes_are_forwarded_with_three_headers` | — |
| Gate decisions step 1 (64 KiB) | `tenant::e3b_6_tenant_bodies_have_the_64_kib_limit` | Not run |
| Gate (lease) | `tenant::e3b_6_an_expired_directory_lease_forwards_nothing` | Not run |

---

## Client reconciliation (engineer G's report, "Needs the lead", items 1–8)

| G's item | Here |
|---|---|
| 1. The manifest comes from the catalogue | Matches: an application's manifest never changes (a new version is a new application). |
| 2. A withdrawn installation's view keeps `app_did` | Matches (tested). `app_did` is `null` only for a row whose key was never made. |
| 3. One container per cleanup call, fresh operation ID; `withdrawn` with the rest, then `cleanup_reported` | Matches (tested). Several containers in one call also work. |
| 4. Consent with a fresh operation ID, `read_back: true` | Matches; `read_back: false` is 400. A consent resend after 503 `signer_unavailable` must reuse the **same** operation ID to get the stored answer; a fresh one is 409 (`installation is active`). |
| 5. Views name the installation and owner asked for | Matches. |
| 6. Error bodies are the envelope | Matches: every refusal on these routes is the envelope (`field` added only on 400 `invalid`). |
| 7. No `JOB_ONLY_CODES` in tenant or administrator answers | Matches: the runner's code is never passed on (decision 9). |
| 8. Exit 41 covers two codes | No change here. |

**Mismatches left:** `runner_unavailable` and `signer_unavailable` (decision 9) are not in `exit::for_server_code`, so the client exits 21 (`UNKNOWN_SERVER_ERROR`) for them. The client also documents `invalid` as HTTP 422; the manifest refusal is 400 `invalid` (plan Q6 (d)). The client maps by code, so the exit (17) is right; only its comment differs.

---

## Check results

All runs with this part's own target directory and the pinned pod server. The controller shares its crate with engineer E, who was still editing: E's files failed to compile or lint several times during this work, and each check below is the run after they compiled again.

| Check | Result |
|---|---|
| `cargo fmt -p stratum-controller -p stratum-gate -- --check` | clean |
| `cargo clippy -p stratum-controller -p stratum-gate --all-targets --locked -- -D warnings` | clean (gate; controller clean once E's files settled) |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-controller -p stratum-gate --no-deps --locked` | clean, 0 warnings |
| `cargo test -p stratum-gate --no-fail-fast --locked` | lib 35, bin 1, `gate` **100 passed, 1 failed**, `real_pod` 3, `wire` 5, doctests 7. The failure is `proxy_listener::s24_…` at proxy_listener.rs:355, the Step 3b-1 assertion that a member's tenant request is not forwarded ("Needs the lead" 3). This part's 5 new `tenant::` tests pass |
| `cargo test -p stratum-controller --no-fail-fast --locked` | lib 94, acceptance 87, real_pod 2, step2 90 (1 ignored), doctests 5 (1 ignored): all pass. `step3b2`: **36 passed, 10 failed**. All 9 of this part's `api::` tests pass (also run alone: 9 of 9). The 10 failures are E's 7 new `work::` tests, which E is still writing (five panic at work.rs:343, a test helper reading the audit; the others at work.rs:68 and :565), and F's 3 `enforce::` tests ("Needs the lead" 5). None of them calls a route of this part |
| Mutations | 6 run (M1–M4 controller, G1–G2 gate). Each failed its test, was reverted, and the file was checked by SHA-256 against the saved copy |

---

## Not done

- **The restart half of "a restart finishes a row that has no key".** `finish_unkeyed` exists and runs on the member's create resend, list and show. The one call at server start is in a file I do not own ("Needs the lead" 2). Until it is added, a row left without a key by a crash is finished when its member next touches it, not at the restart.
- **E3b.4a and E3b.5's "disable with a job running" end to end** are wave 2's. Here E3b.4a stands in for the restore's key marking with the store call the restore makes (`mark_all_app_keys_restored_with_operation`); the disable test checks the store effects and the wake, not the container stop, which is F's worker.
- **Mutations not run** for the rows marked "Not run" in the table above.
- **The `lifecycle.rs` reorder** was not made: it is not small and safe on its own ("Needs the lead" 1).

## Needs the lead

1. **Lock order: the code's order is `Core` → reservation, not the reverse.**
   - The brief and the wiring report put the directory reservation before `Core`. Every existing holder of both takes `Core` first:
     - `api/lifecycle.rs`: `suspend`, `resume` and `remove` (`let mut core = app.core();` then `pods.directory.reserve()`);
     - `quota.rs::record` (`app.core()`, then `pods.directory.reserve()`), which no wave-1 engineer owns;
     - and `directory.rs::Directory::reserve` documents "the order is always core, then directory".
   - No code takes the directory state mutex and then `Core`: `api/gate.rs::answer` is given a copy of the state.
   - Reordering `lifecycle.rs` alone would therefore create the very inversion the brief forbids, against `quota.rs`. I left `lifecycle.rs` unchanged and made my routes take `Core` then the reservation (withdraw, resume, application disable), so every holder agrees today. F's item 7 assumed the reverse in my routes; it does not apply.
   - If the lead wants the brief's order, one change must cover all of these together: `lifecycle.rs` (three handlers), `quota.rs::record`, the `reserve` documentation, and `api/installations.rs` and `api/catalogue.rs` (mine).
   - Related, existing: consent and resume call `SignerBridge::sync_owner_keys` under `Core`, as member suspend, resume and remove already do (F's item 8).
2. **Boot call for rows without a key.** Add one call at server start, on a blocking thread, after the first key reconcile: `crate::api::installations::finish_unkeyed(&app, None, &canonical_origin, app.clock.now())`. `api/mod.rs` declares `mod installations;` privately, so it also needs `pub(crate) use installations::finish_unkeyed;` (or the module made `pub(crate)`). Both files are wave 0's.
3. **An existing gate test fails by design: `crates/stratum-gate/tests/gate/proxy_listener.rs::s24_application_key_on_a_tenant_route_is_app_forbidden`.** It encodes Step 3b-1's "tenant routes are not forwarded":
   - line 355 asserts an active member's signed `GET` on the four tenant paths is 404 (now 200, forwarded);
   - line 366 asserts `tenant_requests()` is empty (now it holds the member's four requests).

   Its application-key assertions (403 `app_forbidden` on both listeners) and its lexical-prefix assertions (404) still hold. The replacement is: expect `r.status == 200` for the member, and assert that `tenant_requests().len() == 4` with every one signed by A (no application-key request reached `tenant.sock`). The doc comment's "Step 3b-1 forwards no tenant route" should then go. That file is not mine. The brief's "every existing gate test passes untouched" cannot hold together with forwarding.
4. **Gate documentation describing Step 3b-1:** `crates/stratum-gate/src/lib.rs` lines 106–110 say the tenant routes "are not forwarded in Step 3b-1 … otherwise 404". They should describe the forwarding and refusals above. `docs/crates/stratum-gate.md` likely needs the same edit. Neither file is mine.
5. **Three of F's enforcement tests fail in the current tree, not because of this part:** `enforce::e3b_25_…` (enforce.rs:331), `e3b_23_work_is_stopped_only_by_a_list_…` (:391) and `e3b_22_enforcement_work_for_a_resumed_suspension_does_nothing` (:456). Each inserts runner containers whose leases the store has never heard of, then expects one to stay `running`. Engineer E's reconcile, now landed, stops every container whose lease is not current, as the contract's "Reconcile" says. The tests touch no route of mine. E and F need to settle this.
6. **Client (engineer G):** `exit::for_server_code` does not know `runner_unavailable` or `signer_unavailable` (decision 9), so the client exits 21 for them. Either G maps them (perhaps to a new exit code, or to 38's "unavailable" family), or the lead chooses existing codes. Separately, the client's `INVALID` comment says HTTP 422; the manifest refusal is 400 (plan Q6 (d)).
7. **node-core `ErrorCode`** has no `runner_unavailable` or `signer_unavailable`. If the published crate should list every code a person can receive, adding them there is 0a's change.

