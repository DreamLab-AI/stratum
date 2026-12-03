# stratum-node-cli

Published on crates.io. Installs the `stratum` binary. Diagrams: [PUB-03 The stratum operator client](../diagrams/published/03-node-cli.md).

## What it is for

`stratum` is the operator's client for a Stratum node's administrative API. It runs on the machine the operator administers the node from, holds the operator's own Nostr key, and talks to the node over plain HTTP on the loopback interface. It never holds the node key and never reads the node's state volume, with one exception: `stratum setup` reads the bootstrap token file the operator points it at.

It depends only on the two other published crates, `stratum-node-core` (identities, signed requests, claim bodies) and `stratum-node-config` (the configuration schema and preview engine), so it installs with `cargo install stratum-node-cli` on any Unix machine. Commands that act on a node's state directory directly (`restore`, `verify-restore`, `audit verify`) belong to `stratumd`, not to this crate.

## Global options

| Option | Environment | Default | Meaning |
|---|---|---|---|
| `--url <URL>` | `STRATUM_URL` | `http://127.0.0.1:7460` | The node API. The host must be a canonical IPv4 address in `127.0.0.0/8`, `[::1]` or `localhost`. `localhost` is dialled as `127.0.0.1` with no name lookup. For `sign-challenge` it is the claim URL. |
| `--key-file <FILE>` | `STRATUM_KEY_FILE` | none | The operator key: one `nsec1…` line in a regular file owned by the current user with no group or other access. |
| `--json` | | off | Results as one JSON value on standard output; run-time errors as one JSON object on standard error. Command-line usage errors stay plain text. |

## Commands

| Command | What it does | Needs key | Network |
|---|---|---|---|
| `key generate --out <file>` | Creates a new key in a new `0600` file and prints its DID and `npub`. Never overwrites. | no | no |
| `key show` | Prints the DID and `npub` of `--key-file`. | yes | no |
| `status` | Reads `/readyz`. Exit 0 ready, 3 unconfigured, 4 degraded, 2 unreachable. | no | yes |
| `config schema` | Prints every field's path, type, default, apply class and description. | no | yes |
| `config show` | Prints the effective configuration, head and active revisions and the public-config hash. | yes | yes |
| `config preview --set PATH=VALUE … [--base-revision N]` | Shows the diff, the change list with apply classes and the strictest class, without changing anything. Signed when a key file is given. | after binding | yes |
| `config apply --set PATH=VALUE … [--base-revision N] [--operation-id ID] [-y]` | Previews, asks (or takes `--yes`), then applies on the same base revision. Prints the operation ID before sending so a retry can reuse it. | yes | yes |
| `setup --token-file FILE [--set …] [--expect-node DID] [--show-text] [--resume-file FILE] [-y]` | Claims an unconfigured node for this key and commits the initial configuration (the seed configuration when no `--set` is given). | yes | yes |
| `sign-challenge --claim-body-file FILE --expect-node DID` | Signs a claim body offline and prints the `Authorization` header value. | yes | no |
| `audit checkpoint` | Prints the audit checkpoint `<seq>:<hex>` and the node DID. | yes | yes |
| `backup [--operation-id ID] [--expect-node DID]` | Asks the node for a backup and verifies the signed manifest before printing anything. | yes | yes |

`--set` values are typed by the schema: `true`/`false`, decimal integers, strings as written, and lists either comma-separated or by repeating the path (`path=` is the empty list).

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success; for `status`, the node is ready |
| 1 | Local failure: key, token or resume file, clock, output |
| 2 | The node could not be reached |
| 3 | `status`: unconfigured |
| 4 | `status`: degraded |
| 5 | The node's response does not follow the API contract |
| 6 | Previewed but not applied: no confirmation |
| 7 | A local check refused the node's answer (claim body, backup manifest) |
| 10–20 | One per server error code: `bad_request`, `unauthorized`, `forbidden`, `not_found`, `conflict`, `payload_too_large`, `unsupported_media_type`, `invalid` (also an invalid preview), `too_many_challenges`, `backup_refused`, `internal` |
| 21 | A server error code the client does not know. A request the node timed out (`request_timeout`) currently ends here. |
| 64 | Invalid command line, or a command that needs `--key-file` without one |

## What it guarantees

- **Nothing is signed before setup's checks pass.** Setup confirms the node is unconfigured at revision 0, derives the initial configuration itself from its own copy of the schema, and refuses unless the node's preview matches byte for byte. The claim body must name this key, the node reported by `/readyz`, the challenge it answered, revision 0, and the SHA-256 of exactly the text shown. The client and `stratumd` must therefore be built on the same `stratum-node-config` version.
- **A lost claim response is recoverable.** The signed claim and the token are saved to a `0600` resume file before sending. A rerun resends the identical bytes; the file is deleted after success or any 4xx and kept after a transport failure or 5xx.
- **Backup facts come from the signed manifest.** The manifest must be a valid NIP-78 event authored by the node, name the node, list exactly the three backup files, and carry the same audit checkpoint the response reports. Only the directory path is the node's unsigned statement.
- **Requests go only where they were signed for.** No proxies, no redirects, no compression, no name lookups. Each request body is serialised once, and those bytes are signed and sent.
- **Secrets stay off the terminal.** The operator key is never sent, printed or logged. The bootstrap token, once read, is replaced by `<redacted>` in all output in hex and base64 forms, including text a node echoes back. Text from the node has control characters escaped.
- **Secret files are opened safely.** Key, resume, token and claim-body files are opened once without following symbolic links or blocking on a FIFO, and checked on the open descriptor. The key and resume files must belong to the current user (unless running as root) and allow no group or other access.

## What it deliberately does not do

- **It cannot prove it is talking to the real node.** Step 1 has no TLS and `/readyz` is unsigned. `--expect-node` stops a wrong URL or a responder that does not know the node's DID, but not an impostor that has learned it. Without `--expect-node`, setup sends the bootstrap token to whatever answers on the loopback port.
- **Offline signing cannot check the configuration.** `sign-challenge` checks claimant, node and expiry, but signs the configuration hash and base revision as the file states them. Use `setup` when the node is reachable.
- **It does not check backup files.** It verifies the manifest, not the files in the backup directory; `stratumd restore` checks those.
- **It does not restore, verify a restore or verify the audit chain.** Those are `stratumd` commands that work on the state directory.
- **It does not talk to anything but loopback**, and it does not run on non-Unix systems.
