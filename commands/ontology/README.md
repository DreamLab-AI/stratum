# ontology

`stratum-ontology` reads evidence from a member's ontology vault and from a published build of it, with every answer labelled so that a claim can be traced to the record it came from. The skill `ontology-augment` in the module [ontology](../../skills/ontology/README.md) drives it. The vault format and all building and validation are [ontomark](https://crates.io/crates/ontomark)'s; this command never writes to the vault or the build.

**What works with what is published here.** `ask`, `search`, `get`, `tree`, `ground`, `validate`, `classes` without `--reply` need only `ontomark` and Git; `resolve` and `label` read a saved file and need neither. `condense`, `refresh-plan` and `refresh` prepare or send requests to a model application (`model-tools`); `team-plan` and `team-share` to a team notebook (`memory-tools`). `label` reads a saved reply of a reasoned graph (`ontology-tools`) and contacts nothing. None of the three applications is published here yet. Without them `condense` and `refresh-plan` still print their previews; `team-plan` needs a completed refresh. Their sections below are kept because the command carries the code, and they describe what such an application must provide.

## Local ontology evidence

The [grounding workflow](../../skills/ontology/ontology-augment/SKILL.md) uses a member-selected vault. The graph application, where a deployment has one, is installed independently. Queries and previews run offline. Only explicitly approved refresh and sharing operations invoke the signed Stratum CLI and write private receipts. No command edits the vault.

Run from this directory with Git, Cargo and Ontomark 0.15.0 and Python 3 on PATH. The refresh tests use Python for a simulated signing CLI. The query tests copy the synthetic corpus into a temporary directory. They verify a guarded amendment there and build the before and after generations.

```sh
cargo test --locked -- --include-ignored
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked --release --target x86_64-unknown-linux-musl
BIN="$PWD/target/x86_64-unknown-linux-musl/release/stratum-ontology"
"$BIN" --repo tests/fixture ask Timer
```

Add `--binary "$BIN"` to the `stratum-skills bundle` invocation for the selected architecture. Include ontomark and Git. Project the reviewed catalogue and check the commands in the attached workspace. Keep the member's read-only vault and any generation outside the skill store.

Search returns up to twelve hits. Ask expands at most five seeds one hop within a twelve-document budget. Read operations have a fifteen-second deadline and a 1 MiB reply budget. Oversize or unavailable evidence degrades. For full validation diagnostics use Ontomark directly. Published class listing reads a trusted build index and a generation marker of up to 64 MiB each; a marker near that size takes about 1 GiB of memory to list classes, and half that as `--generation`. The marker describes that build; a reply carries it without its list of artefacts, which the build digest still covers. Local citation IDs are deterministic SHA-256 prefixes over the envelope. Keep saved records in private storage with the associated source revision.

## Search published classes with reviewed synonyms

Version 0.2 can filter a published generation directly. Try `stratum-ontology classes "$BUILD" --query Timer` first. Exact titles, labels and IRIs rank above substring matches. Results keep their published order within each group.

For additional vocabulary, the member can request one summary and up to six synonyms for one selected class. This replaces the search expansion step of the old condensation workflow on demand. It does not run a scheduler, write a vault cache or feed a shared memory index.

Use only an approved local model-tools installation (an application not published here). Confirm the actual local destination with the operator. Require a non-spoken `shared_chat` grant with `data_class` set to `private-ontology`, `input_receipt` set to true and a current positive policy revision. The label alone cannot establish locality. Do not use an external service or downgrade the classification. Choose a fresh private directory and inspect the exact prompt offline.

```sh
umask 077
review=$(mktemp -d)
stratum-ontology condense "$BUILD" "$IRI" --revision "$REVISION" > "$review/plan.json"
jq . "$review/plan.json"
```

Only after the member approves that disclosure and one budgeted call, use the trusted signing client and the agreed HTTPS node origin. The command sends the selected IRI, title, labels, definition, domain and parents. Keep the operation ID for reconciliation. If the reply is lost, check the operation before any further spend.

```sh
op=$(jq -er .operation_id "$review/plan.json")
jq -ec .body "$review/plan.json" | stratum --json app invoke "$INSTALLATION" shared_chat \
    --yes --origin "$ORIGIN" --operation-id "$op" > "$review/reply.json"
jq . "$review/reply.json"
```

Read the proposed terms before including the reply in a search. Supply only trusted local copies of the invocation records. Repeat `--reply FILE` for up to 128 selected classes from the same build and revision.

```sh
stratum-ontology classes "$BUILD" --query "$TERM" --revision "$REVISION" \
    --reply "$review/reply.json"
```

Exact case-insensitive synonyms come last. A page containing only suggested matches is marked degraded. The summary never participates in matching. Verify the published page before citing it. A changed build marker, changed index bytes, wrong revision, duplicate class, missing prompt digest or malformed reply stops expansion. Omit the replies to search published data alone. The digest checks input consistency. It cannot authenticate an edited local record or establish that a generated statement is true.

## Schedule a private refresh

Version 0.3 supports a finite batch on one trusted member signing host. This is optional and off by default. Use the private local grant above, an immutable published build, the member's normal CLI configuration and a private local filesystem supporting directory locks. Keep the signing client outside any application container. Confirm the previous scheduler has relinquished this work before enabling a replacement. Never point two signing hosts at the same task.

Select 1 to 32 distinct class IRIs. Budget one request per class with a 60-second timeout per invocation. Give each batch its own empty directory. The allowed window uses Unix seconds, includes the start and excludes the end. Its length cannot exceed 24 hours. The following preview starts the window in ten minutes and allows one hour for dispatch.

```sh
umask 077
state=$(realpath "$(mktemp -d "$HOME/ontology-refresh.XXXXXXXX")")
start=$(($(date +%s) + 600))
stratum-ontology refresh-plan "$(realpath "$BUILD")" "$state" \
    --origin "$ORIGIN" --installation "$INSTALLATION" --revision "$REVISION" \
    --from "$start" --until "$((start + 3600))" "$IRI_ONE" "$IRI_TWO" > "$state/plan.json"
jq . "$state/plan.json"
```

Review every request, the exact route, account, window and budget. Retain the top-level sha256 independently as APPROVED. Never read the approval back from a mutable file at dispatch time. On a Linux signing host with a user systemd manager, schedule a single activation after approval. Run `env PATH="$TRUSTED_PATH" sh -c 'command -v stratum'` first: if the client cannot be started, the start file is already written and the batch holds, although nothing was sent. Set TRUSTED_PATH to the reviewed executable directories including stratum. Confirm the service runs under the intended member account and can reach the signing client without interactive input.

```sh
systemd-run --user --on-calendar="@$start" --timer-property=AccuracySec=1s \
    --setenv="PATH=$TRUSTED_PATH" "$(command -v stratum-ontology)" \
    refresh "$state" --approve "$APPROVED"
```

Keep the printed unit name. To pause further dispatch, create `$state/PAUSED` and stop the timer. Check for an in-flight operation independently. A pause cannot recall a sent request. An expired window prevents new dispatch. The transient timer does not ensure delivery across a reboot. A missed batch needs review. A new build requires a fresh preview and approval. This does not grant rolling permission to send new vault contents.

### Check completion and recovery

```sh
stratum-ontology refresh "$state" --check "$APPROVED"
```

The check runs offline and succeeds only for a complete batch against the approved build. Retain the reported receipt digest independently. Inspect the zero-based reply files in plan order before supplying selected paths to `classes --reply`. The summaries and synonyms remain unverified.

Each attempt starts with a durable start file. The client records its response before validating the operation and prompt receipt. A repeated approved invocation reuses valid replies, then continues at the first unstarted class within the window. A complete batch needs no signing client for replay. The directory lock protects only this local state. Preserve the directory and never recreate it to retry. The operation ID for a class is the same as its manual preview on the same generation and policy revision.

If a start lacks an answer, inspect the operation with the node operator. Retain the original records. Only an independently recovered exact CLI response for that operation belongs in the missing reply file. Without that evidence keep the batch on hold. A failed or invalid response also stops processing. Local digests detect accidental drift and cannot attest to a provider or recover lost responses.

## Share selected hints with a team

Version 0.4 adds an optional, separate export from a completed refresh to a team notebook (the memory-tools application, not published here). Use it only when the member explicitly requests sharing. Private refreshes never invoke memory-tools. The existing personal memory service stays independent. There is no automatic ingestion, synchronisation, replacement or fallback.

Check the completed private batch and its independently retained receipt_sha256. Confirm the signing account, node, team membership, embedding endpoint and retention policy. Use a separate memory-tools 0.2 or later installation on the same node. Require an active contributor or curator grant. Select only IRIs from the completed refresh. One refresh directory supports one sharing batch. The example permits dispatch for one hour and retains the notes for seven days.

```sh
umask 077
start=$(date +%s)
stratum-ontology team-plan "$state" --receipt "$REFRESH_RECEIPT" \
    --installation "$MEMORY_INSTALLATION" --space "$TEAM_SPACE" \
    --revision "$MEMORY_REVISION" --ttl 604800 \
    --from "$start" --until "$((start + 3600))" "$IRI_ONE" "$IRI_TWO" \
    > "$state/team-plan.json"
jq '.plan | {origin, selection, requests: [.calls[].body.stratum_provider | .input |= fromjson]}' "$state/team-plan.json"
jq -r .sha256 "$state/team-plan.json"
```

The preview runs offline. Review the exact requests, including the lookups which also disclose the note text. Each note carries the selected IRI, proposed summary and synonyms, an unverified label and the originating model operation ID. The exporter omits the vault, definition and prompt fields, but generated text can repeat private material. Check every word before disclosure. Choose a lifetime of 1 to 31,536,000 seconds. Expiry hides the entry from reads. Backups may retain it.

Keep the approved team digest separately. Only after explicit approval run the following on the trusted signing host.

```sh
stratum-ontology team-share "$state" --approve "$TEAM_APPROVAL"
stratum-ontology team-share "$state" --check "$TEAM_APPROVAL"
```

Allow one access check, then one lookup per selected class, then one put per class. Matching or ambiguous existing text in the author's generation stops the batch before writes. Concurrent writers and different authors can still create duplicates. Keep one writer per batch. Each put commits independently. Earlier notes remain visible if a later call fails. Keep the returned IDs, versions and receipt digest privately. Verify published text with get, especially if the broker reported redaction. The offline check verifies the local record only.

The same PAUSED file, lock and interruption rules apply. Preserve team-start, team-reply and team-complete files. If a response is missing, use that application's lost acknowledgement procedure with the matching team-plan request and original membership generation. Never treat a lookup result as a replacement acknowledgement. Keep the batch on hold until reconciled.

## Check

```sh
cargo test --locked --manifest-path commands/ontology/Cargo.toml
```

runs five tests and reports three as ignored: those three drive `ontomark`. With `ontomark` 0.15.0 and Git on `PATH`, `cargo test --locked -- --include-ignored` runs all eight. The refresh tests use Python 3 for a simulated signing client, which they execute from the temporary directory; where that is mounted `noexec`, set `TMPDIR` to one that is not. Nothing in the tests contacts a node or a model.

## Licence

`MIT OR Apache-2.0`; both texts are in this directory. See [NOTICE](NOTICE). `publish = false`: the command is built from this tree at a full commit id.
