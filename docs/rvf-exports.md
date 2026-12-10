# Signed exports in the RuVector Format (RVF)

`stratum rvf pack` writes a set of records as one signed `.rvf` store, and a small **pin record** beside it. `stratum rvf verify` checks a store against its pin record and refuses, in plain language and with its own exit code, anything that is not the file that was packed.

Both commands run on your machine alone: no node, no key file, no network. They are for taking a copy of records out of a system, keeping it, and being able to show later that it has not been changed, cut short or swapped for an older copy. The library is `stratum-rvf` (unpublished); the signing and checking are the `rvf-runtime` and `rvf-crypto` crates'.

## Packing

```console
$ stratum rvf pack records.jsonl --out export.rvf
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
$ stratum rvf verify export.rvf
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

## Limits

- The signature scheme is whatever the runtime offers: Ed25519 only today. The pin record names it so that a later suite can be told apart.
- One pack holds at most 1,000 records, and every record is held in memory while packing.
- The check proves the file is the one that was packed, at its newest signed state. It does not prove the records were true when packed.
