# stratum-memory

A per-tenant memory server for agents: an MCP server that listens on a Unix socket and stores entries in a RuVector Postgres database. Internal to the node: it is not published to crates.io (`publish = false`). It has no database of its own to manage beyond the table it creates in `stratum` mode.

## What it is for

An agent in a pod reads and writes durable notes through six tools: `memory_store`, `memory_search`, `memory_retrieve`, `memory_list`, `memory_delete` and `memory_health`. The server speaks newline-delimited JSON-RPC (MCP, protocol `2024-11-05`) on the socket given by `--socket` (mode `--mode`, default `666`; the directory is owner-scoped). A bridge process relays it to the agent's stdio.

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

**The opt-in.** `--unsafe-shared-writes` (`STRATUM_MEMORY_UNSAFE_SHARED_WRITES`) lifts the refusal. It bypasses the decision, is unsupported, and logs a warning at start. The supported write route is the governed memory service. `memory_health` reports `schema_mode`, `writes_enabled`, `read_only`, `unsafe_shared_writes` and, in `agentbox` mode, `protected_namespaces`.

## Results

Every tool result has `"success": true` or `"success": false` in its structured body. The body is sent both as `structuredContent` and as the JSON text content; failures also set `isError`. Existing fields are unchanged. The one non-additive change is that an error's text content is now a JSON object whose `error` field holds the message the plain text used to carry. A downstream hook that treats a store as failed only on `success === false` now sees every failure.

## Fail closed on embedding

In `agentbox` mode with the unsafe flag, a store embeds `namespace key value` first. If an embedding endpoint is configured (`--embed-url`) and the call fails, the store is refused with `success: false` and nothing is written. With no endpoint configured the behaviour is unchanged. `stratum` mode does not embed, so the rule does not apply to it.

## Shared-table read rules (`agentbox` mode)

Two of the governed server's read rules are followed in search, retrieve and list:

- **Expiry.** A row whose `metadata.expires_at` is a string in strict ISO-8601 (`YYYY-MM-DD`, optionally `T` or a space then `HH:MM[:SS[.f]]` and `Z` or `±HH[:MM]`) that is not after `now()` is hidden. Absent, non-string or unparsable values are shown. Date-only and offset-less values are read in the database session's time zone. The SQL is a `CASE` guard, so a malformed value can never make the cast fail a read.
- **`"*"`.** The namespace `"*"` means every namespace except the protected list, `ruvnet-kb` and `governance-precedents`. Override with `--protected-namespaces` (`STRATUM_MEMORY_PROTECTED_NAMESPACES`, comma-separated; an empty value means the default, never "nothing protected"). A protected namespace is still readable when asked for by name.

## Known gaps against the governed server

Deliberately not closed (writes are refused by default, so most only matter with the unsafe flag):

- A store with no embedder configured writes a row with no embedding; on a conflict without an embedder the old vector stays against the new value.
- An upsert replaces `metadata` wholesale.
- A delete removes every row for (namespace, key) whatever wrote it, protected namespaces included.
- An **omitted** namespace still reads protected namespaces.
- An expiry on 29 February is outside the grammar above, so it is shown.
- Access control, retention, audit and the governed server's other rules do not exist here.

## Verification status

The policy, result shaping, namespace binding, expiry rule and embedding rule are unit-tested without a database (`cargo test -p stratum-memory`). The expiry rule is tested through a Rust model of the SQL grammar. The SQL itself, including the `agentbox` read queries as rewritten, has **not** been run against Postgres.
