# Cross-vendor review, round 3 (release gate): stratum-controller, stratum-node-cli, round-2 fixes, publication readiness

**Status:** complete. The reviewer's words are verbatim in each part; my own verdicts are only in "Checker notes" and the summary table at the end. Nothing was fixed and no file under `crates/` was edited.

**Commit reviewed:** the brief named `1326aeb`. While the review ran, `HEAD` of `main` moved to `99ae789` (`stratumd: --bind-private-network for use behind a loopback-only published port`, on top of `25f7df3`). The diff `1326aeb..99ae789` touches `stratum-controller/src/{boot,lib,main,server}.rs`, its tests, `README.md`, the contract and the controller build report; nothing in the store, signer, config, core or CLI crates. The consultant read the working tree, so its controller findings are against `99ae789` (its Part C answers name that hash). The `--bind-private-network` change was not part of the requested scope; I read its diff myself (checker observation X3 below). An untracked `deploy/` directory exists in the checkout; it is not mine and was not read.

**Reviewer:** OpenAI Codex via `mcp__consultant-codex__consult`, model `gpt-6-astra` (`mcp__consultant-codex__health`: `ok: true`). The consultant could read the repository by path, so sources were not pasted into prompts; each prompt named the files in scope and the contract sections that apply, and stated the trust boundary. No personal detail, e-mail address, host name or IP address of the owner's machines was sent. **Cross-vendor:** yes, all findings below are the consultant's; the only text I added is in the checker sections.

**Consultations: 12 calls: 10 answered (1 capability probe, 9 reviews), 2 timed out.** The probe read a `Cargo.toml`. A first whole-crate controller consultation and a first config-fix consultation were refused by the tool's own time limit (180 s and 170 s) and produced nothing; both were re-sent as narrower consultations, which is why the controller is split into four. Answered consultations, in order of completion:

| Part | Scope | Consultation URN (suffix of `urn:agentbox:activity:11ed6422…8663c:`) |
|---|---|---|
| A (policy) | controller: `api/policy.rs`, `context.rs`, `mod.rs`, `error.rs`, `server.rs` | `sha256-12-f90ed6a3172e` |
| A (bootstrap/admin/backup) | controller: `api/bootstrap.rs`, `admin.rs`, `wire.rs`, `public.rs`, `token.rs`, `configs.rs`, `projection.rs`, `backup.rs` | `sha256-12-ec58ab1b4158` |
| A (restore/boot/fs) | controller: `restore.rs`, `boot.rs`, `fsutil.rs`, `main.rs`, `lib.rs`, `clock.rs` | `sha256-12-e095a74af26d` |
| A (setup page) | controller: `api/setup.rs` | `sha256-12-440164618651` |
| B | `stratum-node-cli`, all of `src/`, `Cargo.toml`, README | `sha256-12-07703383cd0c` |
| C (store) | A1–A13 verification | `sha256-12-c60efda1a791` |
| C (signer) | B1–B7 verification | `sha256-12-eff35ca4eaa8` |
| C (config) | C2.1–C2.5 verification | `sha256-12-0adde4788220` |
| D | publication readiness of the three crates | `sha256-12-a711fefa1636` |

## What was sent, and what was not

Prompts were short instructions plus file paths; the consultant opened the files itself, so nothing was abridged by me. The consultant's own scope statements matter: in the controller split, each part says which helpers lay outside its files (token comparison, signature and replay verification, store atomicity, temporary-file and fsync helpers in `fsutil`). `fsutil.rs` was in the restore/boot/fs part, `token.rs` and `projection.rs` in the bootstrap part, and the store and signer were reviewed in Part C, so those boundaries are covered between parts, but **no consultation looked at the controller's `api/` handlers and `restore.rs` together with the store's internals in one pass**, and the controller's integration tests were not reviewed. In Part D the consultant could not complete `cargo doc` (see below); I ran it myself.

Worktrees: none created. `git worktree list` shows only the main checkout.

## Part A: `stratum-controller`, reviewer's findings, verbatim

### A.1 policy, context, server

> I’ll read the specified contract sections and five files, then report concrete security defects and what holds up. I’m using the security-testing skill for this read-only review.
>
> The authority checks fail closed on the malformed variants reviewed. I found that GET/HEAD bodies bypass the body policy, and body collection has no deadline before authentication. Replay lookup re-verifies the signed request, but the administrator-check order cannot be confirmed without the excluded handlers.
>
> Two findings from static review of only the five specified files. No code changed or runtime tests run.
>
> **A1 — Medium: unauthenticated body collection has no deadline or concurrency bound.**
> api/policy.rs:124, server.rs:252
>
> A local unprivileged process can open many connections, send an allowed Host and JSON content type, then stream POST bodies slowly without completing them. Each request waits in `to_bytes` before authentication; the byte cap limits individual bodies but not their lifetime or aggregate resource consumption. This can exhaust connections and memory and obstruct legitimate requests or graceful shutdown.
>
> **Fix:** impose a total body-read deadline and bound concurrent body collection. Reject missing credentials early on routes that always require them, while retaining the deadline for public bootstrap routes.
>
> **A2 — Low: GET/HEAD bodies bypass content-type, size and payload-binding checks.**
> api/policy.rs:71, api/policy.rs:112
>
> Body presence is inferred solely from the method. GET/HEAD requests discard the incoming body and pass `None` to the verifier. Consequently, a signed GET without a payload tag can carry arbitrary unsigned body bytes, including a non-JSON or oversized body, without those policy checks rejecting it. This violates the contract’s body rules; the discarded bytes do **not** establish a privilege escalation.
>
> **Fix:** explicitly reject non-empty bodies on GET/HEAD using bounded body inspection, including chunked bodies. Alternatively, apply the body cap, content-type and signature binding consistently to actual body presence.
>
> What was sound:
>
> - Host validation accepts canonical `127/8`, `[::1]` and lowercase `localhost`, with bounded numeric ports. Userinfo, IPv4-mapped IPv6, trailing dots, uppercase `LOCALHOST`, expanded IPv6 spellings and malformed ports fail closed. These stricter spellings are compatibility limitations, not bypasses.
> - Duplicate Host, Origin, Authorization and bootstrap-token headers are rejected. Duplicate/non-text Content-Type fails JSON admission; non-text Host/Authorization fails, and non-text Origin cannot match the expected ASCII origin.
> - Origin must exactly equal `http://<Host>`. The trusted `u` is constructed from that validated Host and request path; forwarding headers have no influence.
> - POST bodies have both a declared-length check and an actual buffered-byte limit. JSON media-type matching is case-insensitive.
> - Replay lookup uses a **verified event ID**. Expired requests are re-verified at their signed timestamp before returning an existing response; this does not admit a fresh mutation.
> - Request-context Debug redacts credentials; JSON parse errors expose only line/column. Security headers cover middleware refusals and routed responses. No concrete request-triggered panic or secret disclosure was established.
>
> **Scope limit:** `authenticate_mutation` looks up replay results without itself checking administrator identity. Whether callers satisfy the contract’s authentication order—and whether replay recording is atomic—requires the excluded handlers/store. Likewise, arbitrary error causes are logged, but their implementations are outside scope, so secret-free logging is not fully verified.

### A.2 bootstrap, admin, token, projection, backup

> I’ll read the contract and the eight specified files, then check for concrete defects under the local unprivileged attacker model. I’m using the security-testing skill for this read-only review.
>
> The reviewed code delegates token comparison, filesystem race protection and replay authentication to files outside the permitted scope, so I can’t certify those mechanisms. I’ve found a backup operation-ordering defect and an activation error-handling defect; I’m checking the remaining findings against the stated attacker model.
>
> Read-only static review of the eight specified files against the contract. No files changed or runtime tests run. These are concrete consistency/recovery defects; none establishes an administrator bypass by another UID.
>
> **A10 — Medium: backup side effects precede operation-ID admission.**
> api/admin.rs:192, operation recording at line 211.
>
> A freshly signed retry using an existing operation ID creates and publishes another backup before discovering the stored operation. If storage is now full or unavailable, it returns an error instead of the original result. Conflicting operation IDs also perform unnecessary snapshot/encryption work before rejection. A crash between publication and operation recording leaves a completed, unrecorded backup; retry creates another.
>
> **Fix:** Check operation identity and stored outcomes before filesystem work. Use a durable pending operation tied to a stable backup destination, with recovery that reconciles publication and completion. Preserve the existing same-event early-return path.
>
> **A11 — Medium: failed claim activation still changes the running configuration.**
> api/bootstrap.rs:156, unconditional runtime update at line 166.
>
> If `set_active_revision` fails after the claim commits, the handler marks readiness degraded but nevertheless installs the initial document in `runtime.running` and returns the stored success. The persisted active revision and runtime configuration disagree. Subsequent backup settings and apply-class comparisons use the new document despite failed activation; replay returns immediately without repairing activation.
>
> **Fix:** Update `runtime.running` only after successful activation, and provide reconciliation for a committed claim whose activation failed. Prefer making the claim’s initial active revision part of the claim transaction, consistent with the requirement that revision 1 activates immediately.
>
> **A12 — Low: concurrent startup can recreate a token after claim cleanup.**
> token.rs:114, `AlreadyBound` handling at line 136.
>
> Controller A checks that no administrator exists. Controller B then completes a claim and removes the token. A observes the missing file, creates a fresh token, and receives `TokenError::AlreadyBound` when installing it. That error is treated as success without removing the newly created file. The token remains after binding until another startup cleans it up.
>
> This violates token-removal expectations but does **not** reopen bootstrap: the database rejects installation after binding.
>
> **Fix:** On `AlreadyBound`, remove the token and sync the directory before returning success.
>
> What was sound within the reviewed code:
>
> - Claim configuration comes from the stored challenge, with the issued body binding the exact configuration hash.
> - Apply validates against the requested base and compares activation eligibility against the running document, covering previously pending restart changes.
> - Backup configuration, revision and verified audit checkpoint come from the snapshot; the manifest covers the three exported files, and the key export uses encryption.
> - Token buffers use zeroising wrappers and redacted `Debug`; the examined logs and response structures do not expose token contents.
> - No direct request-reachable panic was found in these files.
>
> **Scope limit:** Token comparison, signature/replay verification, database atomicity, and actual temporary-file/perms/fsync protections reside in excluded helpers. Their call sites were reviewed, but their implementations cannot be certified from this scope.

### A.3 restore, boot, fsutil, main

> I’ll read the specified contract sections and six source files, then report concrete defects and protections that hold. I’ll keep the review read-only.
>
> I’m using the security-testing skill to trace validation, durable state changes and replay handling against the stated attacker model.
>
> The staged copy is hashed against the signed manifest, so changing the source during copying does not bypass content authentication. I found three concrete issues: a FIFO swap can block a read before its inode check, restore can report failure after installing the destination, and boot cleanup deletes directories based only on a broad name prefix. Store and signer internals remain outside this review’s scope.
>
> Read-only static review of the six specified files against the requested contract sections. **Three concrete defects found.** No files changed or tests run; store, signer and projection implementations were outside scope.
>
> 1. **A20 — Medium: raced FIFO can hang restore or verification indefinitely.**
>    **Location:** fsutil.rs:177, reached by restore.rs:342 and `verify_restore`’s manifest read.
>    **Scenario:** Another user controlling the backup directory replaces a regular file with a FIFO after `symlink_metadata` but before `File::open`. Opening the FIFO blocks waiting for a writer, so the subsequent inode/type check never executes. A symlink to a FIFO has the same effect because the open lacks `O_NOFOLLOW`. No root or same-UID access is required.
>    **Fix:** Open with `O_NOFOLLOW | O_NONBLOCK`, then validate type, permissions and size using descriptor metadata before reading. Retain the inode comparison if replacement detection is required.
>
> 2. **A21 — Medium: restore reports failure after changing the destination.**
>    **Location:** restore.rs:411, specifically the fallible parent sync at line 412.
>    **Scenario:** The directory rename succeeds, then the parent-directory open or `fsync` fails—for example, with an I/O error. Restore returns `Err`, but the destination already contains the restored state, replacing any original empty directory. The staging guard cannot undo this because `state` has moved outside staging. This directly contradicts E1.16 and the documented “destination untouched in every case” guarantee.
>    **Fix:** Treat rename as the commit point. Distinguish pre-commit rejection from “installed, durability uncertain” and update the contract and CLI reporting accordingly. Do not present a post-commit sync error as an untouched-destination refusal; attempting rollback after a durability error cannot reliably restore that guarantee.
>
> 3. **A22 — Medium: boot cleanup deletes unrelated directories and potentially live backup staging.**
>    **Location:** boot.rs:29, boot.rs:243.
>    **Scenario:** Every directory beginning `.staging-` inside the configured backup directory is recursively deleted. An unrelated `.staging-import` therefore loses its contents on boot. In a shared, writable, non-sticky backup parent, another local user can rename an operator-owned backup to a matching name and induce deletion under the controller’s credentials. Cleanup also has no ownership/liveness check before deleting a concurrent backup’s staging directory.
>    **Fix:** Use a dedicated, private staging namespace, recognise only the exact application naming scheme, and coordinate creation/cleanup with an exclusive lock. A prefix alone is insufficient evidence that a directory is abandoned.
>
> **What was sound within the reviewed code:**
>
> - Restore copies only fixed filenames; manifest names cannot introduce traversal paths. The manifest must contain exactly one entry for each required data file.
> - Copying and hashing use the same byte stream. Authentication occurs against the private staged copies, preventing source mutation during copying from silently installing unauthenticated content.
> - Staging directories are created exclusively with `0700`; copied files use exclusive creation with `0600`. With the contract’s trusted parent path, other UIDs cannot modify staged content.
> - Installation uses one directory rename, giving atomic namespace visibility. File and directory syncs are present; A21 concerns the reported outcome after that commit.
> - Restore checks the expected DID, decrypted key DID, snapshot node, exact snapshot checkpoint, revision and exported configuration. Verification generates a fresh random challenge and invokes the dedicated restore-proof verifier.
> - Challenge expiry is explicitly invoked before installation, and this code does not clear replay state. Actual expiry and retention semantics require reviewing the excluded store implementation.
> - Boot uses `load_expecting` when a DID is recorded, with no key-generation fallback. Projection reconciliation is delegated to the store-backed helper.
> - CLI arguments contain paths and public identifiers, not secret key material. Identity bytes are zeroised and parsing errors are generic. No direct secret-output defect was found in these files; downstream error and `Debug` implementations were not verified.

### A.4 setup page

> I’ll read the setup routes and the two contract clauses, then trace the browser-side rendering and claim flow. I’m using the security-testing skill for this read-only review.
>
> The page exposes the running node name, which conflicts with the “never shows the current configuration” contract. The rendering uses HTML escaping and `textContent`; the JavaScript only posts previews and prints CLI commands—it does not send challenges or claims, or read the bootstrap token.
>
> **A30 — Low: unauthenticated disclosure of the configured node name.**
> setup.rs:132 reads `core.runtime.running.config().node_name()`; lines 144 and 153 render it into `/setup`, including after binding. Another local user can request the loopback page and learn an operator-configured name, potentially revealing a project, customer or machine role. This violates the explicit “setup page never shows the current configuration” contract. **Fix:** remove the current name from the unauthenticated page; retain schema defaults and permitted status metadata.
>
> What was sound:
>
> - **HTML/XSS:** schema paths, descriptions, defaults, apply classes and runtime strings are escaped for their HTML contexts. Escaping also prevents defaults from closing `<textarea>` elements. No schema text is interpolated into executable JavaScript.
> - **DOM rendering:** the static script uses `textContent`, `createElement` and `replaceChildren`. No `innerHTML`, `document.write`, `eval` or equivalent injection sink appears.
> - **CSP:** the stipulated `default-src 'self'; frame-ancestors 'none'` supports these external same-origin assets, blocks inline script execution and prevents framing. No concrete CSP bypass was identified in this file.
> - **Bootstrap flow:** JavaScript sends only a JSON preview request. It does **not** send challenge/claim requests, handle signed claim bodies, read the bootstrap token or handle private keys. It prints CLI commands containing the token **pathname**, not its contents. Field arguments and the pathname receive POSIX shell quoting. The unquoted URL relies on the contract’s strict loopback-authority validation.
> - **Content types:** HTML, JavaScript and CSS receive explicit, appropriate UTF-8 MIME types.
>
> **Header verification boundary:** this file sets no `Cache-Control`, CSP or `X-Content-Type-Options` headers. Middleware is outside the requested scope, so their absence on actual responses is unproven and not reported as a defect. Effective caching protection likewise cannot be established here; `Cache-Control: no-store` would prevent persistence of the dynamic setup response.
>
> Read-only static review; no files changed or runtime tests performed.

## Part B: `stratum-node-cli`, reviewer's findings, verbatim

> I’ll read the contract first, then all CLI source and release docs, and trace the signing and HTTP paths against the stated trust boundary. This will be a read-only review.
>
> I’m applying the security-testing and VisionCraft review guidance, with particular attention to the exact bytes signed and the pinned HTTP client’s behaviour.
>
> The normal setup path checks the claim’s DID, nonce, expiry, revision, config hash, URL and method before signing. I’ve found two concrete gaps so far: the URL parser rejects valid `127/8` addresses, and a file replaced with a FIFO between the metadata check and open can hang the reader. I’m checking offline signing, retries and hostile-response output next.
>
> Two more checks matter for the release gate: offline signing compares the claim’s node DID against itself, and backup verification checks the event signature but never compares the printed checkpoint with the signed manifest’s checkpoint. I also confirmed that proxies and redirects are disabled; `localhost`, however, uses the system resolver without checking that the returned addresses are loopback.
>
> **Release gate: changes required.** Read the contract first, all 15 CLI source files, Cargo.toml and README; skimmed tests for intent and traced relevant core and pinned `ureq 3.5.2` code. No files edited.
>
> **B1 — Medium: offline signing does not validate the intended node or configuration.**
> session.rs:498
>
> `body.check(..., &body.node(), ...)` compares the supplied node against itself. There is no independently supplied expected config hash or base revision, and any accepted URL path is signed. A substituted, unexpired claim file naming the operator can therefore obtain a signature for another node/configuration; the fields are displayed only after signing.
>
> **Fix:** require independent expected node, revision and configuration/hash inputs, validate them before signing, and restrict the URL to the claim endpoint.
>
> **B2 — Medium: setup signs configuration bytes that the displayed preview does not authenticate.**
> setup.rs:101, session.rs:565
>
> Setup hashes `preview.text`, but shows the independently supplied `diff` and `changes`. A hostile responder can show the requested benign changes while returning different configuration text and a matching claim hash. All current challenge checks pass, and confirmation authorises bytes the operator never saw.
>
> **Fix:** locally derive and validate the initial configuration from the requested changes, then compute the hash and displayed diff from those same bytes.
>
> **B3 — Medium: a responder can reflect the bootstrap token into CLI output and errors.**
> client.rs:65, setup.rs:251
>
> The claim responder receives the token header. It can return that token in `error.message`, validation details, or an extra success-response field. Errors are printed verbatim apart from control-character escaping; successful raw JSON is also printed under `--json`. This violates E1.12 and can persist the token in captured logs.
>
> **Fix:** redact the active token before constructing errors or output, and construct success output from validated, explicitly selected fields rather than raw response JSON.
>
> **B4 — Medium: `localhost` is not constrained to loopback socket addresses.**
> client.rs:120
>
> The default `ureq` resolver uses system name resolution, and the CLI never checks the resulting IP addresses. On a system where `localhost` resolves to a non-loopback address, signed requests and the bootstrap token go off-box over plaintext HTTP despite URL validation.
>
> **Fix:** resolve `localhost` directly to loopback addresses, or enforce loopback addresses in the resolver used for the actual connection. Preserve the original authority for signing and `Host`.
>
> **B5 — Medium: backup verification does not bind the printed checkpoint to the signed manifest.**
> session.rs:415
>
> The CLI verifies the event signature, author and kind, but never parses its signed content. A response containing a valid node-signed event and a different syntactically valid outer `checkpoint` exits successfully and prints the unauthenticated checkpoint. Even a kind-30078 event with non-manifest content passes.
>
> **Fix:** validate the signed manifest’s format/version and node, and require its `audit_checkpoint` to equal the outer checkpoint before reporting success.
>
> **B6 — Low: private-file reads have a blocking FIFO substitution race.**
> private_file.rs:79
>
> In a directory another user can modify, that user can replace the regular file after `symlink_metadata` with a FIFO before `File::open`. Opening blocks indefinitely before the inode/type checks execute. The HTTP timeout does not cover this.
>
> **Fix:** open with `O_NOFOLLOW | O_NONBLOCK`, then validate the opened descriptor’s type, identity and permissions before reading.
>
> **B7 — Low: valid `127/8` controller addresses are rejected.**
> url.rs:107
>
> The contract accepts all `127.0.0.0/8`, but the CLI only accepts `127.0.0.1`. A controller configured on `127.0.0.2` cannot be administered through this CLI. The existing binary returned exit 64 for that URL.
>
> **Fix:** parse IPv4 literals and accept `is_loopback()`; update help and documentation accordingly.
>
> **B8 — Low: setup cannot use the default configuration without `--set`.**
> setup.rs:89, session.rs:672
>
> The documented optional initial changes are passed through `changes_from`, which rejects an empty list. `stratum setup --token-file … --yes` therefore fails locally instead of claiming with defaults.
>
> **Fix:** use `parse_changes` directly for setup and permit an empty changes array.
>
> **Checked and found sound:**
>
> - Key creation uses exclusive creation with mode `0600`; existing final-component symlinks are not overwritten. Reads check descriptor permissions and inode identity, subject to B6.
> - Key generation/parsing uses zeroising buffers and redacting core key types. No direct key-output path, passphrase handling or secret-valued environment option was found.
> - Normal setup checks claimant, node, nonce, expiry, base revision, exact claim URL, POST method and preview-text hash. Claim bytes are preserved exactly.
> - Resume files intentionally contain the bootstrap token, use exclusive `0600` creation and checked reads, and enforce matching URL and claimant. Reusing an expired signed request is intentional for committed-operation recovery.
> - Proxy environment variables are explicitly disabled; redirects are disabled. Read-only probes against the existing binary confirmed both, plus rejection of responses exceeding 4 MiB. The client configures a 30-second global timeout.
> - No reachable CLI-source panic was identified. Output writes handle failures, and ordinary results/errors use stdout/stderr respectively.
> - Crate-level and public-item documentation is present; public enums/errors are non-exhaustive; invariant-bearing fields are private. No third-party crypto, TOML or HTTP types leak through public signatures. MSRV and exact sibling prerelease pins are declared.
>
> Build, clippy, doctest, rustdoc and package gates were **not run**; this is a source review with limited probes of the existing binary, not certification of those release checks.

(The original's B1 line contained the HTML entity `&amp;body.node()`; I wrote `&body.node()`.)

## Part C: round-2 fixes, reviewer's findings, verbatim

### C.1 `stratum-store` (A1–A13)

> I’ll check the verdicts and claimed fixes against the code and contract, keeping the review read-only. I’m using the security-testing skill for the local-attacker analysis.
>
> The code now checks action-bound retries and audit versions, and publishes snapshots only after syncing them. I’m checking the remaining filesystem trust assumptions and whether audit verification rejects every malformed identity transition covered by A10.
>
> Two gaps remain: snapshot directories with mode `0755` are accepted despite the revised contract, and publication can succeed beside an existing sidecar that makes the snapshot fail the store’s own open checks. Audit verification also permits the first node DID to appear on an unrelated action. These are source findings; I haven’t run write-producing tests in this read-only review.
>
> Reviewed code at `99ae789071fe79c26d79771107dfcd38d248d229`. Static, read-only review; no tests executed or files changed. All A1–A13 qualified for verification. Files below are under `crates/stratum-store/src`. Filesystem verdicts assume the contract’s administrator-controlled ancestor paths and exclude root/same-UID attackers.
>
> | Finding | Verdict | Code evidence |
> |---|---|---|
> | A1 | **FIXED** | Snapshot directory write permissions and ownership are checked; staging retains its handle, checks inode identity and publishes without replacement: snapshot.rs:79, 152, 177. |
> | A2 | **PARTIAL** | Database creation explicitly sets `0600`; existing database/sidecar modes are checked: schema.rs:176, 226. Snapshot files also receive `0600`, but snapshot directories need only exclude group/other **write** access: snapshot.rs:79. See C-A1. |
> | A3 | **FIXED** | Special snapshot destinations are rejected and paths become absolute with canonicalised parents: snapshot.rs:59, schema.rs:217. |
> | A4 | **FIXED** | Cleanup targets the unique staging name and its sidecars, checks the main inode, and leaves destination-derived sidecars alone: snapshot.rs:110, 208. Publication needs an additional check; see C-A2. |
> | A5 | **FIXED** | Operation-ID matching now requires actor, body digest **and action**: mutation.rs:251. Exact-event replay remains deliberately first. |
> | A6 | **NOT FIXED** | Executable code still commits only audit/replay state: store.rs:927. Documentation at 873 correctly explains external-effect reconciliation obligations, but adds no recovery protocol. This remains an integration limitation, not proof of a controller defect. |
> | A7 | **FIXED** | Both opening paths probe versions; initialisation probes again. Missing/unsupported audit encoding is rejected: schema.rs:129, 147, 287, 356. |
> | A8 | **FIXED** | Freshness requires zero schema objects, application ID and user version; the wildcard filter is gone: schema.rs:331. |
> | A9 | **FIXED** | Staging is synced before no-replace linking; the directory is synced afterwards: snapshot.rs:177. Crashes can leave staging artefacts, as documented, but no partially written destination. |
> | A10 | **PARTIAL** | Reserved public actions, genesis invariants, action syntax and subsequent DID continuity are checked: audit.rs:327, 487. The initial identity transition remains insufficiently constrained; see C-A3. |
> | A11 | **FIXED** | Re-signed retries insert an event alias: mutation.rs:261. All three replay branches commit it: store.rs:606, 746, 918. |
> | A12 | **FIXED** | Read-only snapshots are explicitly rejected before filesystem work: store.rs:1069. |
> | A13 | **FIXED** | Returned journal mode must equal `delete`; `quick_check` must also pass: snapshot.rs:240. |
>
> Additional or remaining defects:
>
> - **C-A1 — Low — Snapshot directory permissions contradict the revised contract.** snapshot.rs:79 checks `0o022`, so `0755` succeeds. Other users can enumerate filenames and observe snapshot activity, although `0600` protects database contents. The contract requires snapshot directories closed to group and others. **Fix:** reject `mode & 0o077 != 0`.
>
> - **C-A2 — Medium — Successful publication can produce a snapshot the store refuses to open.** snapshot.rs:33 checks only the destination; 182 links beside any existing destination sidecars. If `snapshot.db-wal` already exists with mode `0644`, snapshot creation succeeds, but subsequent `Store::open_read_only` rejects it through schema.rs:199. Staging validation never checks this final namespace. This requires leftover/pre-existing files, not a hostile same-UID process. **Fix:** refuse existing destination sidecars without deleting them, or require an empty dedicated publication directory.
>
> - **C-A3 — Low — Audit identity introduction is not semantically verified.** audit.rs:500 accepts the first non-null DID on any action; it also accepts `node.did_recorded` with null `node` or inconsistent detail. A malformed, correctly hashed producer output therefore passes verification despite violating the actual identity writer at store.rs:337. **Fix:** require identity introduction through `node.did_recorded`, with system actor and matching `detail.did`, exactly once. This is semantic validation debt, not checkpoint forgery.

### C.2 `stratum-signer` (B1–B7)

> I’ll check B1–B7 against the code and contract, then review the affected paths for remaining defects. I’ll keep the repository unchanged and report file:line evidence.
>
> I’m using the security-testing skill to trace the fixes in source. The contract now explicitly permits symlinks in parent paths and crash-left temporary keys; I’ll assess those as accepted limitations rather than unfixed defects.
>
> The code addresses the directory and publication races for the stated attacker: operations use a validated directory handle, creation sets exact `0600` permissions, and readers sync before returning. I’m checking the encryption dependency path and export limits for residual issues before finalising the verdicts.
>
> Reviewed code at `99ae789071fe79c26d79771107dfcd38d248d229`. **B1–B6 are FIXED; B7 is PARTIAL against the original finding, with its remaining behaviour explicitly accepted by the contract.** Static, read-only review; no tests or crash/race probes were run.
>
> | Finding | Verdict | Code evidence |
> |---|---|---|
> | **B1 — Directory trust and pinning** | **FIXED** | keystore.rs:175 strips trailing separators, opens with `O_DIRECTORY | O_NOFOLLOW`, and retains the descriptor. Directory ownership and foreign-write checks are at lines 223–237; key ownership is checked at lines 242–255. Subsequent operations are descriptor-relative. Parent symlinks remain permitted by the amended contract. |
> | **B2 — Temporary-file substitution** | **FIXED** | keystore.rs:357 creates exclusively within the validated directory; lines 385–409 retain the written descriptor through publication and compare inode/device. Publication still uses a name, but another UID cannot replace entries in this directory. The inode comparison alone would not establish race safety; the directory restriction does. |
> | **B3 — Dangerous opens** | **FIXED** | keystore.rs:271 uses `openat` with `NOFOLLOW`, `NONBLOCK` and `NOCTTY`, then validates the opened descriptor before reading. This closes the symlink/FIFO check-to-open window. |
> | **B4 — Restrictive umask** | **FIXED** | keystore.rs:368 applies descriptor-based `fchmod(0600)` and verifies exact permissions before writing secret bytes. No process-global umask change. |
> | **B5 — Reader durability** | **FIXED** | keystore.rs:300 syncs both file and pinned directory before returning. Creation also syncs before success at lines 410–413. Post-publication errors remain possible but are explicitly documented at lines 332–337, including retry behaviour. |
> | **B6 — Unbounded encrypted input** | **FIXED** | backup.rs:188 checks bounds before constructing the decryptor. Lines 215–235 enforce 69,632 bytes and at most 33 total stanzas, allowing one grease stanza. Export limits recipients to 32 at lines 145–150. Caller-side buffering remains a separate responsibility. |
> | **B7 — Cleanup ownership/recovery** | **PARTIAL** | keystore.rs:359 arms cleanup only after successful creation; keystore.rs:431 disarms only after successful unlink, permitting a destructor retry. Crash leftovers remain. That residual is contract-approved, rather than an outstanding requirement to implement automatic sweeping. |
>
> **C-B1 — Medium, integration regression: accepted recipient configuration can make every backup fail.**
> The new limit in backup.rs:145 rejects more than 32 recipients, but config rules.rs:171 validates each recipient without limiting the list. The controller reaches export only after creating staging, snapshotting and exporting configuration: controller backup.rs:189, line 217.
>
> **Failure scenario:** An operator saves 33 valid recipients; configuration succeeds, but subsequent backups fail with `TooManyRecipients`. This is a functional integration defect, not an attack available to an unauthorised local user. **Fix:** enforce the same limit during configuration validation and preflight export constraints before staging; define handling for existing oversized configurations.
>
> No further exploitable defect was established within the stated attacker model:
>
> - **Signature separation:** signer.rs:232 and lines 255–297 enforce expected author, kind, exact domain/tag structure and challenge. Manifest/proof substitution fails.
> - **Encryption/export:** backup.rs:151 uses typed PQ recipients and explicitly finishes the age writer. Export serialises the held key, so stale directory files cannot enter it.
> - **Zeroisation:** application-owned key, encoding, read and randomness buffers use `Zeroizing`. **Existing B8 is not cleared:** the lockfile still selects the reported `age 0.13.0`/`secrecy 0.10.3` combination. Dependency allocation behaviour was not independently revalidated here; the previously reported residual requires a separate memory-disclosure capability, outside the stated local-user threat model.

### C.3 `stratum-node-config` (C2.1–C2.5)

> I’ll read the findings, claimed fixes and the two source files, then assess each fix without changing files or running cargo.
>
> The five original cases are addressed, with C2.4 resolved by changing the documented policy. I found one remaining formatting issue: inserted array lines use LF even in a CRLF layout. The preview now reparses its output before validation.
>
> Source-only review; no cargo or tests run. Only the two specified Rust files were inspected.
>
> | Finding | Verdict | Evidence |
> |---|---|---|
> | C2.1 | **FIXED** | edit.rs:568 builds a fresh array; opening and closing decoration are emitted once, avoiding retained trailing text. |
> | C2.2 | **FIXED** | edit.rs:626 preserves head line starts; closing decoration uses the same safeguard at line 600, implemented at line 683. |
> | C2.3 | **FIXED** | edit.rs:561 queues old elements by string value; line 572 consumes the first unmatched occurrence, retaining moved elements’ decoration. |
> | C2.4 | **FIXED — policy correction** | edit.rs:287 explicitly removes comments owned by deleted elements. Array-owned comments survive clearing at line 600. The original example still becomes `[]`; the contradictory promise was removed. |
> | C2.5 | **FIXED** | edit.rs:360 skips unchanged values; line 367 returns original bytes when nothing changes. Positional spacing is retained at line 644. |
>
> **C-C1 — Remaining: CRLF arrays acquire mixed line endings.**
> edit.rs:589 hard-codes LF for new elements; lines 633 and 685 also insert LF without consulting the existing newline style.
>
> Array fragment, with escapes denoting actual line endings:
>
> ```text
> Input:  ["A",\r\n "B",\r\n]
> Change: append "C"
> Output: ["A",\r\n "B",\r\n "C",\n]
> ```
>
> The inserted element follows existing indentation but changes newline style. This remains valid TOML; it is a formatting-preservation defect.
>
> No additional concrete corruption, Unicode slicing panic or quoted-key defect was established from these files. The text/validation mismatch is addressed: edit.rs:376 reparses the emitted text and passes that parsed document into validation, rather than validating only the edited in-memory tree.

(The consultant's table header in C.1 and C.2 named the previous finding sets as A1–A13 and B1–B7 of round 2; the IDs `C-A1…`, `C-B1`, `C-C1` are the ones I asked it to use for new items.)

## Part D: publication readiness of the three published crates, reviewer's findings, verbatim

> I’ll check E1.17, the public APIs and package contents, then build the docs with warnings denied. I’ll keep build output under `/tmp` and leave the repository unchanged.
>
> I’m using the Rust Development and VisionCraft review guidance. The manifests declare Rust 1.89 and exact sibling pre-release versions; I’m now checking public signatures, validation paths and package exclusions.
>
> Two issues are confirmed so far: all three manifests lack package exclusions, and two public config error structs lack `#[non_exhaustive]`. The doc build hit a read-only Cargo cache; I’ll retry with the cache under `/tmp` too.
>
> Package listings confirm that all three crates would ship their integration tests and fixtures. The doc build is blocked by `/tmp` being mounted `noexec`, which prevents dependency build scripts from running. I haven’t found a public signature leaking the prohibited dependency types.
>
> - **D1 — Medium: tests and fixtures leak into all three packages.** core/Cargo.toml:1, config/Cargo.toml:1, cli/Cargo.toml:1. None declares `include` or `exclude`. Successful `cargo package --list` runs include integration tests, core interoperability fixtures/BIP-340 vectors, and config’s `tests/list_edit_properties.proptest-regressions`. **Fix:** add an explicit package allowlist, such as `include = ["src/**", "Cargo.toml", "README.md", "LICENSE"]`, and verify the resulting package lists.
>
> - **D2 — Low: two public error types lack required `#[non_exhaustive]`.** config/src/error.rs:39 (`ValidationError`) and config/src/error.rs:96 (`ValidationErrors`). Both implement `std::error::Error` but omit E1.17’s explicit attribute. Their private fields already restrict external construction, so the immediate compatibility risk is limited. **Fix:** add `#[non_exhaustive]` to both declarations.
>
> Verification limitation: warning-free docs, doctests and standalone package builds remain unverified. The doc attempt failed before checking project documentation because `/tmp` is mounted `noexec`, preventing dependency build scripts from executing. This is an environment limitation, not a crate defect. Repository files were unchanged.

## Checker notes

Method: I read the lines the consultant cites in each file (not the whole crate), and re-ran what was cheap. Throwaway artefacts live under the session scratchpad (`…/scratchpad/review3/`: a build of `stratum` with `CARGO_TARGET_DIR` there, a generated key file and a fake token file), never in the repository. "Severity" in the summary table is **my** assessment; where it differs from the consultant's, the note says so. Verdict words: CONFIRMED (the code does what the finding says), PLAUSIBLE (the code path exists but the failure needs a race or a condition I did not reproduce or that the trust boundary makes unlikely), NOT REPRODUCED (none this round).

**Gates I ran myself** (the consultant could not, because `/tmp` is `noexec`): `RUSTDOCFLAGS='-D warnings' cargo doc --no-deps -p stratum-node-core -p stratum-node-config -p stratum-node-cli --offline`: clean, no warnings. `cargo test --doc` on the same three: 9, 14 and 19 doctests pass. `cargo package -p stratum-node-core -p stratum-node-config -p stratum-node-cli --offline --allow-dirty` (with `CARGO_TARGET_DIR` in the scratchpad) packaged and verified all three: each built from its unpacked package outside the workspace, and the CLI built against the unpacked core and config packages from a temporary registry, so no unpublished crate is in the dependency set. `cargo package --list` for the config crate shows 11 entries under `tests/`, which confirms D1. I did **not** run `cargo public-api`, `clippy` or the full test suite, so E1.17's API-surface check remains a source reading; the consultant's source read found no dependency types in public signatures, and Part B's reviewer found none in the CLI.

**Controller (Part A)**

- **A1 CONFIRMED, low (consultant: medium).** `admit` (`api/policy.rs:111-121`) awaits `to_bytes` with only a size cap, and `server.rs` installs no timeout or concurrency layer, so a slow POST holds a connection and a buffer indefinitely. The attacker model includes local processes, but a local process can already exhaust the host in simpler ways and the body cap bounds each buffer to 256 KiB; the fix (a deadline) is cheap.
- **A2 CONFIRMED as described, no security impact, low.** `carries_body` is method-based (`policy.rs:71`); handlers for GET never read the body and verification gets `None`. The contract's "payload refused on a request without one" is met for the signed event; unsigned bytes on a GET are discarded by hyper, not interpreted.
- **A10 CONFIRMED, low (consultant: medium).** `backup()` calls `backup::create` before `record_operation` (`api/admin.rs:192` and `:211`); when the store reports a replay or conflict the code removes the freshly built directory (`discard`, `:219-221`), so nothing is left behind, only wasted work, and a crash between the two leaves one extra, valid backup. This is the A6 integration limit seen from the caller.
- **A11 CONFIRMED, low (consultant: medium).** `api/bootstrap.rs:156-170` marks `degraded` on a failed `set_active_revision` but still assigns `runtime.running = doc`. Readiness reports `degraded`, and the next start activates the head (boot step 7), so it self-heals on restart. It needs a database failure right after a successful commit.
- **A12 CONFIRMED by code, race not reproduced, low.** `token.rs:130-137` treats `AlreadyBound` as success without removing the file just created. The database still refuses a second claim, and the next start removes the file.
- **A20 CONFIRMED by code, race not reproduced, low (consultant: medium).** `fsutil.rs:160-177` does `symlink_metadata`, then `File::open` with no `O_NONBLOCK`/`O_NOFOLLOW`. Affects the offline `restore` and `verify-restore` operator commands only, and needs write access to the backup directory; effect is a hang, not a bypass (the staged copy is hashed against the signed manifest).
- **A21 CONFIRMED, low (consultant: medium).** `restore.rs:411-412`: `fs::rename(&state, state_dir)` then `sync_dir(&parent)?`. A failing parent fsync after the rename returns an error although the destination was replaced. Needs an I/O error at exactly that call; the documented guarantee ("untouched on failure") is then false.
- **A22 PLAUSIBLE, low (consultant: medium).** `boot.rs:243-262` removes every `.staging-*` entry in the configured backup directory. The backup directory is operator-configured and created by the controller; harm needs either a hand-made `.staging-…` directory or an attacker with write access to a non-sticky shared parent, which the contract's trust boundary assigns to the administrator. I did not check the mode `create_dir_all` gives the backup directory.
- **A30 CONFIRMED, low.** `api/setup.rs:132` reads the running config's `node_name` and renders it (`:144`, `:153`) on an unauthenticated route, including after binding; the contract says the setup page never shows current configuration.

**CLI (Part B)**

- **B8 CONFIRMED, reproduced, medium.** `stratum setup --token-file tok --yes` (with a valid key file and token file) exits 64 with `error: give at least one --set path=value` before any network call, while the README's command table and `--help` show `--set` as optional (`setup.rs:89` uses `changes_from`, which rejects an empty list). A documented use fails in the published binary.
- **B7 CONFIRMED, reproduced, low.** `--url http://127.0.0.2:1` is refused at argument parsing (`url.rs:7`: the allowed hosts are exactly `127.0.0.1`, `[::1]`, `localhost`), while the contract accepts all of `127.0.0.0/8` for `Host`.
- **B1 CONFIRMED, low (consultant: medium).** `session.rs:498` passes `&body.node()` as the expected node, a self-comparison. The operator supplies the claim file, and the signature is useless without the bootstrap token, so a substituted file needs a second failure to matter.
- **B2 CONFIRMED mechanism, low (consultant: medium).** `setup.rs:101` hashes `preview.text` while the operator is shown `diff`/`changes` from the same response. Exploiting it needs a hostile responder on the loopback port; see X2 for why that responder would already hold the token.
- **B3 CONFIRMED mechanism, low (consultant: medium).** `client.rs:110-135` prints server-supplied `message` and `details` (control characters escaped only). A hostile responder that can reflect the token already received it; the E1.12 text covers CLI output, so I would still make output redact the token.
- **B4 CONFIRMED mechanism, low (consultant: medium).** `localhost` is passed to the default resolver (`client.rs`, ureq agent); changing what `localhost` resolves to needs root (`/etc/hosts`) or control of the resolver, outside the trust boundary.
- **B5 CONFIRMED, low (consultant: medium).** `session.rs:415-440` checks author, kind and signature of the manifest but not its content or the outer `checkpoint`. The node itself signs the manifest, so this is a consistency check missing, not a forgery path.
- **B6 CONFIRMED by code, race not reproduced, low.** `private_file.rs:71-80`: check, then `File::open` without `O_NONBLOCK`. The code's own comment says the early check exists "so that a FIFO cannot block the open", which only holds without a race. The same pattern as A20.

**Round-2 fixes (Part C)**

- The consultant marks store A1, A3–A5, A7–A9, A11–A13 FIXED, A2 and A10 PARTIAL, A6 NOT FIXED; signer B1–B6 FIXED and B7 PARTIAL; config C2.1–C2.5 FIXED. I spot-checked the cited lines for the PARTIAL items and for C-A1, C-A2, C-A3 and C-C1 (below), not every FIXED row. I accept the FIXED rows as a source reading by the consultant, not as something I re-derived.
- **A6 (store, external effects not atomic) stays open by design.** It is the integration limit the contract records; controller finding A10 is its visible consequence. Not a release blocker for the three published crates, which do not contain it.
- **C-A1 CONFIRMED, low.** `snapshot.rs:79`: `mode & 0o022` rejects only group/other write, so a `0755` snapshot directory is accepted, while the round-2 contract row says snapshot directories must be closed to group and others.
- **C-A2 PLAUSIBLE, low (consultant: medium).** `snapshot.rs:33` checks only the destination file; a leftover `…-wal` next to it would make the published snapshot fail the store's own open checks. Needs pre-existing files.
- **C-A3 CONFIRMED, low.** `audit.rs:495-503`: the first non-null node DID is adopted on any record, with no requirement that it arrives through `node.did_recorded`. Validation debt, not forgery.
- **C-B1 CONFIRMED, medium.** `stratum-signer/src/backup.rs:26` caps recipients at 32 (`MAX_BACKUP_RECIPIENTS`); `stratum-node-config/src/rules.rs:171-177` validates each recipient and never the count. A 33-recipient config validates, applies, and then every backup fails. Self-inflicted by the administrator, but the config crate is published and should refuse what the node cannot honour.
- **C-C1 CONFIRMED by source, low.** `edit.rs:589`, `:633`, `:685` push `"\n"` literally and nothing detects CRLF; I did not run the reproduction. Output stays valid TOML with mixed endings.

**Publication (Part D)**

- **D2 CONFIRMED, low severity but an explicit E1.17 failure.** `ValidationError` (`error.rs:39`) and `ValidationErrors` (`:96`) are `pub struct`s implementing `Error` with no `#[non_exhaustive]` in their attribute lists; E1.17 says public enums and error types carry it. One-line fix.
- **D1 CONFIRMED, low.** None of the three `Cargo.toml` files has `include`/`exclude` (I grepped for both); the crate directories contain `tests/` (the config crate also has a proptest regressions file). I ran `cargo package --list` for the config crate myself (11 entries under `tests/`). Shipping tests is common, but fixtures and regressions files inflate the crate and tests that reach outside the crate directory would fail once unpacked; I did not check for that.

**Checker observations (mine, not cross-vendor; they came up while verifying)**

- **X1, low.** The unauthenticated `/setup` page also renders the token file's absolute path (`api/setup.rs:134,140`: `data-token-file`), so any local process learns the state directory. Same class as A30; the path is already predictable from the documentation, so the harm is small.
- **X2, low, design.** `stratum setup` reads the bootstrap token and sends it as a header to whatever answers at `--url`; the node's identity is not authenticated before that (the node DID comes from the responder's `/readyz`). A local process that binds the configured loopback port while the real `stratumd` is not listening could collect the token and then bind itself as administrator on the real node when it starts. It needs the controller to be down at the moment of setup, which the operator would normally notice; Step 1 has no TLS or node-DID pin to stop it. I did not test it. It is the reason B2 and B3 are low: a responder that can exploit them already has the token.
- **X3, info.** Commit `99ae789` added `stratumd serve --bind-private-network` (a non-loopback `--listen`, warned in the log, configured `listen.address` still loopback-only; `Host`/`Origin` rules unchanged). The contract gained a row in "Contract changes", but expectation E1.1 still reads "A non-loopback bind address is refused at start-up". The `Host` rule defends against browsers, not against other processes on the same container network, which can send any `Host`; authentication, the bootstrap token and the 16-challenge cap are what remain. The change was outside the requested scope and I did not review it further.

- **X4, info.** The contract's order on mutating routes is: verify the signature, check the administrator, then look up the stored response. `authenticate_mutation` (`api/context.rs:84-109`) looks up the stored response by event ID before the handler calls `require_admin` (`api/admin.rs:79-83` for config apply, `:163-167` for backup). Impact is nil: an event ID commits to its signer's public key and only the administrator's events (or the claim) are ever stored, so a non-administrator cannot match one. I record the deviation from the written order so that it is not implied as checked; it closes the A.1 consultant's scope limit on this point, by my reading, not the consultant's.

## Summary

Counts by my severity and verdict. No finding is high. The Part A.2 consultant also says its own scope excluded the store and signer internals (reviewed in Part C).

| ID | Severity | Verdict | Location | Statement |
|---|---|---|---|---|
| B8 | medium | CONFIRMED (reproduced) | `stratum-node-cli/src/setup.rs:89`, `session.rs:672` | `stratum setup` without `--set` fails (exit 64) although the README and `--help` show `--set` as optional |
| C-B1 | medium | CONFIRMED | `stratum-node-config/src/rules.rs:171`, `stratum-signer/src/backup.rs:26` | config accepts more than 32 age recipients; the signer then refuses every backup |
| A1 | low | CONFIRMED | `stratum-controller/src/api/policy.rs:111`, `server.rs:252` | no deadline or concurrency bound on reading request bodies before authentication |
| A2 | low | CONFIRMED (no impact) | `api/policy.rs:71,112` | a body on GET/HEAD skips the body checks; handlers ignore it |
| A10 | low | CONFIRMED | `api/admin.rs:192,211` | backup is built before the operation ID is admitted; surplus directory is removed afterwards |
| A11 | low | CONFIRMED | `api/bootstrap.rs:156,166` | failed activation after a claim still installs the new running config; heals at restart |
| A12 | low | CONFIRMED (code) | `token.rs:114,136` | racing starts can leave a fresh token file after the claim removed it |
| A20 | low | CONFIRMED (code) | `fsutil.rs:177` | FIFO swapped in after `symlink_metadata` hangs restore/verify-restore |
| A21 | low | CONFIRMED | `restore.rs:411-412` | parent fsync error after the install rename reports failure though the destination changed |
| A22 | low | PLAUSIBLE | `boot.rs:29,243` | boot deletes every `.staging-*` directory in the backup directory |
| A30 | low | CONFIRMED | `api/setup.rs:132,144,153` | unauthenticated page shows the configured node name |
| X1 | low | CONFIRMED (observation) | `api/setup.rs:134,140` | unauthenticated page shows the state-directory path via the token file path |
| X2 | low | PLAUSIBLE (observation) | `stratum-node-cli/src/setup.rs`, `client.rs` | CLI sends the bootstrap token to whatever answers on the loopback URL, node identity unauthenticated |
| B1 | low | CONFIRMED | `stratum-node-cli/src/session.rs:498` | offline `sign-challenge` compares the claim's node with itself |
| B2 | low | CONFIRMED | `setup.rs:101`, `session.rs:565` | setup hashes `preview.text` but shows `diff`/`changes` from the same untrusted response |
| B3 | low | CONFIRMED | `client.rs:65,110-135`, `setup.rs:251` | server-supplied error text and raw JSON are printed, so a hostile responder can reflect the token |
| B4 | low | CONFIRMED | `client.rs:120` | `localhost` goes through the system resolver with no loopback check |
| B5 | low | CONFIRMED | `session.rs:415` | backup verification does not tie the printed checkpoint to the signed manifest content |
| B6 | low | CONFIRMED (code) | `private_file.rs:79` | FIFO race between check and open in private-file reads |
| B7 | low | CONFIRMED (reproduced) | `url.rs:7,107` | CLI rejects `127.0.0.2` although the node accepts all of `127.0.0.0/8` |
| C-A1 | low | CONFIRMED | `stratum-store/src/snapshot.rs:79` | snapshot directory check is `0o022`, not `0o077` |
| C-A2 | low | PLAUSIBLE | `snapshot.rs:33,182` | snapshot published beside a leftover sidecar can fail the store's open checks |
| C-A3 | low | CONFIRMED | `stratum-store/src/audit.rs:495-503` | audit verification accepts the first node DID on any record |
| C-C1 | low | CONFIRMED (source) | `stratum-node-config/src/edit.rs:589,633,685` | array edits insert LF in CRLF documents |
| D1 | low | CONFIRMED | `stratum-node-{core,config,cli}/Cargo.toml` | no `include`/`exclude`; tests and fixtures ship in the packages |
| D2 | low | CONFIRMED | `stratum-node-config/src/error.rs:39,96` | `ValidationError` and `ValidationErrors` lack `#[non_exhaustive]` (E1.17) |
| A6 | info | NOT FIXED by design | `stratum-store/src/store.rs:873,927` | external effects are not atomic with the replay record; accepted limitation |
| X4 | info | observation | `api/context.rs:84`, `api/admin.rs:79-83,163-167` | stored-response lookup precedes the administrator check; contract order differs, no reachable impact |
| X3 | info | observation | `stratum-controller/src/{boot,main,server}.rs` | `--bind-private-network`; E1.1 text not amended |

Round-2 fixes (25 items: store A1–A13, signer B1–B7, config C2.1–C2.5): the consultant reports 21 FIXED (C2.4 by a policy correction), 3 PARTIAL (store A2 and A10, signer B7) and 1 NOT FIXED (store A6, by design). I did not re-derive the FIXED rows. The defects the fixes left or introduced are C-A1, C-A2, C-A3, C-B1 and C-C1.

Totals of the 29 rows. **Consultant findings (25):** 2 medium, 22 low, 1 info (A6); 22 CONFIRMED and 2 PLAUSIBLE (A22, C-A2), 0 NOT REPRODUCED, with A6 a known accepted limitation. **My own observations X1–X4 (not cross-vendor):** X1 low CONFIRMED, X2 low PLAUSIBLE, X3 info, X4 info.

Should be fixed with the blockers but do not block: D1 (add `include` lists and confirm with `cargo package --list`), B3 and B5 (output hygiene in the CLI). `cargo package` already passes for all three crates (Checker notes); `cargo public-api` was not run.

Release blockers: D2 (E1.17 names `#[non_exhaustive]` on public error types, and two are missing), B8 (the published CLI's documented first-run command fails), C-B1 (the published config crate validates a value the node can never honour; fixing it later changes validation behaviour of a released crate), and B7 (the published CLI contradicts the contract's `127.0.0.0/8` rule, and a published CLI's accepted-URL set is hard to widen quietly later; low, but cheap and best done before 0.1.0-alpha.1).
