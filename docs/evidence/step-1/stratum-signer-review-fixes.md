# stratum-signer: fixes for cross-vendor review round 2, Part B

**Worktrees:** none created; `git worktree list` shows only the main checkout.

**Scope:** `crates/stratum-signer` only, plus one line in the root `[workspace.dependencies]`. No other crate was edited. Nothing was committed, pushed or published, and no worktrees were created.

**Source of findings:** `docs/reviews/step-1-code-review-round-2.md`, Part B and the checker notes.

## Summary

| # | Severity (reviewer) | Verdict | Regression test(s) | Failed before the fix? |
|---|---|---|---|---|
| B1 | High | Accepted, fixed | `group_or_world_writable_state_dir_is_refused_and_left_empty`, `symlinked_state_dir_is_refused_with_or_without_trailing_slash`, `regular_file_as_state_dir_is_refused`, `install_into_untrusted_state_dir_is_refused`, `group_readable_state_dir_is_accepted` (tests/keystore.rs); `state_dir_owned_by_another_user_is_refused` (unit, keystore.rs) | Yes: the first four failed (the old code returned `Ok`, or `Io` for the file case). The owner test calls a function the fix introduced. |
| B2 | High | Accepted, fixed; residual stated below | No test reaches the new `ReplacedDuringCreate` branch: that needs a same-uid swap inside the window, which cannot be injected without a test hook. `concurrent_create_or_load_yields_one_did` and `keystore_hard_link_count_and_content_survive_reload` show only that normal descriptor-relative publication still works. | No. It is a race and no deterministic pre-fix test exists. |
| B3 | Medium | Accepted, fixed | `fifo_at_keystore_path_is_refused_without_blocking`; the existing `symlinked_keystore_is_refused` and `dangling_symlink_is_refused_not_followed`; `key_file_owned_by_another_user_is_refused` (unit) | No. The old code also refused a FIFO or symlink that was already in place. The bug is the window between the check and the open, which a test cannot hit deterministically. |
| B4 | Medium | Accepted, fixed | `keystore_mode_is_0600_under_restrictive_umasks` (tests/umask.rs, its own binary) | Yes. Under umask 0400, creation succeeded and left a file that could not be loaded. |
| B5 | Medium | Accepted, fixed | No deterministic test: fsync durability and a failing directory sync cannot be observed or injected without a fault-injection filesystem. `keystore_hard_link_count_and_content_survive_reload` checks that loading never rewrites the key. | n/a |
| B6 | Medium | Accepted, fixed | `oversized_archive_is_refused_before_parsing`, `too_many_recipient_stanzas_are_refused_before_parsing`, `export_refuses_more_than_the_recipient_limit`; boundary `archive_at_the_recipient_limit_fits_and_imports` (tests/backup.rs) | Yes, the first three failed. The boundary test passes on both versions by design: it guards against setting the cap too low. |
| B7 | Low | Partly accepted: guard ownership fixed. Stale-file recovery not added (reason below). | None. Neither changed branch (a failed `O_EXCL` create, a failed unlink then retry) can be triggered without fault injection. `concurrent_create_or_load_yields_one_did` shows only that the normal path leaves no temporaries. | n/a |
| B8 | Low, dependency | Not fixable in this crate (reason below) | — | — |

Output from the pre-fix run, with the new declarations in place and no behaviour yet: `backup` 12 passed, 3 failed; `keystore` 15 passed, 4 failed; `umask` 0 passed, 1 failed. The failures were exactly the tests marked "Yes" above.

## Findings

### B1: state directory not validated or pinned — accepted

**Fix.** A new internal type, `StateDir::open`, runs first in every constructor (`create_or_load`, `load_expecting`, `StagedKey::install_into`):

- The path is rebuilt from `Path::components()`. This drops a trailing `/`, which on Linux would make the kernel follow a final-component symlink even with `O_NOFOLLOW`.
- It is opened once with `open(O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)`. `ELOOP` and `ENOTDIR` are both refusals. In this environment a symlinked directory returns `ENOTDIR`, not `ELOOP`. A follow-up `symlink_metadata` only chooses between `StateDirSymlink` and `StateDirNotDirectory` for the message; the security decision has already been made.
- `fstat` on the open handle must show a directory owned by the effective uid (`rustix::process::geteuid`) with no `0o022` bits. The policy is a pure function, `check_state_dir_metadata`, so the foreign-owner branch can be unit-tested without privileges by passing `euid + 1`.
- That handle is held for the whole operation. Every later step (`openat`, `linkat`, `statat`, `unlinkat`, `fsync`) is relative to it, so renaming the path or an ancestor after the open cannot redirect the operation.
- Nothing is created in a directory that fails. The tests check that it is still empty.

The key file's owner is now checked too (`KeystoreError::WrongOwner`).

**Not covered, and documented:** ancestors of the state directory are resolved normally. The caller owns the path that leads to the state directory. The controller creates it with mode `0700`.

### B2: temporary file linked by path after it was closed — accepted, with a stated residual

**Fix.** The temporary is created with `openat(dirfd, ".node-key.tmp-<pid>-<hex>", O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600)` and published with `linkat(dirfd, temp, dirfd, "node-key", 0)` through the same directory handle. After a successful link, `statat(dirfd, "node-key", AT_SYMLINK_NOFOLLOW)` must return the same `(st_dev, st_ino)` as `fstat` on the descriptor the key was written through. If it does not, the call returns `KeystoreError::ReplacedDuringCreate` and no signer. The file still open is closed only after this check. The temporary name prefix is byte-for-byte unchanged, because the controller's `report_key_temporaries` matches on `.node-key.tmp-`.

**Residual.** As the reviewer warned, this is still a named-path publication, not an `O_TMPFILE` publication. It is sound because of B1: once the directory admits writes only from its owner, the only processes that can swap the temporary between the write and the link run as the same uid (or root). Unix permissions cannot separate those, and the contract does not defend against root. If such a swap happens anyway, the inode check catches it. A foreign `node-key` left behind is then refused on the next load by the owner, type and mode checks, or by `load_expecting`'s DID check. `O_TMPFILE` plus `linkat(AT_EMPTY_PATH)` was considered and not used. Before kernel 6.10 that link needs `CAP_DAC_READ_SEARCH`, or a `/proc/self/fd` round trip, and not every filesystem supports `O_TMPFILE`. Under B1 it buys nothing against the stated attacker.

### B3: `File::open` follows symlinks and can block on a FIFO — accepted

**Fix.** `read` opens with `openat(dirfd, "node-key", O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_NOCTTY | O_CLOEXEC)` and then validates type, owner and mode on that descriptor (`check_key_metadata`). There is no separate inspection step, so there is no window between check and use. The errors map as follows: `ELOOP` gives `Symlink`, `ENXIO` (a socket) gives `NotRegularFile`, `ENOENT` gives `None`. A FIFO opens at once because of `O_NONBLOCK` and is then refused as `NotRegularFile`. The test runs the load on a thread with a 10-second timeout to prove it does not block. `KeystoreError::ChangedDuringOpen` is no longer returned. It is kept, with its doc saying so, so that existing matches still compile.

### B4: restrictive umask installs an unreadable key — accepted

**Fix.** Right after `openat` creates the temporary, `fchmod(fd, 0600)` sets the exact mode on the descriptor. `fstat` then has to show exactly `0600` and the effective uid as owner. All of this happens before any key byte is written. A mismatch returns the new `KeystoreError::UnexpectedMode { mode }`, never `Ok`. The process umask is never changed. The test is in `tests/umask.rs`, a single-test binary, because the umask applies to the whole process and would disturb parallel tests. It covers umasks `0400`, `0200` and `0777`, creates the directory before changing the mask, and restores the mask afterwards.

### B5: reader can acknowledge a key before it is durable; sync error after publication — accepted

**Decision on what a loader may assume.** A key returned by any constructor is durable. `read` syncs the key file and then the directory handle before it returns a key. So if process A has linked `node-key` but not yet synced the directory, process B does the sync itself before it returns. Content durability was already guaranteed, because creators fsync the file before linking.

**Creator.** `create_exclusive` runs link, inode check, unlink of the temporary, then directory sync, and returns `Ok` only after the sync succeeds. If a step after the link fails, the caller gets an error and must not record the DID. The state left behind is either "no key" or "a complete, synced key file", never a partial one. The next start handles both: `create_or_load` adopts the existing file (and syncs the directory) or creates a new one. Neither breaks anything, because no DID was recorded. For `install_into`, a retry into the same directory returns `AlreadyExists`, and `load_expecting(staged.node_did())` confirms the key. The controller installs into a fresh staging directory, so this does not block restore. This is documented on `create_or_load`, `install_into` and in the crate documentation.

**Cost.** Two `fsync` calls per load. Loads happen at start-up, verification and restore.

### B6: no bound on ciphertext size or recipient count before `age` parses — accepted

**Fix.** Two new public constants:

- `MAX_BACKUP_RECIPIENTS = 32`.
- `MAX_BACKUP_CIPHERTEXT_LEN = MAX_BACKUP_RECIPIENTS * 2048 + 4096`, which is 69,632 bytes.

`import_encrypted` checks the length first (`ImportError::TooLarge { len, max }`). It then finds the end of the header at the first `\n--- `; if there is none, it returns `Corrupt` without calling `age`. It counts the `\n-> ` stanza openers before that point and returns `ImportError::TooManyRecipients { count, max }` above `MAX_BACKUP_RECIPIENTS + 1`. The extra stanza is allowed because `age` adds at most one "grease" stanza to every file, which I checked in `age-core-0.13.0/src/format.rs` (`grease_the_joint`). The count is exact for the binary v1 format because stanza bodies are unpadded base64, which contains no `-`. `export_encrypted` refuses more than the limit (`ExportError::TooManyRecipients { count, max }`), so it can never produce an archive the importer refuses. The boundary test exports to exactly 32 fresh PQ recipients, checks that the result fits under the limit and that one stanza is under 2 KiB (measured, not assumed), and imports with the last identity.

**For the controller (not changed here):** enforce `MAX_BACKUP_CIPHERTEXT_LEN` before buffering an uploaded archive, and `MAX_BACKUP_RECIPIENTS` when the recipient list is configured. `stratum-node-config` has no limit on the recipient list today.

### B7: temporary-file guard ownership and crash recovery — partly accepted

**Fixed:**
- The guard is armed only after `openat(O_EXCL)` succeeds, so it can never unlink a name this call did not create.
- `TempFile::remove` disarms only after `unlinkat` succeeds, so a failed unlink is retried by `Drop`.
- Both operations go through the directory handle.

**Not added: automatic recovery of stale temporaries.** A crash between the write and the unlink can still leave a `0600` temporary. It sits in a directory that, after B1, only its owner can enter for writing, and it is owned by the service user. A removal that cannot be confused with a concurrent creator's live file would need a lock protocol, for example `flock` on each temporary, with its own narrow race at creation. The controller already reports leftovers on start-up rather than deleting them, for exactly this reason (`boot.rs`, `report_key_temporaries`). I left that policy in place.

### B8: `age` stream decryption may leave an unwiped plaintext copy — not fixed here

The copy is made inside `age 0.13.0` (`src/primitives/stream.rs`, the `decrypt(...).map(SecretSlice::from)` call), via `secrecy 0.10.3`'s `From<Vec<S>>`, which calls `into_boxed_slice`. This crate never sees that allocation, so it cannot wipe it. The fix belongs upstream: `age` should build its `SecretSlice` without a reallocating shrink, or wipe the source. The contract places memory disclosure outside what the secret-handling checks can prove. Recorded as an upstream follow-up.

## Public API changes

No existing public signature changed. The additions:

**`KeystoreError`** (`#[non_exhaustive]`), new variants:
- `WrongOwner { owner: u32, expected: u32 }`: the key file is owned by another uid.
- `UnexpectedMode { mode: u32 }`: a newly created file is not exactly `0600`.
- `ReplacedDuringCreate`: the final name does not refer to the inode just written.
- `StateDirSymlink`
- `StateDirNotDirectory`
- `StateDirWrongOwner { owner: u32, expected: u32 }`
- `StateDirInsecureMode { mode: u32 }`

Behaviour notes:
- `ChangedDuringOpen` is no longer produced; the variant remains.
- A missing state directory is still `KeystoreError::Io`. The existing test `missing_state_directory_is_an_io_error` still passes.

**`ImportError`** (`#[non_exhaustive]`), new variants: `TooLarge { len: usize, max: usize }` and `TooManyRecipients { count: usize, max: usize }`, where `max` is the stanza limit, `MAX_BACKUP_RECIPIENTS + 1`.

**`ExportError`** (`#[non_exhaustive]`), new variant: `TooManyRecipients { count: usize, max: usize }`.

**New public constants:** `MAX_BACKUP_RECIPIENTS`, `MAX_BACKUP_CIPHERTEXT_LEN`.

**Behaviour changes callers may notice:**
- Every constructor now refuses a state directory that is group- or world-writable, symlinked or foreign-owned.
- Loading now fsyncs the key file and the state directory.
- `export_encrypted` refuses more than 32 recipients.

`cargo check -p stratum-controller --all-targets` compiles against the changed crate, and `cargo test -p stratum-controller` passes against it: 3, 71 and 1 tests across its binaries, none failed. The controller was not edited. Its `fsutil` creates state directories with mode `0700`, which passes B1.

## Dependency change

- **Root `Cargo.toml`, one line in `[workspace.dependencies]`:** `rustix = { version = "1.1", default-features = false, features = ["std", "fs", "process"] }`. `crates/stratum-signer/Cargo.toml` gains `rustix.workspace = true`.
- **Features.** `process` was added on top of the suggested `fs`, as a deliberate deviation: `geteuid` (for the owner checks) lives in `rustix::process`. The umask test also uses `rustix::process::umask`, so the test needs no `unsafe` libc call. `std` is kept so `OwnedFd` converts into `std::fs::File`.
- **API source.** I read the API from the downloaded `rustix-1.1.6` source (`src/fs/at.rs`, `src/fs/fd.rs`, `src/process/id.rs`, `src/process/umask.rs`, `src/backend/linux_raw/fs/types.rs`). The resolved version is 1.1.6.
- **Dependency count.** The lock file has no new packages: 257 before and after, because `rustix 1.1.6` was already there through other crates. The signer's normal dependency tree (`cargo tree -p stratum-signer -e normal`) grows from 205 to 208 unique lines, adding `rustix v1.1.6`, `bitflags v2.13.2` and `linux-raw-sys v0.12.1`. On Linux, rustix uses its raw-syscall backend; `libc` is not pulled in by this crate.
- `unsafe` is still denied workspace-wide. This crate contains none.

## Gates (run from the workspace root, after the final edit)

| Gate | Result |
|---|---|
| `cargo fmt -p stratum-signer -- --check` | clean (no output) |
| `cargo clippy -p stratum-signer --all-targets -- -D warnings` | `Finished`, no warnings |
| `cargo test -p stratum-signer` | unit 4 passed; backup 15 passed; keystore 19 passed; secrets 4 passed; signing 9 passed; umask 1 passed; doc-tests 5 passed; 0 failed |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-signer --no-deps` | `Finished`, documentation generated, no warnings |

## Files changed

- `Cargo.toml` (one dependency line). `Cargo.lock` gained only `"rustix"` in `stratum-signer`'s dependency list; the other lock differences in the working tree come from other engineers.
- `crates/stratum-signer/Cargo.toml`
- `crates/stratum-signer/src/keystore.rs`
- `crates/stratum-signer/src/backup.rs`
- `crates/stratum-signer/src/signer.rs`
- `crates/stratum-signer/src/lib.rs`
- `crates/stratum-signer/tests/keystore.rs`
- `crates/stratum-signer/tests/backup.rs`
- `crates/stratum-signer/tests/umask.rs` (new)
