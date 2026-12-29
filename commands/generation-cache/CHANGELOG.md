# Changelog

All notable changes to `generation-cache` are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html); while the version is `0.x`, a
change of the minor number may break callers.

## [0.2.1] - 2026-12-29

### Changed

- `sha256_file` and `ledger_spend` refuse anything but a regular file, with an error that
  names the path and says `not a regular file`. **0.2.0 read a pipe that had a writer, and a
  device.** A caller that passes a process substitution (`<(...)`), a piped `/dev/stdin` or
  `/dev/null` now gets an error: write the data to a file first, or hash bytes in memory with
  `sha256_hex`. No signature has changed. The command line already refused all of these.

### Fixed

- `sha256_file` and `ledger_spend` waited for ever on a FIFO that nobody wrote to. On Unix
  both now open without waiting.
- The program panicked, with status 101, when standard error or standard output was full or
  had no reader. A message that cannot be written is now dropped and the exit status stands:
  1 for a miss, 2 for an error. Output that cannot be written, `--help` included, is an error
  with status 2.

## [0.2.0] - 2026-12-28

### Security

Two faults in **0.1.0** let the crate read and write outside the root it was given. Both are
fixed in the crate itself, for the command line and for the library. **Affected: 0.1.0 (the
only earlier release). Upgrade to 0.2.0.**

- **Symbolic links were followed out of the root.** 0.1.0 opened the cache by path name.
  With a link at `cache`, `cache/generation` or the bucket `cache/generation/<aa>`,
  `store` wrote the entry (the output files and `complete.json`) wherever the link pointed,
  `lookup` then reported a hit through the link, and `key` and `lookup` did not look at the
  cache directory at all. An entry-level link (`<aa>/<hash>`) was read through by `lookup`
  and replaced by `store`. Files named on the command line (`--params`, `--input`,
  `--weight`, `--output`) were also read through links that led outside the root.

  Now the root is resolved and opened once, and every level below it (`cache`,
  `generation`, the bucket, the entry, and the files in the entry) is opened one path
  component at a time, relative to the handle already held and without following links
  (`openat` with `O_NOFOLLOW` on Unix, the handle-relative equivalent on Windows, through
  the `cap-std` and `cap-fs-ext` crates; run on Linux, and type-checked only for Windows
  and macOS). A symbolic link at any of those levels is
  refused with an error that names it, wherever it points, by `key`, `lookup` and `store`
  and by `Cache::lookup` and `Cache::store`. Staging, the write of each file and the final
  rename are relative to the open bucket, so a link swapped in after the check cannot
  redirect them. Every `FILE` argument of the command line is opened the same way, with
  one spelling followed: an absolute path that does not begin with the canonical root is
  canonicalised, which follows links, and must then lie inside the root; what is opened is
  that canonical path, through the root handle.

- **`store` appended its receipt line to any file.** `store --receipt FILE` appended to
  whatever `FILE` named, one of the command's own inputs included, and a ledger (the
  default `generation-receipt.jsonl` too) that was a symbolic link, or a second hard link
  to a file elsewhere, was appended to through the link.

  Now a ledger is appended to only when it is absent (it is then created, exclusively) or
  is a regular file, not reached through a symbolic link, with exactly one hard link, in
  which every non-blank line parses as a `ReceiptLine`. The checks are made on the open
  handle that is then written to. `store` refuses a ledger that is one of the same
  command's `--params`, `--input`, `--weight` or `--output` files. The ledger is checked
  before the take is cached, so a refused ledger caches nothing. `append_receipt` applies
  the same file checks. A ledger at or below the cache directory is refused, so that it
  cannot sit in an entry's place and be removed with it.

### Changed

These are the behaviours a caller of 0.1.0 could have relied on that are different now, and
the reason this release is 0.2.0 and not 0.1.1. No public signature has changed.

- `Cache::lookup` and `Cache::store` return an error when `cache`, `cache/generation`, the
  bucket, the entry, `complete.json` or a listed output is a symbolic link. A cache
  directory that is deliberately a link to another volume no longer works: give the cache
  a root on that volume, or mount it. `Cache::lookup` was documented as never failing.
- `Cache::lookup` and `Cache::store` return an error, not a miss, when the root,
  `cache`, `cache/generation` or the bucket exists and is not a directory.
- An entry that is a symbolic link, or whose `complete.json` or a listed output is one, is
  an error and not a stale entry: `lookup` does not report a miss and `store` does not
  replace it. 0.1.0 read through such a link and replaced an entry-level one.
- A link put in place while a command runs is refused, but can be reported in the
  operating system's words, `Too many levels of symbolic links (os error 40)`, with the
  path named.
- `append_receipt` refuses a file that is not a receipt ledger, a symbolic link, a file
  with more than one hard link, and anything that is not a regular file. It used to append
  to all of them. It also refuses a path with `cache/generation` among its directories.
- The ledger is read in full, in a stream, every time a line is appended, to check it:
  about a third of a second per 100 MB, where 0.1.0 read nothing.
- `store` creates an absent ledger before it caches the take and never removes it, so a
  `store` that fails after that point leaves an empty ledger behind.
- The command line refuses a `FILE` argument that is, or passes through, a symbolic link
  below the root, including a link that stays inside the root. An absolute path that
  reaches the root by another spelling is canonicalised first, as above. It refuses a
  `--receipt` file that is also an input or output of the same command, or that lies at
  or below `cache/generation`.
- `Root::new` opens the root directory and keeps the handle for as long as the `Root`
  lives.
- Dependencies: `cap-std` and `cap-fs-ext` 4.0.3 are new, and on Unix `rustix` 1.1, which
  those two already use, is named directly for one constant.

### Added

- When the last line of an existing ledger lacks its newline, `append_receipt` and `store`
  write one before the new line instead of running the two together.
- Error messages name the path they are about.
- Files are opened without waiting (`O_NONBLOCK` on Unix) and their type is checked on the
  open handle, so a FIFO or a device in a file's place is refused and does not hang the
  command.
- Several `store` commands that start on an absent ledger at once all succeed, and a line
  another writer is part-way through appending is waited for, not taken for damage. The
  wait is at most one second: an unterminated last line that does not parse is read again
  for that long before the file is refused, and for longer when the line is very large,
  since each try reads all of it.
- `CHANGELOG.md`; documentation examples on every public function; integration tests for
  each fault above and for compatibility with 0.1.0.

### Unchanged

- The on-disk layout, `complete.json`, the key derivation and the receipt line are
  byte-for-byte those of 0.1.0. Caches and ledgers written by 0.1.0 are read as they are;
  `tests/compat.rs` proves it against a cache and ledger written by the 0.1.0 binary.
- Exit statuses and printed output of `key`, `lookup` and `store`.
- A writer that is killed still leaves its staging directory in the bucket, and nothing
  clears it.

### Fixed

- The package's `repository` address pointed at a repository that is now private. The
  source is now in the public Stratum repository,
  <https://github.com/DreamLab-AI/stratum/tree/main/commands/generation-cache>, and this
  package names it.

## [0.1.0] - 2026-11-29

First release: the cache, the receipt ledger and the `generation-cache` command.
