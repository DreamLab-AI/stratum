# Step 2 review fixes: `stratum-node-cli` (K13, K14, K19, K20)

Scope: `crates/stratum-node-cli/` only. The findings are from
`docs/expectations/step-2-code-review.md` and their line numbers are against
9137098. Each claim was checked against the current tree first. For each
finding a test was written, seen to fail against the unfixed code, and the fix
was then applied. Nothing is committed (the lead commits). No new
dependencies and no `unsafe` were added.

## K13: the archive and its manifest could be left as a mismatched pair (major)

**Verdict: confirmed.** In the current code, `install` called
`fs::rename(archive_temp, archive)` and then `fs::rename(manifest_temp,
manifest)`, with no rollback. Under `--force`, if the second rename failed,
the new archive sat beside the old manifest.

**Test (failed before the fix):**
`export::tests::a_failed_manifest_step_never_leaves_a_new_archive_beside_an_old_manifest`.
It places an old archive with an old manifest that describes it, and stages a
new archive with no manifest temp, so the manifest step fails. It then asserts
that any manifest present names the SHA-256 of the archive beside it. On the
old code the test failed at the assertion: the new archive sat beside the old
manifest.

Two regression guards also pass:

- `a_failed_archive_step_keeps_the_old_pair`: a non-empty directory at the
  archive's name makes the archive move fail, and the old manifest is put
  back.
- `a_forced_export_replaces_the_pair`: after a successful forced export,
  nothing but the two files is left.

**Fix (`export.rs`: `install`, `place`, `place_new`, `place_replacing`):** the
manifest is the commit point and is always placed last.

- `--force`: three steps.
  1. Rename the old manifest aside to `.<name>.manifest-old-<tag>`, then sync
     the directory.
  2. Rename the archive over the old one. If this fails, the old manifest is
     moved back, so the old pair is unchanged.
  3. Discard the set-aside manifest and rename the new manifest into place. If
     this rename fails, the error says the archive is in place with no
     manifest.
- Then sync the directory.

**Guarantee:** a manifest present beside an archive always describes that
archive.

**Limit:** two renames cannot be atomic. A failure or crash between them
leaves an archive with no manifest, plus at worst a hidden
`.<name>.manifest-old-…` file, but never a mismatched pair. Forced exports to
the same name that run at the same time are not coordinated.

This is documented in the `Session::export` rustdoc, the `place` rustdoc and
the README's Export section.

**Reader side:** the client has no path that reads an export manifest back.
`MANIFEST_SUFFIX` is used only by the writer (`grep -rn MANIFEST_SUFFIX src
tests`), and the "pods backup manifest" in 9137098 is the node's backup event,
not this file. The README now tells users to compare `sha256sum <archive>`
with `archive.sha256`.

## K14: an export could replace a file that appeared after the absence check (minor)

**Verdict: confirmed.** The `check_absent` calls at the top of `export` were
followed by plain `fs::rename`, which replaces whatever is at the target.

**Tests (both failed before the fix, because the old code returned `Ok` and
replaced the file):**

- `export::tests::an_archive_appearing_after_the_check_is_never_replaced`
- `export::tests::a_manifest_appearing_after_the_check_is_never_replaced`:
  this test also asserts that the archive placed a moment earlier is
  withdrawn.

**Fix:** without `--force`, both names are created exclusively with the new
`private_file::place_new`.

- On Linux it is `rustix::fs::renameat_with(…, RenameFlags::NOREPLACE)`. The
  `fs` feature is already enabled, so no change to `Cargo.toml` was needed.
- On `EINVAL`, `ENOSYS` or `EOPNOTSUPP`, and on other Unixes, it uses
  `std::fs::hard_link` and then removes the temp file. It never falls back to
  a plain rename.
- `EEXIST` gives the existing message, "… already exists; pass --force to
  replace it".
- If the manifest's name has been taken, the export withdraws the archive it
  just placed. It does so only if the name still holds the same inode
  (compared by `dev`/`ino`).

`check_absent` stays as the early refusal before the walk.
`private_file::tests::both_placements_refuse_an_existing_target` covers both
the `renameat2` path and the hard-link path.

## K19: the redaction list forgot old `Authorization` values (minor)

**Verdict: confirmed.** `RECENT_LIMIT = 32` forms, with two forms per header.
`wait_provisioned` signs one poll per interval and prints a node-stored
`last_error`, which can quote an earlier header. An export's final report
prints server-supplied skipped IDs after up to hundreds of thousands of
signatures.

**Tests:**

- `redact::tests::every_signature_of_a_command_stays_registered` failed
  before the fix: the first of 1,001 headers came back unredacted. It checks
  the whole header, the token inside JSON, and the token in lowercase.
- `a_whole_export_of_signatures_stays_cheap` (100,000 registrations, no
  timing assertion) also failed before the fix, through the same eviction.
- `a_token_glued_to_other_characters_is_still_redacted` passes on both old
  and new code. It guards against a design that matches only exact base64
  runs.

**Fix (`redact.rs`):** nothing is evicted. Each signed token is kept only as
digests: a 16-byte SHA-256 prefix of its first 64 lowercased characters, its
length, and a 16-byte SHA-256 prefix of the whole lowercased token. These sit
in a `BTreeSet`, so no credential is held in the clear.

Redaction scans the text once:

1. At each position it compares against the few distinct 8-character anchors.
   Every token is base64 of `{"id":…`, so in practice there is one anchor.
2. Only on an anchor match does it look up the 64-character key digest.
3. Only for a candidate found that way does it hash the full window.

The cost is linear in the text, whatever the number of tokens. A token glued
to other characters is still found. Tokens shorter than 64 characters (none
in practice) go to the existing permanent needle list.

**Bound:** a process runs one command, and the command that signs the most is
`export`. It is capped at 100,000 entries. The `Walk` makes three signed
requests per entry: the fetch, the ACL beside it, and the recheck in
`verify`. That is about 300,000 signatures at about 60 bytes each with tree
overhead, some 18 MB. `BUSY_RETRIES = 3` re-signs a request the gate refuses
as busy, so the ceiling, with every request retried, is about 1.2 million
signatures and 72 MB. This bound is explained in the `Signed` rustdoc.

**Layout check:** the index assumes the first 64 token characters differ
between tokens. `stratum-node-core`'s `RawEvent` serialises `id` first, so the
key covers `{"id":"` and 41 hex digits of the event ID.
`real_signatures_share_the_anchor_and_differ_within_the_key` pins this
against two real `client::sign` outputs, not against the test fixture.

**User-visible change:** an echoed header now prints as `Nostr <redacted>`
rather than `<redacted>`. The scheme word is not secret. The README's Secrets
section is updated.

## K20: private files were written under their final name (minor)

**Verdict: confirmed.** The review rated this plausible. `private_file::create`
opened the final path with `create_new` and then wrote to it, so a kill
between the open and `write_all` left an empty or partial key or resume file.
The next `create` then failed with `AlreadyExists`.

**Tests:**

- `private_file::tests::a_write_stopped_part_way_leaves_nothing_under_the_final_name`
  failed before the fix. A panic inside the write stands in for a kill,
  because no error path runs.
- `a_file_appearing_during_the_write_is_kept` failed before the fix. Old
  behaviour: it returned `Ok` and wrote over the other file.
- `a_complete_file_is_private_and_nothing_else_is_left` checks mode `0600`,
  that no temp file is left, and that overwriting is still refused.

**What these tests cannot cover:** an in-process test cannot deliver a real
`SIGKILL`. The tests exercise the seam (`create_with`) at the point where the
process would die.

**Fix:**

1. An early absence check, so a secret is not written to disk only to be
   thrown away.
2. Create `.<name>.tmp-<12 hex>` beside the target with `create_new` and mode
   `0600`.
3. Write and `fsync` the temp file.
4. Move it with `place_new`, which never replaces an existing file.
5. Sync the parent directory.

The temp file is removed on any error. The existing refusal to overwrite is
kept. A real kill can leave the hidden temp file, never a partial file under
the final name. This is documented in the `create` rustdoc and the README's
Secrets section. It covers both `generate_key_file` and the setup resume file.

## Gates

All gates were run with `CARGO_TARGET_DIR=<target dir>`:

```
cargo fmt -p stratum-node-cli -- --check                                   exit 0
cargo clippy -p stratum-node-cli --all-targets --locked -- -D warnings     Finished, no warnings
cargo test -p stratum-node-cli --no-fail-fast                              lib 33, config 14, export 7,
    key_files 12, membership 7, round3 20, secrets 2, setup 12, sign_audit_backup 11,
    status_and_errors 10, tenant 23, url 6, doctests 14: all passed, 0 failed
RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-node-cli --no-deps         Generated, no warnings
```

Not run here, as the brief asked: workspace-wide commands, `cargo package` and
the stratum-e2e suite.
