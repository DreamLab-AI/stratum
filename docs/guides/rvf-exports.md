# Signed exports in the RuVector Format (RVF)

`stratum-rvf pack` writes a set of records as one signed `.rvf` store, and a small **pin record** beside it. `stratum-rvf verify` checks a store against its pin record and refuses, in plain language and with its own exit code, anything that is not the file that was packed.

Both commands run on your machine alone: no node, no key file, no network. They are for taking a copy of records out of a system, keeping it, and being able to show later that it has not been changed, cut short or swapped for an older copy. The signing and checking are the `rvf-runtime` and `rvf-crypto` crates'.

**Run on a node host at `0.1.0-alpha.20`, in part** ([record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance)): pack and verify, three tamper cases (a flipped byte in the middle, a flipped last byte and a truncation, each refused with an exit code from 65 to 72) and the socket server (mode 0600, the two tools, a path with `..` refused) passed from a build made on the host. The hub entry and a read from a workspace were run in a second host run at alpha.20, with a relay script in place of the guide's `socat` line ([record](../evidence/step-4f/alpha20-host-run-2.md#alpha20-run2-cases)). The sidecar is in no image.

## Where it lives, and why

`stratum-rvf` is a **sidecar**: its code is in [`sidecars/stratum-rvf/`](../../sidecars/stratum-rvf/), a Cargo workspace of its own with its own `Cargo.lock` and `deny.toml`, excluded from the root workspace. It is **not** part of the `stratum` command, the node image, the hub's configuration or any compose file, and it is not published to crates.io. Build it where you want it:

```console
$ cargo build --release --manifest-path sidecars/stratum-rvf/Cargo.toml
```

The reason for the separate workspace is the supply chain. The RVF crates bring a Boost-licensed checksum crate (`xxhash-rust`, BSL-1.0) and, through `ed25519-dalek 2`, `curve25519-dalek 4.1.3`, which has an open advisory (RUSTSEC-2026-0620) that is fixed only in 5.1.0. The root workspace's policy accepts neither, and the root `Cargo.lock` is shared with the crates that are published; the sidecar carries both exceptions in its own `deny.toml`, each with its reason and a review date, and the root stays as it was. The advisory and why it does not apply to this build are set out in the [sidecar's README](../../sidecars/stratum-rvf/README.md#supply-chain-exceptions).

## Packing

```console
$ stratum-rvf pack records.jsonl --out export.rvf
packed 3 records into export.rvf
pin record: export.rvf.pin
sha256: 9f2c…
epoch: 4
signer: 5b1e…
```

Each line of the input is one record, a JSON object with exactly these three members; blank lines are skipped, and `-` reads standard input:

```json
{"namespace": "notes", "key": "2026-12-10", "value": {"text": "any JSON"}}
```

The record's name is the namespace and the key together. Pack refuses, naming the line, and writes nothing, when:

- a line is not valid JSON of this shape, or has an extra member;
- the namespace or key is empty or holds a NUL character;
- the namespace and key together take more than 255 bytes (the runtime's limit), or a value is over 16 MiB;
- the same namespace and key appear on two lines (the store keeps only the latest of two, so the input is refused rather than quietly thinned);
- there are more than **1,000 records**. The runtime has no batch append: each record is written and the whole manifest is signed again, so the bytes written grow with the square of the count. Split the input and pack each part.

`--pin FILE` puts the pin record elsewhere (the default is the store's path plus `.pin`). An existing store or pin record is never replaced unless you pass `--force`. The files are written under temporary names and renamed into place only after the finished store has verified against its own pin record.

## What the pin record is for

A signature shows who wrote a store. It does not show that this is the newest state, or that the end of the file is intact. So pack also writes the facts that must be kept outside the file:

| Field | Meaning |
|---|---|
| `file_sha256`, `file_size` | The whole file. |
| `epoch` | The manifest epoch of the signed state. |
| `witness_head` | The hash of the newest witness entry. |
| `record_count` | The number of records. |
| `public_key`, `key_suite` | The Ed25519 key that signed the store; `ed25519` is the only suite the runtime offers. |
| `runtime` | The runtime that wrote it. |

**Keep the pin record apart from the store**, somewhere an attacker who can change the store cannot also change it. Anyone who can replace both can forge a pair.

No long-lived key exists. Each pack makes a signing key of its own, uses it once and drops it; only the public half is written, in the pin record. (The runtime copies the secret key into its own memory for the length of the pack, and that copy cannot be zeroed from outside.) A pin record does not say who made it: `verify` reports "integrity against the pin record only".

## Verifying

```console
$ stratum-rvf verify export.rvf
verified: export.rvf is the file that was packed (3 records, epoch 4)
```

The checks run in this order, so that the SHA-256, which sees everything, does not hide which more specific check would have refused:

1. The runtime opens the store read-only under its strict policy, with the pin record's key as the only trusted signer, the pin record's epoch as a floor, and no unsigned tail served.
2. Every record is read, and a key that appears more than once is refused.
3. The epoch, the witness head and the record count equal the pin record's.
4. The SHA-256 and size of the file equal the pin record's.

| Exit | Refusal |
|---|---|
| 0 | Verified. |
| 65 | The file's SHA-256 differs from the pin record, though every signed check passed (a change the signature does not cover). |
| 66 | The signature does not verify: the store was altered or damaged. |
| 67 | The store is an older signed state than the pin record's epoch: it was rolled back. |
| 68 | The store has no complete signed state at its end: it was truncated, or bytes were added after the last signature. |
| 69 | The epoch (a newer store than the pin record), witness head or record count differs from the pin record. |
| 70 | A record key appears more than once in the store. |
| 71 | The store is signed by a different key than the pin record names. |
| 72 | The store cannot be read, or a record in it is damaged. |
| 73 | The pin record cannot be read or is not valid. |

`pack` exits 74 when its input is refused, 64 when a destination exists without `--force`, and 1 when a file cannot be read or written. With `--json` both commands print one JSON value.

## Serving it to an agent (`stratum-rvf serve`)

```console
$ stratum-rvf serve --socket /var/lib/stratum-rvf/rvf.sock --root /srv/exports
```

This is an MCP server on a Unix socket, **off unless you start it**, offering two tools:

| Tool | Arguments | Does |
|---|---|---|
| `rvf_pack` | `input`, `out`, optional `pin`, optional `force` | `pack` on a JSON-lines file under the root. |
| `rvf_verify` | `store`, optional `pin` | `verify`. |

A tool failure has `isError` set and a body of `success: false`, an `exit_code` (the same codes as the table above, 64 for a bad argument or a path outside the root) and a `refusal` name such as `rvf_digest_mismatch`.

- **Every path is confined to `--root`.** A relative path is read from the root, never from the current directory. A path with `..` is refused even where it would stay inside. An absolute path must lie inside the root. A symbolic link that leads out, as a file or as a directory, is refused for inputs and outputs alike, and an output that is itself a link is never written through. Paths in replies are relative to the root. The check and the use are two steps, so keep the root a directory that only the operator and the sidecar write.
- **The record cap applies:** 1,000 records, refused before anything is written. An input file over 256 MiB is refused too.
- **No network.** The only listener is the socket, which is mode 0600 from the moment it exists (it is bound in a private staging directory and renamed into place). The socket must be outside the root. The dependency tree has no network or async-runtime crate.
- **Bounded:** a request line over 64 KiB closes the connection, at most 8 connections are served at once, an idle connection closes after ten minutes, and packs run one at a time.
- The wire is that of `stratum-memory`: JSON-RPC 2.0, one message per line, `initialize`, `ping`, `tools/list`, `tools/call`. It speaks protocol revision 2025-06-18 and any of the hub's older ones a client asks for.

### Registering it with the hub (an operator's step, not done here)

Nothing in this repository starts it or lists it. The hub runs stdio children, so a socket server is reached through a bridge. One way, as a `per_connection` entry in the hub's `hub.toml`, with the sidecar started by its own unit under an unprivileged user:

```toml
[[server]]
name = "rvf"
kind = "per_connection"
command = "/usr/bin/socat"
args = ["STDIO", "UNIX-CONNECT:/var/lib/stratum-rvf/rvf.sock"]
user = "stratum-rvf"
max_connections = 4
```

The hub gives the workspace `<socket_dir>/rvf.sock`; the sidecar's socket stays on the host. A host run at alpha.20 ([record](../evidence/step-4f/alpha20-host-run-2.md#alpha20-run2-cases)) ran a `per_connection` entry of this shape end to end: the hub exposed the sidecar's socket, a workspace listed the two tools, verified an export and was refused a path outside the export root, and removing the entry restored the hub's other servers. **That run used a small relay script in place of `socat`, so the `socat` line above has not been run.** The hub's [configuration reference](../crates/stratum-hub.md#configuration) is authoritative.

## Limits

- The signature scheme is whatever the runtime offers: Ed25519 only today. The pin record names it so that a later suite can be told apart.
- One pack holds at most 1,000 records, and every record is held in memory while packing. The cap was re-measured on a quiet disk; see the [sidecar's README](../../sidecars/stratum-rvf/README.md#the-record-cap).
- The check proves the file is the one that was packed, at its newest signed state. It does not prove the records were true when packed.
