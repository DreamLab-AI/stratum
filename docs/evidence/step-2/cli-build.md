# Step 2 client: build report

Date: 4 December 2026. Scope: `crates/stratum-node-cli` only, plus one line each for `tar` and `zstd` in the root `[workspace.dependencies]`. Nothing is committed; every change is in the working tree. The client still depends on no workspace crate but `stratum-node-core` and `stratum-node-config`, and neither was edited.

## Outcome

- Every command in the brief is in, with rustdoc on every public item, compiling examples and tests against stand-ins written in test code.
- All four gates pass (output at the end): `cargo fmt -p stratum-node-cli -- --check`, `cargo clippy -p stratum-node-cli --all-targets -- -D warnings`, `cargo test -p stratum-node-cli` (151 passed, 0 failed) and `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-node-cli --no-deps`.
- One defect found that would have broken `join`, `export` and any repeated command against the real gate: two identical signed requests in the same second are the same event. It is worked around in the client without changing the wire format; the root cause is in `stratum-node-core` and is not fixed there (see [Problems found](#problems-found-in-the-contract-or-the-shared-crates)). Each command that signs now takes up to one second longer.
- No `unsafe`, no `unwrap` outside tests, no stub, no TODO. The workspace version is unchanged.

## Commands added

| Command | Where | Notes |
|---|---|---|
| `stratum invite create <did> [--expires-in <d>] [--connect <host:port>] [--operation-id] [--expect-node]` | loopback API, administrator | `POST /api/v1/invitations` with `{node, operation_id, subject, expires_in}`. Prints identifier, subject, expiry, origin, node DID and the shell-quoted `stratum join …` line. |
| `stratum invite list` | loopback API | `GET /api/v1/invitations`. |
| `stratum invite revoke <invitation> [--operation-id]` | loopback API | `POST /api/v1/invitations/{id}/revoke`; response must name the invitation and `revoked`. |
| `stratum member list` | loopback API | `GET /api/v1/members`; shows capacity, state, pod URL, operation and last error. |
| `stratum member repair <did> [--yes]` | loopback API | Prompts unless `--yes`. `POST /api/v1/members/{pk}/repair`. |
| `stratum member cancel <did> [--yes]` | loopback API | Prompts unless `--yes`. Response must say `cancelled`. |
| `stratum join --invitation --node --origin [--connect] [--wait-secs 120] [--yes]` | gate | Notice checks, resume check, prompt, redeem with one identical resend, bounded poll, probe, confirm. |
| `stratum pod ls\|get\|put\|rm` | gate | `get -o` writes a new `0600` file; `put` supports `--content-type`, `--if-match`, `--create-only`; `rm` prompts. |
| `stratum pod acl get\|put` | gate | ACL beside the path via `PodPath::acl_path`; the pod root's is `/pods/<pk>.acl`. |
| `stratum export -o <archive.tar.zst> [--force]` | gate | Walk, archive, manifest beside it; details under E2.21. |

Tenant commands take `--origin` (`STRATUM_ORIGIN`) and `--connect` (`STRATUM_CONNECT`). The client opens plain HTTP to the connect address, sends `Host: <canonical authority>`, and signs `<canonical origin><path>`. They sign with the global `--key-file`, which is now documented as the operator's key for administrator commands and the tenant's own for tenant commands.

New public items (all documented, re-exported once from the crate root): `CanonicalOrigin`, `Scheme`, `ParseOriginError`, `ConnectAddress`, `ParseConnectError`, `GateTarget`, `JoinOptions`, `DEFAULT_WAIT`, `InviteOptions`, `parse_duration`, `MAX_INVITATION_LIFETIME`, `PutOptions`, `WriteCondition`, `ExportOptions`, `MAX_EXPORT_ENTRIES`, `MAX_EXPORT_BYTES`, `MANIFEST_FORMAT`, `MANIFEST_FORMAT_VERSION`, `MANIFEST_SUFFIX`, the `Session` methods for each command, `CliError::TimedOut` and `CliError::ExportIncomplete` (the enum is `#[non_exhaustive]`), and the new `exit` constants. Nothing public was removed or renamed; `Session::new` is unchanged.

## Exit statuses added

Nothing already published was renumbered. Codes 0–22 and 64 are as in Step 1.

| Code | Meaning |
|---|---|
| 8 | `join`: the pod was not provisioned within `--wait-secs`; rerun to continue |
| 9 | `export`: archive and manifest written, but entries changed, vanished or were skipped |
| 23 | `capacity_exhausted` |
| 24 | `invitation_refused` |
| 25 | `invitations_disabled` |
| 26 | `gate_unavailable` |
| 27 | `too_many_requests` |
| 28 | `misdirected_request` |
| 29 | `method_not_allowed` |
| 30 | `insufficient_storage` |
| 31 | `precondition_failed` (a bare 412 from the pod server) |

The table is in `exit.rs`, in `--help` (`EXIT_CODES` in `main.rs`) and in the README.

## E2.27, clause by clause

| Clause | Test |
|---|---|
| `invite create\|list\|revoke` | `membership.rs`: `invite_create_uses_the_configured_lifetime_and_prints_the_join_line`, `invite_create_json_and_explicit_lifetime`, `invite_create_refuses_bad_lifetimes_and_wrong_nodes_locally`, `invite_list_and_revoke` |
| `member list\|repair\|cancel` (repair and cancel confirm) | `membership.rs`: `member_list_repair_and_cancel` |
| `join`, `pod ls\|get\|put\|rm\|acl`, `export` exist and work | `tenant.rs`: `join_end_to_end`, `pod_put_get_ls_rm_happy_path`, `conditional_writes`, `acl_commands_address_the_acl_beside_the_path`; `export.rs`: `export_holds_the_callers_bytes_and_unpacks_to_them` |
| Tenant commands take the canonical origin and `--connect`, plain HTTP, sign the canonical URL | The stand-in gate verifies every `Authorization` against `https://stratum.test<target>` and refuses any `Host` but `stratum.test`; every tenant test asserts it recorded no violation. `the_tenant_key_file_is_the_global_key_file` drives the flags as well as the environment. |
| An `https://` origin without `--connect` is refused with the public-origin message | `tenant.rs`: `https_without_connect_is_refused_and_http_needs_a_loopback_origin`; unit test `origin::tests::https_without_connect_is_refused_and_http_needs_loopback` |
| An `http://` origin without `--connect` connects to its own host and port | `tenant.rs`: `an_http_origin_on_loopback_is_reached_at_its_own_address` |
| `join` shows the notice | `join_without_yes_needs_a_terminal_and_redeems_nothing` (notice text on standard error, exit 6 without a terminal) |
| `join` checks the node it reached is the invitation's | `a_node_other_than_the_invitation_names_is_refused` (exit 7, nothing signed) |
| Notice hash checked locally against reported and built-in | `a_notice_that_is_not_the_known_one_is_refused_before_signing` (altered text with a consistent hash, a wrong reported hash, another origin; only the unsigned notice fetch is sent) |
| `join` writes and reads the probe before it confirms | `join_end_to_end` (PUT with `If-None-Match: *`, GET, DELETE, then confirm, in that order); `a_probe_that_reads_back_differently_is_refused_and_not_confirmed` |
| Lost redeem response: identical resend once | `a_lost_redemption_response_is_resent_identically_once` (two redeems with byte-identical `Authorization` and body; every other event distinct) |
| Re-running after a partial run is safe | `join_resumes_after_a_partial_run` (confirmation fails with 507 → member left `provisioned`; second run redeems nothing and activates; third run on an active member succeeds) |
| Bounded wait, `last_error` shown | `join_waits_a_bounded_time_and_shows_the_last_error` (exit 8) |
| Every signed request uses a fresh event | The stand-in refuses a repeated event ID with 401 on every route (the redeem looks up its stored response first, as E2.5 requires), so every test depends on it. `join_end_to_end` and `export_holds_the_callers_bytes_and_unpacks_to_them` also assert all event IDs distinct; `pod_put_get_ls_rm_happy_path` runs the same `pod get` in back-to-back processes |
| Path validation before sending; the Step 2 character rule named | `refused_paths_send_nothing` (space, `%20`, non-ASCII, `..`, `//`, `/etc/passwd`, uppercase key, container for put, `?`; the stand-in records no request); unit test `pod::tests::command_line_paths_resolve_or_say_why_not` |
| Another member's pod by absolute path | `another_members_pod_is_addressed_absolutely_and_refused_without_a_grant` |
| Exit status for each new error code | `admission_errors_map_to_their_exit_codes` (redeem route), `pod_errors_map_to_their_exit_codes` (all eight codes in the envelope on a pod route, plus bare 401/403/404/405/412/413/507/418 from the pod server), `membership_errors_map_to_their_exit_codes` |
| `--json` for every new command | `join_json_report`, `export_json_report`, `invite_create_json_and_explicit_lifetime`, `invite_list_and_revoke`, `member_list_repair_and_cancel`, `pod_put_get_ls_rm_happy_path` (get, ls, rm), `conditional_writes` (put); error reports in `pod_errors_map_to_their_exit_codes` via `run_json` |
| No secret in any output | Every `Fixture::run` in the three new files runs the Step 1 sweep (operator secret in hex, nsec, bech32 payload, base64; bootstrap token). `tenant.rs::no_authorization_value_reaches_the_output`: a stand-in that echoes the `Authorization` value and its token in error messages and details, across `pod get\|ls\|put\|rm\|acl get` and `export` in both output modes, and a redeem. `membership.rs::no_authorization_value_reaches_the_output`: the same across every `invite` and `member` command. Output shows `<redacted>` and neither form. |

## E2.21, clause by clause

| Clause | How | Test |
|---|---|---|
| Walks the caller's own pod over signed requests | Breadth first from `/pods/<pk>/`, every request signed by the caller | `export_holds_the_callers_bytes_and_unpacks_to_them` (every request's signer is the caller) |
| `.tar.zst` archive | `tar` builder over a zstd encoder over a hashing writer; containers as directories, `pods/<pk>/…` and `pods/<pk>.acl` | same test unpacks with `tar` + `zstd` and compares bytes, including a binary file |
| Manifest beside it: path, size, SHA-256, content type, archive SHA-256 | `<archive>.manifest.json`, written after the archive is finished, with `archive.{name,size,sha256}` | same test recomputes the archive hash and checks entry fields |
| Resolves each child against the listing's address | Three forms only: absolute on exactly the canonical origin, root-relative, relative to the container fetched; dot segments are never resolved away | `listing::tests::three_forms_resolve_under_the_container` |
| Follows only on the canonical origin, gate path rules, under the caller's pod root | Refused: another origin (scheme, host or port), `//authority`, other schemes, `?`/`#`/`%`/whitespace, any `PodPath` failure, another owner, not strictly under the listed container | `listing::tests::everything_else_is_refused`; `hostile_listings_are_not_followed` (foreign pod, other origin, dot segment, a path outside the container, `//authority`, a redirect: all six skipped and reported, none requested) |
| Does not follow redirects | `max_redirects(0)`; a 3xx on a listing or entry is recorded as skipped and `Location` is never read | `hostile_listings_are_not_followed` |
| Fetches the root ACL; asks for the ACL beside every container and resource; records which exist | 404 means none; `acls` in the manifest | `export_holds_the_callers_bytes_and_unpacks_to_them` (root, container and resource ACLs listed; `c.md.acl` asked for and absent) |
| `.acl`-named children not fetched twice | One visited set across listed children and ACLs | same test: no resource path is fetched twice although `a.txt.acl` is both listed and beside `a.txt` |
| A's export holds A's bytes and none of B's | — | same test (B's key and bytes absent from the archive) |
| Changed or vanished entries reported | 404 on a listed child → vanished; after the walk, `HEAD` on every file (entity tag compared with the bytes received) and a second listing of every container | `entries_that_vanish_or_change_during_the_walk_are_reported` (exit 9, both files written) |
| Stops at 100,000 entries or 64 GiB | Checked before each entry and after each body | `export::tests::the_walk_stops_at_the_limits` (boundaries; not driven end to end) |
| Temporary name, rename on success, no overwrite without `--force` | `0600` temporaries created exclusively beside the target; renamed after `zstd` finish and `fsync`; directory synced; removed on failure | `an_existing_archive_is_replaced_only_with_force`, `a_failed_walk_leaves_nothing_behind` |

## Decisions the contract did not settle

1. **`--connect` must be a loopback literal**, by the same rules as `--url` (`127.0.0.0/8`, `[::1]`, `localhost` dialled as `127.0.0.1`), and so must an `http://` origin used without it. E2.27 says "on a local address"; a signed request sent in clear text off the machine could be captured and spent (C06).
2. **`--origin` follows `node.canonical_origin`'s spelling rules** (lowercase host, no default port, no path) but also accepts `http://`, so a loopback test node can be named. A single trailing `/` is dropped.
3. **`join` asks for the caller's operation before redeeming.** 403 or 404 from `GET /api/v1/admission/operation` is read as "not a member". A 401 is not: it means the request itself was refused (clock, replay, signature), so it is reported as an error instead of being hidden behind the notice prompt and a redemption. The contract does not say which status a non-member gets; the controller should answer 403 or 404.
4. **The confirm body's `operation_id` is the membership's provisioning operation**, from the redeem or operation response, not a fresh ID. The wire table names the field without saying which.
5. **While `reserved`, an empty `pod_url` is accepted**; any non-empty URL must be exactly `<origin>/pods/<pk>/`, and from `provisioned` on it must be that.
6. **The resend fires on any transport failure of the redeem**, including one before the request left; resending an identical request that never arrived is a first send. Exactly one resend.
7. **A re-run on an `active` member probes and confirms again.** "Confirming twice is harmless" (E2.8), and it re-checks that the pod works.
8. **`invite create` without `--expires-in` reads `membership.invitation_ttl_secs`** from `GET /api/v1/config` (parsed with `stratum-node-config`), because `expires_in` is a required integer and a fixed client default would override the node's setting. Lifetimes over 30 days or of zero are refused locally.
9. **The invitee's command line needs a connect address the response does not carry.** `invite create --connect` sets it; the default is `127.0.0.1:7461`, the gate's default port. It is omitted when the origin is itself a loopback `http://` address. Words a shell would read specially (an IPv6 origin) are single-quoted.
10. **Pod error bodies are not the envelope.** On a pod route a body that is not the envelope is named after its status (`not_found: HTTP 404 from the pod server`) and never echoed; on admission and loopback routes a missing envelope stays a protocol error, as in Step 1.
11. **Exit 31 `precondition_failed`** for a bare 412, which the contract does not list but `--if-match` and `--create-only` produce.
12. **Exit 8 and 9 are local conditions** in the single-digit band. Export exits 9 after writing both files if anything changed, vanished or was skipped (a redirect means content is missing), so a script cannot mistake an incomplete archive for a clean one.
13. **Export reports, beyond changed and vanished, `unverified`**: an entry whose recheck answered something other than 2xx or 404. It does not fail the export.
14. **Archive layout and modes.** Paths without the leading `/`; containers as directory entries; files `0600`, directories `0700`, mtime the export's start; the archive and manifest `0600`. Entries are spooled one at a time to a `0600` temporary beside the target, so the walk never holds more than one resource on disk or in memory.
15. **Request framing.** Bodies are always sent from memory, so every `PUT` carries `Content-Length` and never `Transfer-Encoding`; a file over 1 GiB (the ceiling of `limits.max_pod_body_bytes`) is refused before anything is sent. Resource reads send `Accept: */*` so content negotiation cannot replace the bytes; listings send `application/ld+json`; admission routes `application/json`. The stand-in also checks that no `Accept` or `User-Agent` is doubled.
16. **`pod get` without `-o`** writes raw bytes into a pipe and escaped text on a terminal; `--json` requires `-o`, because a JSON report cannot carry arbitrary bytes.
17. **`pod rm` of the root ACL is refused locally** (exit 64) as well as by the gate (405), because it would lock the owner out.
18. **`pod ls` adds a missing trailing `/`.**
19. **Every `Authorization` value sent is registered for redaction**, through the gate and on the loopback API alike (`sign-challenge` still prints its header, by design). **Only the most recent 32 forms are kept**: an export signs one request per entry, a node can only echo a value in the answer to the request that carried it, and that answer is reported before the next is signed.
20. **The probe** is `stratum-join-probe-<16 hex>` at the pod root (no leading dot, which the pod server refuses), written create-only.
21. **Existing published text kept.** `CliError::NotConfirmed` still reads "not applied: confirm interactively or pass --yes"; the variant's doc now says the new commands that ask first return it too.

## Problems found in the contract or the shared crates

1. **Identical signed requests in one second are one event.** `NostrSecretKey::sign_request` builds the event from key, `created_at` (whole seconds), kind and tags only; the auxiliary randomness changes the signature, not the event ID. Two identical requests signed in the same second carry the same event ID, and the gate's replay cache (E2.13) or the pod server (the spike: "200 then 401") refuses the second. This bites within one process (two `join` polls of `/operation`, the export's second listing of a container) and across processes (`stratum pod get x` run twice in a row, a rerun `join`, a scripted E2.9 matrix that repeats a request after a grant). Found by a test asserting distinct event IDs during `join`; a review then found the cross-process case. **Worked around in the client, wire format unchanged** (`client::sign`): within a process the same method, URL and body are never signed twice in one second (the second signing waits for the clock to tick); and before its first signature every process waits for the clock to enter a new second, so a command started after another has finished always signs in a later second. Cost: up to one second per signing command, a little more on an in-process repeat. Two processes running *concurrently* that sign the identical request in the same second can still collide; nothing in the client can prevent that without changing the event. `stratum-node-core` was not edited. The clean fix belongs in core, for example an optional nonce tag (the core verifier ignores unknown non-empty tags; whether the pod server does is unverified, so this is the lead's call). Any other component that signs requests (the lead's acceptance tests, the gate's tests, a future client) needs the same care.
2. **No contract text found impossible.** The points in "Decisions" above are gaps, not contradictions.

## Dependencies added

| Crate | Line in root `[workspace.dependencies]` | Why |
|---|---|---|
| `tar` | `tar = { version = "0.4", default-features = false }` (resolved 0.4.46) | Archive writing; the `xattr` default is not needed to write. |
| `zstd` | `zstd = { version = "0.14", default-features = false }` (resolved 0.14.x, bundling libzstd 1.5.7 via `zstd-sys`) | Compression. The defaults (`legacy`, `arrays`, `zdict_builder`) are not needed. `zstd-sys` builds the C library with `cc`, so installing the client needs a C compiler. |

Neither line existed before; each was added once and checked by grep. If the controller engineer adds the same crates, they should reuse these lines (a second key would break every crate). `sha2` (already a workspace dependency) was added to the client's own `Cargo.toml` for streaming hashes. No new cryptography: SHA-256 from `sha2`, signing through `stratum-node-core`.

## Tests

| Target | Tests | New |
|---|---|---|
| unit (`src/`) | 18 | 13: origin 2, gate 1, listing 3, pod 2, admin 2, export 3 |
| `tests/tenant.rs` | 21 | all |
| `tests/export.rs` | 6 | all |
| `tests/membership.rs` | 7 | all |
| `tests/gate_support/mod.rs` | — | the stand-in gate |
| `tests/support/mod.rs` | — | the fake node gained the invitation and member routes |
| Step 1 targets (config, key_files, round3, secrets, setup, sign_audit_backup, status_and_errors, url) | 85 | unchanged, all pass |
| doctests (README and rustdoc) | 14 | origin 3, `parse_duration` 1, one `exit` example extended |
| **Total** | **151 passed, 0 failed** | |

None of these needs the real gate, controller or pod server.

Not covered by these tests, for the lead's end-to-end run:

- the real controller's status for a non-member on `/operation`: it must be 403 or 404 (decision 3);
- the confirm body's `operation_id` (decision 4);
- whether the real pod server lists per-resource ACLs, how it answers `HEAD` on an ACL, and whether it ever answers 403 to the owner for a listed `.acl` child, which would currently stop the whole export with exit 12;
- the 100,000-entry and 64 GiB limits driven end to end;
- two clients signing the identical request concurrently in the same second (problem 1).

## Gate output (final lines, read)

`export CARGO_TARGET_DIR=/home/devuser/workspace/.tmp/target-cli` for all four.

`cargo fmt -p stratum-node-cli -- --check` (exit 0, no output):
```
(no output)
```

`cargo clippy -p stratum-node-cli --all-targets -- -D warnings` (exit 0):
```
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.15s
```

`cargo test -p stratum-node-cli` (exit 0; 151 passed, 0 failed across 14 result lines, doctests included; final lines):
```
test crates/stratum-node-cli/src/session.rs - session::Session (line 111) ... ok

test result: ok. 14 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.74s
```

`RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-node-cli --no-deps` (exit 0):
```
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.11s
   Generated /home/devuser/workspace/.tmp/target-cli/doc/stratum_node_cli/index.html and 1 other file
```
