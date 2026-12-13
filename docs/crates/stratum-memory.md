# stratum-memory

A per-tenant memory server for agents: an MCP server that listens on a Unix socket and stores entries in a RuVector Postgres database. Internal to the node: it is not published to crates.io (`publish = false`). It has no database of its own to manage beyond the table it creates in `stratum` mode.

## What it is for

An agent in a pod reads and writes durable notes through six tools: `memory_store`, `memory_search`, `memory_retrieve`, `memory_list`, `memory_delete` and `memory_health`. The server speaks newline-delimited JSON-RPC (MCP, protocol `2024-11-05`) on the socket given by `--socket` (mode `--mode`, default `666`; the directory is owner-scoped). A bridge process relays it to the agent's stdio. A second, read-only socket for the controller is described under [The grant socket](#the-grant-socket).

## The two schema modes

`--schema` (`STRATUM_MEMORY_SCHEMA`) is `auto` (default), `stratum` or `agentbox`. `auto` picks `agentbox` when `public.memory_entries` already has an `embedding` column, otherwise `stratum`.

- **`stratum`**: this server's own table `memory_entries(namespace, key, value text, tags text[], created_at, updated_at, tsv)`, created at start if absent. Search is full text plus `ILIKE`. The table has **no vector column**, so this mode never embeds; reads and writes are allowed.
- **`agentbox`**: a table **shared** with an older, governed memory server (`id`, `value jsonb`, `metadata jsonb`, `embedding ruvector(384)`). The governed server enforces many rules this one does not, so under decision D16 this mode is **read-only** here until a conformance suite passes.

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

In `agentbox` mode with the unsafe flag, a store embeds `namespace key value` first. If an embedding endpoint is configured (`--embed-url`) and the call fails, the store is refused with `success: false` and nothing is written. With no endpoint configured the behaviour is unchanged. `stratum` mode does not embed, so the rule does not apply to it.

## Shared-table read rules (`agentbox` mode)

Two of the governed server's read rules are followed in search, retrieve and list:

- **Expiry.** The governed server's own rule: a row is hidden when `metadata.expires_at` starts `YYYY-MM-DDT`, Postgres accepts it as a `timestamptz` (`pg_input_is_valid`, so PostgreSQL 16 or later) and that moment is not after `now()`. Absent, non-text, date-only and space-separated values, and values the cast would reject, are shown. The guards sit in a `CASE` before the cast, so a malformed value can never fail a read.
- **Semantic search.** The vector index returns a fixed candidate set and a filter only thins it, so a search narrowed to a namespace, or `"*"` with its exclusions, selects its rows first and ranks them exactly. Only a search with no namespace uses the index order.
- **`"*"`.** The namespace `"*"` means every namespace except the protected list, `ruvnet-kb` and `governance-precedents`. Override with `--protected-namespaces` (`STRATUM_MEMORY_PROTECTED_NAMESPACES`, comma-separated; an empty value means the default, never "nothing protected"). A protected namespace is still readable when asked for by name.

## Known gaps against the governed server

Deliberately not closed (writes are refused by default, so most only matter with the unsafe flag):

- A store with no embedder configured writes a row with no embedding; on a conflict without an embedder the old vector stays against the new value.
- An upsert replaces `metadata` wholesale.
- A delete removes every row for (namespace, key) whatever wrote it, protected namespaces included.
- An **omitted** namespace still reads protected namespaces.
- Access control, retention, audit and the governed server's other rules do not exist here.

## Verification status

The policy, result shaping, namespace binding, expiry rule and embedding rule are unit-tested without a database (`cargo test -p stratum-memory`). The expiry rule is tested through a Rust model of the shapes the governed writer produces. The three semantic search forms and the expiry predicate were run once, in a read-only transaction, against a shared corpus of about two million rows (7 December 2026): `"*"` returned a full page with no protected namespace in 1.8 s, a named namespace in under 0.1 s, and the unfiltered form in about 0.1 s. The retrieve, list and keyword queries, and every write path, have **not** been run against Postgres. The grant socket's admission, its limits, the shaping of its results, the refusal on a shared schema and the socket's mode are unit-tested without a database; the grant socket has **not** been run against Postgres or with a controller connected.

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
| `--embed-url` | `STRATUM_MEMORY_EMBED_URL` | none | An OpenAI-compatible embeddings endpoint. With none, the server stores text only and `memory_health` says `degraded`. |
| `--embed-model` | `STRATUM_MEMORY_EMBED_MODEL` | `bge-small-en-v1.5` | The model name sent to `--embed-url`. |
| `--source-type` | `STRATUM_MEMORY_SOURCE_TYPE` | `stratum` | The `source_type` written on inserts in `agentbox` mode. |
| `--unsafe-shared-writes` | `STRATUM_MEMORY_UNSAFE_SHARED_WRITES` | off | The opt-in described above. Unsupported. |
| `--own-database` | `STRATUM_MEMORY_OWN_DATABASE` | off | The database is this member's own, so `agentbox` mode is writable. Conflicts with `--unsafe-shared-writes`. |
| `--protected-namespaces` | `STRATUM_MEMORY_PROTECTED_NAMESPACES` | `ruvnet-kb,governance-precedents` | Comma-separated namespaces `"*"` excludes in `agentbox` mode; an empty value means the default. |

`STRATUM_MEMORY_ADMIN_PASSWORD` is not read by this server. It is the Compose variable that `deploy/compose.memory.yml` requires for the Postgres container's own administrator account (the file refuses to start without it), and `deploy/stratum-memory-provision.sh` then creates each member's own role and database and writes that member's `0600` password file.
