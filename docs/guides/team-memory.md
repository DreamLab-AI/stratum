# Optional team memory

Use this mode for a small, shared project notebook behind a trusted application broker. Keep existing personal memory and [federated read grants](memory-grants.md) on their original services. Team mode creates no links to them. Each team needs its own empty PostgreSQL database, database principal, private directory and service. Give this principal access only to its own database. Use a local Unix socket for PostgreSQL.

Run the broker and store under the same dedicated service account. Keep user shells and member workloads out of this account. Never mount either socket into a workspace. A process with access to the private store socket can assert any role. The broker must authenticate requests through the controller and enforce operator grants before forwarding anything.

**What the store trusts, and what it checks.** The store takes the `actor`, `generation`, `dispatch`, `role`, `space` and `expires_at` of every call as given; it checks their form, the space against its own and the expiry against its clock, and nothing else. The only identity it verifies is the connecting process's account: a connection from any account other than the one that owns the store socket, which is the store's own, is closed and logged as `team store connection refused`, root included unless the store runs as root. So the broker must run as the store's account, and loosening the socket's mode after start does not let anyone else in.

**No broker ships with Stratum.** The chain that gives the actor its meaning is: the gate and the controller verify the member's NIP-98 signature on the sidecar invocation; the controller passes the owner, generation and dispatch to an operator broker over `--provider-socket` (see [pod applications](pod-applications.md)), **unsigned**, so anyone who can connect to that socket can assert a member; the broker adds the role, space and expiry from its own policy and calls this store. That broker is not in this repository, and no signature binds a store call to the member who made it. [D24](../design/ADR.md) assumes a broker-signed actor; until one exists, the store's guarantees are exactly those of the two private sockets and the accounts that can reach them.

**Verified identity (opt-in).** On `main` after `0.1.0-alpha.30` and unreleased. To stop believing the broker about who is calling, give the controller `--provider-attestation-key` (an owner-only file holding a secret key used for nothing else) and give the store `--team-controller` (that key's public half) and `--team-grants` (a grants file, `{"grants":[{"actor":"<64 hex>","generation":4,"role":"reader","expires_at":1830000000}]}`, owned by root or another account that is not the store's, mode 0644 or narrower, in a directory the store's account cannot write). The controller then signs each dispatch's actor, generation, dispatch id, tool and operation, and what the call does: a digest of the signed data class (the store's space), operation and input; the store refuses a call whose `attestation` is missing, not the controller's, older than a minute, names another actor, generation, dispatch or operation, whose space or input differs from the signed ones, or that repeats a dispatch (including across a restart: for five seconds after the store starts, calls signed before or just after the start are refused and the member retries), and refuses a member with no grant or a grant for another generation. The call's `role` and `expires_at` become upper bounds, narrowed to the grant. Revoke a member by removing their grant: the file is read on every call. Turn all three on together, and only with a broker that accepts the controller's `attestation` field and forwards it as the `team_memory` argument `attestation`; the dreamlab-stratum broker does not yet, and refuses attested frames. The input is bound, so a broker route with a privacy filter that redacts cannot be used in this mode: a redacted input is not the signed one and the store refuses it (an input the filter leaves unchanged still passes). One limit remains: any process running as the store's account can read the database password and bypass the store altogether, so keep that account to the store and broker.

```sh
install -d -m 700 /run/stratum-team/alpha
stratum-memory --team-space team-alpha --mode 600 \
  --socket /run/stratum-team/alpha/store.sock \
  --pg-host /run/postgresql --pg-user team_alpha --pg-db team_alpha \
  --pg-password-file "$TEAM_PASSWORD_FILE" \
  --embed-url "$LOCAL_EMBED_URL" --embed-model "$MODEL" --embed-fingerprint "$PIN"
```

Use an approved local embedding endpoint. The service sends note text and queries to it over HTTP. Set the effective fingerprint independently before first use. The first successful start binds the database to the space and model fingerprint. A different pin or space, an existing personal table or a grant socket prevents startup. A model change during use stops search and writes. Retrieval and deletion by ID remain available.

## Broker contract

The only MCP tool is `team_memory`. Send one JSON-RPC tools/call line. Supply the controller's lowercase hex actor (64 characters), generation (non-negative signed 64-bit integer) and unique dispatch (32 hex characters) alongside the granted space, role and expires_at (Unix seconds), and, when the controller sends one, its `attestation` unchanged (required by a store run with `--team-controller`, which then treats role and expires_at as upper bounds). Set op and input from the signed request. Reject unauthorised calls and repeated dispatches before connecting. Only release successful structuredContent after rechecking policy.

| Operation | Input | Minimum role |
| --- | --- | --- |
| access | Empty object | reader |
| search | query and optional limit from 1 to 5 | reader |
| get | id | reader |
| lookup | value | reader, own generation only |
| put | value, optional ttl, both id and version when replacing | contributor, own generation only |
| delete | id and version | contributor for own generation, curator for others |

A write returns an id and version. Both are opaque. Changing a note requires its current version. Queries and values allow 1,800 UTF-8 bytes each. Values also have a 2,400-byte limit after JSON escaping. Results include author and generation. TTL is 1 to 31,536,000 seconds from the last write. Omitting it makes that version persistent. Expiry hides rows and does not erase backups or reclaim storage. Budget database space separately. Revoking a grant prevents future requests, leaves authored notes available to the team and cannot undo an already dispatched mutation.

For a lost write response, `lookup` compares the complete stored text byte for byte within the caller’s current generation and space. It ignores expired notes and needs no embedding call. Only a unique match returns `id` and `version` with `match` set to `one`. Otherwise `match` is `none` or `multiple`. The broker must apply the same privacy filter as for a write. Identical text can come from different operations or from redaction. This check cannot prove which operation ran or whether another write is still pending.

Search ranks all visible notes by exact cosine similarity over pinned 384-dimensional vectors. Measure latency at the intended corpus size before rollout. There is no index, replication, automatic import, dual write or fallback to another corpus.
