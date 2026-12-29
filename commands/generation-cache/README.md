# generation-cache

A content-addressed cache and receipt ledger for files produced by generative models:
speech, music, images, video.

## The problem

Generators are often paid per call, not reproducible, or both. The same text sent twice to a
speech model can come back as two different takes. Once a take has been reviewed and
accepted, regenerating it costs money and can silently change what was approved.

`generation-cache` keys every generated file by the request that made it, keeps the first
complete take on disk, and records each generation call in an append-only JSONL ledger. The
cache means "keep the take that was reviewed", not "reproducible". The misses in the ledger
are the bill.

## The key

A request is hashed as SHA-256 over the canonical JSON (object keys sorted, no insignificant
whitespace) of:

```text
["generation-request/1", provider, {"model": model, "weights": [sha256...]},
 params, [sha256 of each input file's bytes...], text-or-null]
```

Everything that can change the output must go into the document:

- the provider;
- the model identity and version;
- the SHA-256 of local weight files;
- every parameter, including the seed;
- the hash of each input file's *bytes* (not its name), in the order the generator reads them;
- the text or prompt.

Anything left out is a way for two different outputs to share one key. The schema tag opens
the document, so a change of layout changes every key.

## On-disk layout

```text
<root>/cache/generation/<aa>/<hash>/
    <output files>
    complete.json
```

`<aa>` is the first two hex digits of the hash. `complete.json` is written last:

```json
{"schema": "generation-complete/1", "request_sha256": "<hash>",
 "request": <the request document>, "outputs": {"<name>": "<sha256>"}}
```

## Completeness and verification

- `store` writes the outputs and then `complete.json` into a hidden staging directory beside
  the entry. It then renames that directory into place, so a crash never leaves a
  complete-looking partial entry.
- `lookup` is a hit only when all of these hold:
  - `complete.json` parses and names this request;
  - its stored request document hashes to the key;
  - it lists at least one output;
  - every listed output exists with exactly the listed SHA-256.
- Any other entry is *stale*. It counts as a miss, and the next `store` replaces it.
  - One exception: an entry that is, or holds as `complete.json` or a listed output, a
    symbolic link is an error, not stale, and `store` does not replace it. See
    [Symbolic links and the root](#symbolic-links-and-the-root).
- Output names are plain file names made of ASCII letters, digits, `.`, `_` and `-`. A name
  may not start with `.` and may not be `complete.json`.

Verification catches accidental damage, such as a truncated write, an edited output or a
missing file. It is not an integrity boundary against someone who can write to the cache:
they can rewrite an output and its digest together.

## Symbolic links and the root

The cache never reads or writes through a symbolic link below its root.

- The root is resolved and opened once. Links in the path *to* the root are followed:
  choosing the root is the caller's decision.
- Below it, `cache`, `generation`, the bucket `<aa>`, the entry `<hash>` and the files in
  the entry are opened one path component at a time, relative to the directory handle
  already held, without following links (`openat` with `O_NOFOLLOW` on Unix, the
  handle-relative equivalent on Windows, through the
  [`cap-std`](https://crates.io/crates/cap-std) crate). This has been run on Linux only;
  for Windows and macOS the crate is type-checked and nothing more.
- A file is opened without waiting (`O_NONBLOCK` on Unix), and its type, identity and link
  count are read from the open handle. A FIFO or a device put where a file was checked is
  refused without the command hanging on it.
- A symbolic link at any of those levels is an error that names the link, wherever the
  link points. `key`, `lookup` and `store`, and `Cache::lookup` and `Cache::store`, all
  refuse it. Nothing is read, written or removed through it.
- A link swapped in after the check fails the open instead of redirecting it. Staging, each
  file write and the final rename are relative to the open bucket.
- Levels a call does not touch (other buckets, other entries) are not inspected.

The paths in a returned `Entry` are plain paths. They held no link when the entry was
verified; a caller that opens them later by name relies on nobody having changed the cache
in between.

Version 0.1.0 followed such links and could write a cache entry outside the root. See the
[changelog](CHANGELOG.md).

## Concurrency

The first complete take wins. When `store` finds a verified entry for the same request, it
discards its own outputs and returns the existing entry. That holds whether the entry was
already there or another writer's rename landed first. Writers in one process and across
processes use distinct staging directories. Several `store` commands that start on an
absent ledger at once all succeed: one creates it and the others open that file.

Not guaranteed:

- Two concurrent misses for one request both call the generator and both pay. The cache
  decides which take is kept. It does not deduplicate the calls, and there is no lock.
- The `store` command appends a `miss` receipt line even when its own take was dropped,
  because the call was made. That line's `output_sha256` is the hash of the take that was
  kept.
- Replacing a *stale* entry is not atomic. If two writers find the same stale entry, the
  later one can remove the earlier one's fresh take and publish its own.
- A writer that is killed leaves its staging directory, `.<hash>.tmp-<pid>-<n>`, in the
  bucket. Nothing clears it unless a later writer happens to take the same name; it is
  never read as an entry. This is as in 0.1.0.
- A link put in place while a command runs is refused, but the message can be the
  operating system's own, `Too many levels of symbolic links (os error 40)` with the path,
  and not the usual "is a symbolic link".

## Library example

```rust
use generation_cache::{Cache, Lookup, Request};
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::temp_dir().join("generation-cache-example");
    std::fs::create_dir_all(&root)?;
    let cache = Cache::in_root(&root);

    let mut request = Request::new("pocket", "pocket-tts-1", json!({"voice": "alba", "seed": 1}));
    request.text = Some("Hello.".to_owned());

    if let Lookup::Hit(entry) = cache.lookup(&request)? {
        println!("reusing {}", entry.path("speech.wav").display());
    } else {
        let audio = b"RIFF....".to_vec(); // call the generator here, once
        let entry = cache.store(&request, &[("speech.wav", &audio)])?;
        println!("stored {}", entry.dir.display());
    }
    std::fs::remove_dir_all(&root)?; // the example's cache is temporary
    Ok(())
}
```

## Command line

```text
generation-cache [--root DIR] key    --provider P [--model M] [--params FILE] [--input FILE]...
                                     [--weight FILE-OR-SHA256]... [--text TEXT]
generation-cache [--root DIR] lookup (same request flags as key)
generation-cache [--root DIR] store  (same request flags) --output FILE... [--tier local|cloud]
                                     [--cost-usd N] [--gpu-seconds N] [--receipt FILE]
```

- **`key`** prints the request hash.
- **`lookup`** prints the root-relative entry directory and exits 0 on a verified hit. On a
  miss it exits 1 and prints `miss <hash>` (with the reason when the entry is stale) to
  standard error.
- **`store`** copies the `--output` files into the cache, verifies them, appends one receipt
  line and prints the entry directory.
  - The ledger is `<root>/generation-receipt.jsonl` unless `--receipt` names another file
    under the root.
  - The ledger is checked before the take is cached; see [The ledger file](#the-ledger-file).
  - `--tier cloud` is refused. Cloud receipts are written by the tool that made the paid call.
- **Errors** exit 2 and name the path they are about.

The root is `--root DIR`, else `$GENERATION_ROOT`, else the current directory. It is
canonicalised and opened once. Every `FILE` is resolved under it: `..` and absolute paths
outside the root are refused, and so is a `FILE` that is, or passes through, a symbolic
link below the root, even one that stays inside the root. All three commands also refuse a
cache that reaches the request's entry through a symbolic link. Printed paths are
root-relative and `/`-separated. Give a weight kept outside the root as its SHA-256.

One spelling is followed: an absolute `FILE` that does not begin with the canonical root is
canonicalised first, which follows links, and must then lie inside the root. So a path
through a link *to* the root (or to a directory in it) is accepted, and what is opened is
the canonical path, through the root handle, with no link below the root. A relative
`FILE`, and an absolute one that begins with the canonical root, is never canonicalised.

## Receipt line

Each line of the ledger is one compact JSON object:

```json
{"request_sha256":"<64 hex>","provider":"pocket","model":"pocket-tts-1","tier":"local",
 "cache":"miss","cost_usd":0.0,"gpu_seconds":null,"output_sha256":"<64 hex>","data_classes":[]}
```

- `tier` is `local` or `cloud`, and `cache` is `hit` or `miss`.
- `output_sha256` is the hash of the first output by name.
- `data_classes` holds caller-defined labels for the data that left the machine.
- `ledger_spend` sums `cost_usd` over the cloud misses of one provider. A line that does not
  parse is an error, not zero spend.

## The ledger file

A ledger is only ever appended to, and only when it is one. `store` and `append_receipt`
accept a ledger that is:

- absent, in which case it is created (the directory it goes in must exist); or
- a regular file, with a name that is not a symbolic link, with exactly one hard link, in
  which every non-blank line parses as a receipt line.

Anything else is refused with an error naming the path, and is left untouched. The checks
are made on the open file that is then written to. If the last existing line lacks its
newline, one is written first.

A ledger may not lie inside the cache, where it could sit in an entry's place and be
removed with it. `store` refuses a `--receipt` at or below `<root>/cache/generation`.
`append_receipt` does not know the root, so it goes by the names in the path and refuses
one with `cache/generation` among its directories.

`store` also refuses a ledger that is one of the same command's `--params`, `--input`,
`--weight` or `--output` files. A refused ledger means nothing is cached.

What it costs and what it leaves:

- The whole ledger is read, in a stream, each time a line is appended, to check that it
  is a ledger. That is about a third of a second per 100 MB (some 480,000 lines) in a
  release build, where 0.1.0 read nothing. Start a new ledger when that matters.
- The ledger is created before the take is cached and is never removed, because another
  writer may already hold it. A `store` that fails after that point leaves an empty
  ledger, which is a valid one.
- For the same reason, `--receipt cache` on a root that has no cache yet leaves an empty
  file named `cache`. Every `key`, `lookup` and `store` then fails with "cache is not a
  directory" until that file is removed.
- A last line with no newline that does not parse may be another writer's line, half
  written, so it is read again for up to one second before the file is refused as not a
  ledger. Each try reads the whole line, so the refusal takes longer when that line is
  very large: several seconds for a file of 100 MB that is one unterminated line.

`append_receipt`, `ledger_spend` and `sha256_file` take a path anywhere on the machine; only
the command line holds paths to a root.

## Compatibility

- The on-disk layout, `complete.json`, the key and the receipt line are byte-for-byte those
  of 0.1.0. Caches and ledgers written by 0.1.0 are read as they are.
- 0.2.0 refuses things 0.1.0 accepted: a symbolic link anywhere on the way to an entry, a
  `FILE` reached through a link, and a ledger that is not a ledger. A cache directory that
  is deliberately a link to another volume must become a root on that volume, or a mount.
- From 0.2.1 `sha256_file` and `ledger_spend` refuse a path that is not a regular file. 0.2.0
  read a device or a pipe that had a writer, such as `<(...)` or a piped `/dev/stdin`, and
  waited for ever on a FIFO that had none.
- No public signature has changed. The [changelog](CHANGELOG.md) lists each change.
- Platforms: developed and tested on Linux. For Windows (`x86_64-pc-windows-gnu`) and
  macOS (`aarch64-apple-darwin`) the library, the program and the tests type-check, with
  the no-follow opens coming from `cap-std`; the crate has not been run on either, and its
  symbolic link tests are Unix-only.
- No `unsafe` code, no network access and no subprocesses.

## Source

The source is in the Stratum repository, at
[`commands/generation-cache`](https://github.com/DreamLab-AI/stratum/tree/main/commands/generation-cache).
There it is a library with a command-line entry, not a workspace command of its own:
[`stratum-video`](https://github.com/DreamLab-AI/stratum/tree/main/commands/video) wraps
`run_cli` as `stratum-video generation-cache`, and nothing stages the `generation-cache`
program into a workspace. [NOTICE](NOTICE) records where the crate came from and what was
not checked.

```sh
cargo test --locked --manifest-path commands/generation-cache/Cargo.toml
```

## Licence

Apache-2.0. See [LICENSE](LICENSE). The crate keeps this licence inside the Stratum
repository, whose default is AGPL-3.0-only.
