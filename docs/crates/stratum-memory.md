# stratum-memory

A per-tenant memory server for agents: an MCP server that listens on a Unix socket and stores entries in a RuVector Postgres database. Internal to the node: it is not published to crates.io (`publish = false`). It has no database of its own to manage beyond the table it creates in `stratum` mode.

## What it is for

An agent in a pod reads and writes durable notes through six tools: `memory_store`, `memory_search`, `memory_retrieve`, `memory_list`, `memory_delete` and `memory_health`. The server speaks newline-delimited JSON-RPC (MCP, protocol `2024-11-05`) on the socket given by `--socket` (mode `--mode`, default `666`; the directory is owner-scoped). A bridge process relays it to the agent's stdio. A second, read-only socket for the controller is described under [The grant socket](#the-grant-socket).

## The two schema modes

`--schema` (`STRATUM_MEMORY_SCHEMA`) is `auto` (default), `stratum` or `agentbox`. `auto` picks `agentbox` when `public.memory_entries` already has an `embedding` column, otherwise `stratum`.

- **`stratum`**: this server's own table `memory_entries(namespace, key, value text, tags text[], created_at, updated_at, tsv, expires_at)`, created at start if absent. Search is full text plus `ILIKE`. Reads and writes are allowed. Semantic recall is optional.
- **`agentbox`**: a table **shared** with an older, governed memory server (`id`, `value jsonb`, `metadata jsonb`, `embedding ruvector(384)`). The governed server enforces many rules this one does not, so under decision D16 this mode is **read-only** here until a conformance suite passes.

The [team memory service](../guides/team-memory.md) uses a separate database and broker-only socket. It cannot be combined with either tenant vectors or a grant socket. The service believes the actor, generation, dispatch, role, space and expiry in each call and checks only their form; it refuses any connection from an account other than the one that owns its socket (its own, which the broker must share). **No broker ships in this repository**: the controller passes a verified member's identity to an operator broker over `--provider-socket` unsigned, and the broker that adds roles and forwards calls is a separate deployment's.

**Verified identity (opt-in, `--team-controller` with `--team-grants`).** On `main` after `0.1.0-alpha.30` and unreleased. With both flags the store stops believing the broker about who is calling. Each `team_memory` call must carry an `attestation` argument: the controller's signed statement of the actor, generation, dispatch, tool and operation (a NIP-01 event of kind 27240 signed with the key the controller is given by `--provider-attestation-key`; see [stratum-work-wire](stratum-work-wire.md) `attest`). The store refuses a call whose attestation is missing, signed by another key, more than 60 seconds old or 5 seconds in the future, names another actor, generation, dispatch or operation, binds a different call (the attestation's `call` digest must equal the digest of the `space`, `op` and `input` the store was given, so a rewritten value, delete target or space is refused, and so is an attestation with no `call`), or repeats a dispatch it has already accepted. A refused call does not spend its dispatch. The record of accepted dispatches is kept in memory, so to stop a restart reopening one, the store also refuses an attestation signed before its own start plus the 5 second skew: the previous process can only have seen attestations signed before then, and every later one only this process. Calls signed in the first five seconds after a start, or in flight across it, are refused with `attestation signed before this store's restart; retry the call` and must be retried. This assumes the store's clock does not step backwards across a restart and that one store process serves the team database. It then reads the operator's grants file (JSON `{"grants":[{"actor","generation","role","expires_at"}]}`, read on every call, refused at start and on every call if it or its directory is owned by the store's account or writable by group or others) and refuses a member with no grant or a grant for another generation. The call's `role` and `expires_at` are no longer believed: they are **upper bounds**, narrowed to the grant's role and expiry, so a broker can still lower what a member may do but cannot raise it. `space` is checked against the store's own as before. Without the two flags nothing changes: `attestation` is accepted and ignored, and the fields are believed as described above. Today's operator broker (dreamlab-stratum `providers/model-broker`) does not yet forward `attestation`, and its strict frame refuses the controller's new field, so turn the controller's key and these flags on together with a broker that does.

## Optional tenant semantic search

Leave `--tenant-vectors` unset for ordinary full-text search. An active endpoint in `memory_health` only confirms connectivity and any configured identity check. To add semantic search, set the following options on the service for one tenant with that member's approval. Select a trusted local endpoint because the embedding protocol uses HTTP.

```sh
--tenant-vectors new --embed-url "$LOCAL_EMBED_URL" --embed-model "$MODEL" --embed-fingerprint "$PIN"
```

- **new** embeds future writes and search queries, including searches on the grant socket. Earlier notes remain available by text. Each embedding uses the first 2,500 characters of the value or query and the fixed identity probe. A failed probe or embedding refuses the operation. The server commits the new value, vector, digest, model fingerprint and expiry together.
- **backfill** additionally sends existing visible values to the endpoint before opening either socket. Schedule downtime, retain a backup and stop competing writers. Completed rows survive interruption. Restart with the same options to resume. The service skips expired rows, leaves timestamps and deadlines intact and checks the value again after embedding. Return to `new` for ordinary starts.

Compare `tenant_indexed` with `entries` in `memory_health` to check coverage. The search response reports `hybrid`. Within the permitted namespace, text matches come first, followed by other notes with cosine similarity of at least 0.55. An older writer changing a value or a change in the configured model invalidates that vector for search until reindexed. The server checks a SHA-256 digest of the entire value. Ranking scans visible notes, so measure latency before using this on a large database.

Remove the option to return to text search. The extra columns remain on disk. This operation does not transfer any notes to or from a team space or the governed Agentbox corpus.

## Tenant entry expiry

In native `stratum` mode, give `memory_store` a lifetime in whole seconds when an entry should be temporary.

```json
{"namespace":"notes","key":"build-status","value":"Waiting for review","ttl":3600}
```

Use either `ttl` or its compatibility alias `ttl_seconds`. Supplying both, a non-integer or a value outside 1–2,147,483,647 fails before writing. Each successful store replaces the entire entry. A new lifetime starts at the database write. Omitting it on replacement makes that entry persistent.

The server adds a nullable deadline to existing native tables at startup. Existing entries remain persistent. The database clock controls visibility. At the deadline, retrieval, search, list and the native health count exclude the entry. Grant socket reads use the same deadline. A grant can expire earlier. Neither expiry recalls an answer already sent.

Expired rows remain on disk and in backups until removed. The owner can still delete or overwrite the key. Keep backups private and use an expiry-aware server after restoring a database. An older binary can expose expired rows. A backup taken before deadlines were introduced cannot reconstruct them.

The server refuses forced native mode on a detected shared embedding table. The `agentbox` layout retains its separate metadata rules. This server refuses TTL arguments on that layout even when writes are explicitly enabled.

## What is refused, and why

In `agentbox` mode `memory_store` and `memory_delete` are refused **before any argument is read or SQL runs**. The result has `isError: true` and a structured body:

```json
{
  "success": false,
  "error": "memory_store refused: the shared agentbox schema is read-only in this server (decision D16). Write through the governed memory service instead.",
  "refused": true,
  "tool": "memory_store",
  "schema_mode": "agentbox",
  "writes_enabled": false
}
```

The reasons are the findings the inventory made against writing the shared table: a store can succeed with no embedding, an upsert replaces `metadata` wholesale and can keep an old vector against a new value, and a delete removes every row for (namespace, key) whatever wrote it, protected namespaces included.

**The opt-in.** `--unsafe-shared-writes` (`STRATUM_MEMORY_UNSAFE_SHARED_WRITES`) lifts the refusal. It bypasses the decision, is unsupported, and logs a warning at start. The supported write route is the governed memory service. `memory_health` reports `embeddings` (`degraded` with no `--embed-url`; with one, `active` only after the endpoint answered a probe within 3 seconds, otherwise `unreachable` with the reason), `schema_mode`, `writes_enabled`, `read_only`, `unsafe_shared_writes` and, in `agentbox` mode, `protected_namespaces`.

**A database of the server's own.** The table's layout does not say who governs it: a member's private database can carry the `agentbox` layout too (found on a host, where an upgrade would have made a member's own store refuse every write). `--own-database` (`STRATUM_MEMORY_OWN_DATABASE`) is the operator's statement that nothing else writes this database; writes are then taken, `memory_health` reports `own_database: true`, and no warning is logged. It cannot be combined with `--unsafe-shared-writes`. Decision D16 still holds, since there is one writer. Do not set it on a corpus another server writes.

## The grant socket

`--grant-socket <path>` opens a second listener in the same process, on the same database connection. It is for the node's controller alone, which uses it to answer a request from a federated node under a member's memory grant (Step 4e). The socket is the caller's role: nothing on it identifies a caller, so what it can do is fixed by what it offers.

- **Two tools.** `tools/list` shows `memory_search` and `memory_retrieve`. Every other tool, the four others of the member socket and any unknown name, is refused **before any argument is read**, with `isError: true`, `"refused": true` and `"socket": "grant"` in the body.
- **A named namespace.** `namespace` is required, must be a non-empty string and is never `"*"`. There is no call on this socket that reads every namespace or an unnamed one. A row from any other namespace is dropped from a result even if the query returned it.
- **Bounded output.** `limit` is clamped to 1 to 10 (10 when absent). A search row carries `namespace`, `key`, `score` when the search produced one, and `snippet`, the first 300 characters of the value; it never carries the value, tags, metadata or the source type. A retrieve returns `found`, `namespace`, `key`, at most 3,000 bytes of `value` cut on a character boundary, `truncated`, and `value_bytes`, the stored length.
- **Only the admitted arguments reach the tool.** The call is rebuilt from the tool name, the namespace, the query or key and the clamped limit. Anything else the caller sent is dropped.
- **Mode.** `--grant-socket-mode` (default `600`, the owner alone). The controller must run as the same user, or the operator widens the mode to a group both share. It may only be given with `--grant-socket`. The mode is set just after the socket is bound, so keep its directory owner-scoped. **Never mount this socket into a workspace.**
- **Not for a shared corpus.** The server refuses to start with `--grant-socket` when the schema is `agentbox` and `--own-database` is not set: a corpus another server governs is not one member's to grant (decision D16). `--unsafe-shared-writes` does not lift this. The path must differ from `--socket`, and must not be in the directory of `--socket` or below it, once both are resolved: the runner mounts the directory holding a member's `memory.sock` into their workspace, so the grant sockets need a directory tree of their own (for example `/srv/stratum-mg/<owner>/memory-grant.sock` beside `/var/lib/stratum-memory/<owner>/memory.sock`).

A search result on the grant socket:

```json
{ "success": true, "count": 1, "results": [ { "namespace": "project-notes", "key": "plan", "score": 0.71, "snippet": "…" } ] }
```

A retrieve result:

```json
{ "success": true, "found": true, "namespace": "project-notes", "key": "plan", "value": "…", "truncated": true, "value_bytes": 5120 }
```

The member socket is unchanged: its six tools, its limits and its reading of `"*"` are as before.

## Results

Every tool result has `"success": true` or `"success": false` in its structured body. The body is sent both as `structuredContent` and as the JSON text content; failures also set `isError`. Existing fields are unchanged. The one non-additive change is that an error's text content is now a JSON object whose `error` field holds the message the plain text used to carry. A downstream hook that treats a store as failed only on `success === false` now sees every failure.

## Bounds

A request line over 8 MiB closes the connection after a JSON-RPC error, and each socket serves at most 32 clients at once (the next is closed unanswered). A failed `accept` is logged and retried, not fatal. The embedding client gives up on a connect after 10 s and on a whole call after 30 s, refuses a response over 1 MiB, and decodes a chunked body as bytes, so a chunk boundary inside a multi-byte character cannot panic the process.

## Fail closed on embedding

In `agentbox` mode with the unsafe flag, a store embeds `namespace key value` first. If an embedding endpoint is configured (`--embed-url`) and the call fails, the store is refused with `success: false` and nothing is written. With no endpoint configured the behaviour is unchanged. Opted-in tenant vectors also require a successful embedding before any write.

## Verify embedding identity

For vector-backed memory, supply `--embed-fingerprint` with the independently reviewed `fingerprint` from the corpus's version 1 embedding identity record. The value starts with `emb1-384-` followed by 16 lowercase hexadecimal digits. Keep the pin with the corpus backup. Never derive a replacement from an unexplained mismatch. Review re-embedding and recall before changing it.

A configured pin requires an endpoint. Before opening the database or serving either socket, the server embeds the fixed compatibility probe and checks its quantised fingerprint. The health tool repeats this check and reports the expected pin separately from endpoint status. A renamed model with identical probe geometry passes. This detects accidental model changes. It cannot authenticate a server or establish that a provider is trustworthy.

Each pinned vector search or embedding write sends two inputs in one request, the probe and the requested text. Allow for that extra inference cost. The endpoint must return adjacent numeric indices, which may start above zero. A failed check refuses that operation, including a search that would otherwise fall back to keywords. Without a pin, single-input requests retain keyword fallback on search errors. Both modes require exactly one finite nonzero 384-dimensional vector per input. The pin does not enable vector search on native full-text tables or change any write permissions.

To compare the Rust fingerprint with the original implementation on synthetic vectors, point `STRATUM_TEST_EMBED_IDENTITY` at the absolute path of a trusted checkout’s `mcp/servers/lib/embedding-identity.js`. This optional test executes that module using Node. It needs no database, corpus or model.

```sh
cargo test --locked -p stratum-memory compare_reference_module -- --ignored
```

## Shared-table read rules (`agentbox` mode)

The shared reader applies these rules by default.

- **Expiry.** The governed server's own rule: a row is hidden when `metadata.expires_at` starts `YYYY-MM-DDT`, Postgres accepts it as a `timestamptz` (`pg_input_is_valid`, so PostgreSQL 16 or later) and that moment is not after `now()`. Absent, non-text, date-only and space-separated values, and values the cast would reject, are shown. The guards sit in a `CASE` before the cast, so a malformed value can never fail a read.
- **Semantic search.** The vector index returns a fixed candidate set and a filter only thins it, so a search narrowed to a namespace, or `"*"` with its exclusions, selects its rows first and ranks them exactly. Only a search with no namespace uses the index order.
- **`"*"`.** The namespace `"*"` means every namespace except the protected list, `ruvnet-kb` and `governance-precedents`. Override with `--protected-namespaces` (`STRATUM_MEMORY_PROTECTED_NAMESPACES`, comma-separated; an empty value means the default, never "nothing protected"). A protected namespace is still readable when asked for by name.

## Optional compact shared reads

For isolated comparison on an authorised single-user host, add `--compact-search` to a private shared-schema reader. Use a separate database role with SELECT privileges on a restored fixture, a separate socket with mode 600 and a reviewed embedding fingerprint. Leave the Agentbox MCP registration and writer in place. Never expose a shared reader to a multi-member profile.

The service makes the PostgreSQL session read-only, checks the shared layout before binding and advertises search, retrieve, list, health and the read-only `memory_usage` alias. It refuses team mode, tenant vectors, grant sockets and both write overrides. An empty or personal database fails startup. The option is off by default.

- Search defaults to namespace `default`, five results, a 0.55 score floor and 300 UTF-16 code units per snippet. Set `limit` up to 200, `min_score`, `snippet_chars` or `full` per call. Long values carry `truncated` and the original length in `chars`. Retrieve the full entry before relying on it.
- Search with namespace `*` excludes the protected list. An exact `source_type` filters candidates before ranking. Omit it or use `*` for all sources. The embedder receives at most 2,000 UTF-16 code units of the query. Keyword fallback reports `degraded` and skips the cosine threshold. A configured pin still fails closed on embedding errors.
- Retrieve and list use an exact namespace, defaulting to `default`. A literal `*` on those tools cannot expand the search. Retrieve returns evidence fields when present. List defaults to 100 entries ordered by creation time.

- Older clients can call `memory_usage` with `{"action":"search","value":"release checklist","namespace":"project-state"}`. Search falls back to `key` when `value` is absent or empty. The other actions are `retrieve` with a key and `list` with a fixed limit of 100. The alias applies the same namespace rules as the direct tools. Store, delete and unknown actions fail before any query. For cross-version comparisons use direct search for source filters. The compact alias honours `source_type`, while the Agentbox alias ignores it.

The comparison below runs the original pure response formatter on synthetic data. Set `STRATUM_TEST_MEMORY_TOOLS` to the absolute path of a trusted checkout’s `mcp/servers/lib/memory-tools.js`. Node runs only for this optional test.

```sh
cargo test --locked -p stratum-memory compare_agentbox_shaping -- --ignored
```

The 96 combinations cover limits, snippet lengths, score thresholds and full values. They compare rows, ordering, counts and truncation fields. They cannot establish retrieval quality, optional reranking, read accounting or writer qualification. Follow the [retirement checks](../expectations/agentbox-retirement.md) before considering any change of writer.

## Known gaps against the governed server

Deliberately not closed (writes are refused by default, so most only matter with the unsafe flag):

- A store with no embedder configured writes a row with no embedding; on a conflict without an embedder the old vector stays against the new value.
- An upsert replaces `metadata` wholesale.
- A delete removes every row for (namespace, key) whatever wrote it, protected namespaces included.
- Without compact search, omitting the namespace on search or list still includes protected namespaces.
- Access control, retention, audit and the governed server's other rules do not exist here.

## Verification status

The policy, result shaping, namespace binding, expiry rule and embedding rule are unit-tested without a database (`cargo test -p stratum-memory`). The expiry rule is tested through a Rust model of the shapes the governed writer produces. The three semantic search forms and the expiry predicate were run once, in a read-only transaction, against a shared corpus of about two million rows (7 December 2026): `"*"` returned a full page with no protected namespace in 1.8 s, a named namespace in under 0.1 s, and the unfiltered form in about 0.1 s. That historical check did not cover shared-schema writes.

For native tenant expiry, run as a non-root user with `initdb` and `pg_ctl` on PATH. Optionally set `STRATUM_TEST_PREVIOUS_MEMORY` to the absolute path of a trusted earlier binary supporting the grant socket. This exercises an upgrade from its schema. Otherwise the test restarts the current build.

```sh
cargo test --locked -p stratum-memory --test tenant_expiry -- --ignored
```

The test creates a disposable PostgreSQL instance in a private directory with TCP disabled. It uses MCP for all memory operations. It checks existing entries, rejected lifetimes, replacement, expiry across restart, both member and grant reads and native health counts. It does not exercise a remote controller, the shared writer or vector search.

## Flags and environment

Every connection setting has a flag and a variable; a flag given on the command line wins. The password is read from a file and no variable holds it. Names only are listed here: no value of any secret is printed anywhere.

| Flag | Variable | Default | Meaning |
|---|---|---|---|
| `--socket` | none | required | The Unix socket to bind. |
| `--mode` | none | `666` | Octal mode of that socket (the directory is owner-scoped). |
| (lock files) | none | `<socket>.lock`, `<grant socket>.lock` | One `stratum-memory` per socket. The lock (mode 0600, left in place) is taken before the database is opened and before either socket path is touched. A second instance on a served socket exits **75** with nothing removed, and the first keeps its socket. The sockets are removed only on a clean stop, with the locks held. [stratum-instance-lock](stratum-instance-lock.md). |
| `--grant-socket`, `--grant-socket-mode` | none | none, `600` | The second socket the controller uses for federated reads (`memory_search` and `memory_retrieve` only). Never mount it into a workspace. |
| `--pg-host` | `STRATUM_MEMORY_PG_HOST` | `ruvector-postgres` | Postgres host on the internal memory network. |
| `--pg-port` | `STRATUM_MEMORY_PG_PORT` | `5432` | Postgres port. |
| `--pg-db` | `STRATUM_MEMORY_PG_DB` | required | Database name. |
| `--pg-user` | `STRATUM_MEMORY_PG_USER` | required | Database user. |
| `--pg-password-file` | `STRATUM_MEMORY_PG_PASSWORD_FILE` | required | A `0600` file holding the password. |
| `--schema` | `STRATUM_MEMORY_SCHEMA` | `auto` | `auto`, `stratum` or `agentbox` (above). |
| `--compact-search` | — | off | Read-only shared-schema comparison with compact search responses. |
| `--tenant-vectors` | — | off | `new` or `backfill` for one standalone tenant. Requires a pinned embedding endpoint. |
| `--team-space` | — | off | [Dedicated team service](../guides/team-memory.md) for the operator broker. |
| `--team-controller` | — | off | Team mode only, with `--team-grants`: the controller's attestation key (hex or npub); calls must carry its attestation. |
| `--team-grants` | — | off | Team mode only, with `--team-controller`: the operator's grants file; role and expiry are narrowed to it. |
| `--embed-url` | `STRATUM_MEMORY_EMBED_URL` | none | An OpenAI-compatible embeddings endpoint. With none, the server stores text only and `memory_health` says `degraded`. |
| `--embed-fingerprint` | `STRATUM_MEMORY_EMBED_FINGERPRINT` | none | [Effective model fingerprint](#verify-embedding-identity) to verify at startup and during use. |
| `--embed-model` | `STRATUM_MEMORY_EMBED_MODEL` | `bge-small-en-v1.5` | The model name sent to `--embed-url`. |
| `--source-type` | `STRATUM_MEMORY_SOURCE_TYPE` | `stratum` | The `source_type` written on inserts in `agentbox` mode. |
| `--unsafe-shared-writes` | `STRATUM_MEMORY_UNSAFE_SHARED_WRITES` | off | The opt-in described above. Unsupported. |
| `--own-database` | `STRATUM_MEMORY_OWN_DATABASE` | off | The database is this member's own, so `agentbox` mode is writable. Conflicts with `--unsafe-shared-writes`. |
| `--protected-namespaces` | `STRATUM_MEMORY_PROTECTED_NAMESPACES` | `ruvnet-kb,governance-precedents` | Comma-separated namespaces `"*"` excludes in `agentbox` mode; an empty value means the default. |

`STRATUM_MEMORY_ADMIN_PASSWORD` is not read by this server. It is the Compose variable that `deploy/compose.memory.yml` requires for the Postgres container's own administrator account (the file refuses to start without it), and `deploy/stratum-memory-provision.sh` then creates each member's own role and database and writes that member's `0600` password file.
