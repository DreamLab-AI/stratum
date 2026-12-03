# stratum-node-cli

> [!WARNING]
> **Pre-release (`0.1.0-alpha`).** Commands, output, exit codes and the
> library API may change before 0.1.0. Nothing built on it has been deployed
> yet. Step 1 of Stratum has no TLS, so the client talks to loopback only.

`stratum` is the operator's client for a [Stratum](https://github.com/DreamLab-AI/stratum)
node. It talks to the node's loopback administrative API over plain HTTP and
holds the operator's own Nostr key. It never sees the node key or the node's
state volume; `stratum setup` reads the bootstrap token file only because
the operator points it there.

It depends only on the published `stratum-node-core` and
`stratum-node-config` crates, so it installs on any Unix machine.

## Install

```sh
cargo install stratum-node-cli
```

This installs the `stratum` binary. Minimum supported Rust version: 1.89.

## Global options

| Option | Environment | Default | Meaning |
|---|---|---|---|
| `--url <URL>` | `STRATUM_URL` | `http://127.0.0.1:7460` | The node API. The host must be `127.0.0.1`, `[::1]` or `localhost`; anything else, `https://`, user information, queries and fragments are refused. |
| `--key-file <FILE>` | `STRATUM_KEY_FILE` | none | The operator key: one `nsec1…` line in a regular file of mode `0600` or narrower. Symbolic links are refused. |
| `--json` | | off | Machine-readable output: one JSON value on standard output; errors as one JSON object on standard error. |

Proxy environment variables are ignored and redirects are never followed:
a signed request goes only to the URL it was signed for.

## Commands

| Command | What it does |
|---|---|
| `stratum key generate --out <file>` | Creates an operator key from the system random source, written as one `nsec1…` line to a new file with mode `0600` set at creation. Refuses to overwrite anything. Prints only the `did:nostr:…` and `npub`. |
| `stratum key show` | Prints the DID and `npub` of `--key-file`. |
| `stratum status` | `GET /readyz` and a summary. Exit 0 ready, 3 unconfigured, 4 degraded, 2 unreachable. |
| `stratum config schema` | The configuration schema: every field's path, type, default, apply class and description. |
| `stratum config show` | The effective configuration, head and active revisions and public-config hash (signed). |
| `stratum config preview --set path=value …` | The diff, the change list, each change's apply class and the strictest class, without changing anything. Signed when a key file is given (the node requires it once bound). |
| `stratum config apply --set path=value … [--base-revision n] [--operation-id id] [--yes]` | Previews, prints the diff and the strictest apply class, then applies on the same base revision after confirmation: `--yes`, or an answer on the terminal. Without either it applies nothing and exits 6. A random operation ID is generated when none is given and printed so a retry can reuse it. |
| `stratum setup --token-file <path> [--set path=value …] [--resume-file <file>] [--yes]` | The bootstrap claim; see below. |
| `stratum sign-challenge --claim-body-file <file> --url <claim url>` | Offline signing: prints the `Authorization` header value for the claim body and URL. No network. |
| `stratum audit checkpoint` | Prints the audit checkpoint `<seq>:<hex>` and the node DID (signed). |
| `stratum backup [--operation-id id]` | Asks the node for a backup and prints the directory and checkpoint, after verifying that the returned manifest event is validly signed, is a NIP-78 (kind 30078) event, and is authored by the node DID from `/readyz` (signed). |

### Values for `--set`

Values are typed by the schema compiled into `stratum-node-config`:

- booleans are `true` or `false`;
- integers are decimal (the node checks the range);
- strings, enums and secret references are taken as written, and may be empty;
- lists of strings are comma-separated (`--set backup.age_recipients=age1pq1…,age1pq1…`),
  or the same path repeated (`--set backup.age_recipients=a --set backup.age_recipients=b`).
  `path=` is the empty list. Elements cannot be empty or contain a comma.

## Bootstrap walk-through

A fresh node boots `unconfigured` and writes a single-use token to
`<state_dir>/bootstrap-token` (mode `0600`). Whoever can read that file is
the owner.

1. Create the operator key on the machine that will administer the node:

   ```sh
   stratum key generate --out ~/.config/stratum/operator.nsec
   export STRATUM_KEY_FILE=~/.config/stratum/operator.nsec
   ```

2. Check the node is waiting to be set up (exit code 3):

   ```sh
   stratum status
   ```

3. Claim it, with any initial configuration:

   ```sh
   sudo -E stratum setup --token-file /var/lib/stratum/state/bootstrap-token \
       --set node.name=alpha
   ```

   `stratum` previews the initial configuration and shows the diff, asks the
   node for a challenge, and checks the claim body it receives before
   signing anything: it must name this key as claimant and the node DID
   reported by `/readyz`, must not have expired, must answer the challenge,
   must be based on the node's head revision, and its `config_sha256` must
   be the SHA-256 of the configuration text just previewed. The claim URL
   must be this client's own `/api/v1/bootstrap/claim` with method `POST`.
   It then shows the claim fields and asks for confirmation (or takes
   `--yes`).

   The signed request, the claim body and the token are saved to the resume
   file (default `<key file>.setup-resume`, mode `0600`, created exclusively)
   before anything is sent. On success, `stratum` prints the administrator
   DID, the revision and the public-config hash, and deletes the resume file.

4. If the response is lost (a timeout, a dropped connection, a 5xx), rerun the
   same command. Because the resume file exists, `stratum` resends the
   identical signed request byte for byte, and a node that already committed
   the claim returns its stored result. The token is taken from the resume
   file, since the node deletes its token file once the claim commits. A 4xx
   answer deletes the resume file: the identical request can never succeed.

5. Keep `stratum audit checkpoint` output somewhere the node cannot write.

### Key on another machine

If the operator key never touches the node's host, request the challenge
yourself and sign offline:

```sh
# On the node host: ask for a challenge for the operator's DID.
curl -s http://127.0.0.1:7460/api/v1/bootstrap/challenge \
    -H 'Content-Type: application/json' \
    -d '{"did":"did:nostr:<operator hex>","base_revision":0,"changes":[]}' \
    | jq -j .claim_body > claim.json

# On the key's machine: sign the exact bytes for the claim URL.
stratum sign-challenge --claim-body-file claim.json \
    --url http://127.0.0.1:7460/api/v1/bootstrap/claim
```

Then send `claim.json` verbatim to the claim URL with the printed
`Authorization` header, `Content-Type: application/json` and the token in
`Stratum-Bootstrap-Token`. The header is valid for 60 seconds around its
creation time. The claim body must not gain a trailing newline (`jq -j`
writes none); `sign-challenge` warns if the file ends in whitespace.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success; for `status`, the node is `ready` |
| 1 | Local failure: a key, token or resume file, the clock, or writing output |
| 2 | The node could not be reached |
| 3 | `status`: the node is `unconfigured` |
| 4 | `status`: the node is `degraded` |
| 5 | The node's response does not follow the API contract (including an oversized body) |
| 6 | Previewed but not applied: no confirmation |
| 7 | A local check refused the node's answer (claim body, backup manifest) |
| 10 | `bad_request` |
| 11 | `unauthorized` |
| 12 | `forbidden` |
| 13 | `not_found` |
| 14 | `conflict` (stale revision, already bound, operation conflict) |
| 15 | `payload_too_large` |
| 16 | `unsupported_media_type` |
| 17 | `invalid`, or a preview with validation errors |
| 18 | `too_many_challenges` |
| 19 | `backup_refused` |
| 20 | `internal` |
| 21 | A server error code this client does not know |
| 64 | Invalid command line |

Server errors are printed as `code: message`, with any validation errors
listed below. Text from the node has control characters escaped.

## Secrets

The operator secret is read into memory that is zeroised afterwards and is
never printed, logged or put in an error, in any encoding. The bootstrap
token is never printed either. Both are checked by the test suite, which
runs every command, including failures, and searches the captured output for
the secret in hex, `nsec`, bech32 payload and base64 forms, and for the
token.

## Library

The binary is a thin `clap` front end over the `stratum_node_cli` library,
which exposes the commands (`Session`), key files, `--set` parsing and the
exit codes so they can be tested and reused:

```rust
use stratum_node_cli::{exit, parse_changes, LoopbackUrl};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url: LoopbackUrl = "http://[::1]:7460".parse()?;
    assert_eq!(url.join("/readyz"), "http://[::1]:7460/readyz");

    let changes = parse_changes(["node.name=alpha", "federation.egress_enabled=false"])?;
    assert_eq!(changes.len(), 2);

    assert_eq!(exit::for_server_code("conflict"), exit::CONFLICT);
    Ok(())
}
```

## Licence

AGPL-3.0-only. See [LICENSE](LICENSE).
