# Step 3b-3: the security review's findings in `stratum-runner`, fixed

Date: 2026-12-05. Review: [`step-3b3-code-review-security.md`](../../expectations/step-3b3-code-review-security.md). Design: [`step-3b3-plan.md`](step-3b3-plan.md) §3.5, §5, §11. As built before this: [`step-3b3-wave1-runner.md`](step-3b3-wave1-runner.md), [`step-3b3-wave1-wipe.md`](step-3b3-wave1-wipe.md).

Status in one paragraph. All seven findings in the brief are fixed in `crates/stratum-runner/src/**`, each with a test named for it. Format, clippy, tests and documentation are clean for `stratum-runner` (with and without `fake`) and `stratum-fake-docker`. `stratum-fake-docker` needed no change. No `Cargo.toml` or `Cargo.lock` change, no new dependency, no `unsafe`. Four things to read before the rest:

1. **One assertion in a file I do not own now fails**: `crates/stratum-e2e/tests/e2e/support/work.rs`, in `e3b_29_the_fake_engine_runs_the_real_wipe_and_check_on_a_temporary_slot`, compares a whole wipe report with a JSON literal, and the report has two added members (§5, item 1). The 17 `step3b3_*` end-to-end tests pass.
2. **The depth limit is 4 096, not the review's example of 65 536**, because of a kernel cost I measured here (§3, M1).
3. **A create that mounts a slot may now run one check container first** (finding 3): the first after a runner start, and after the runner's view of the slot changes. It runs under the owner's turn.
4. **What only the host can show** is in §7: the wipe under its real 256 MiB limit, and the cost of `..` on a real slot.

---

## 1. What other crates see

Nothing was renamed or removed. Every flag, wire body and report member that existed still reads and means what it did. The count a wipe reports for a tree is unchanged, with or without the depth limit in play (tested).

### 1.1 Report file (written by `wipe-slot` and `check-slot`, read by the runner)

Added members, all optional when read (`#[serde(default)]`), so a report in the earlier shape still parses:

| Report | Member | Meaning |
|---|---|---|
| wipe | `f_type` | The type of the filesystem the wipe worked on, from the descriptor of the slot's root it removed everything through. Absent when the root was never opened |
| wipe | `fsid` | That filesystem's identity, written as `CheckReport.fsid` is |
| check | `root_attributes` | How many extended attributes the root carries that its owner could set: `user.*` names and `system.posix_acl_*`. `null` when they could not be listed |
| check | `root_flags` | The inode flags on the root that its owner could set, as `FS_IOC_GETFLAGS` numbers them; 0 on a filesystem without inode flags. `null` when unreadable |

```json
{"mode":"check","version":1,"entries":0,"root_uid":65532,"root_mode":448,"f_type":61267,"total_bytes":1182793728,"avail_bytes":1077936128,"fsid":"0123456789abcdef","root_attributes":0,"root_flags":0}
{"mode":"wipe","version":1,"outcome":"emptied","entries_removed":1234,"blocked":[],"f_type":61267,"fsid":"0123456789abcdef"}
```

A report that leaves the new members out is read as "not shown": the runner then reserves nothing (check) and deletes no marker (wipe, with the real probe).

### 1.2 `runner.sock` behaviour that changed

| Route | Change |
|---|---|
| `POST /v1/slots/{slot}/reserve` | Also 409 `workspace_mismatch`, `field` **`not_empty`**, when the slot holds no entry but its root is not clean: mode other than 0700, any `user.*` attribute or POSIX ACL, any owner-settable inode flag, or a check report that does not say. `not_empty` was chosen over a new field name because the controller maps an unknown field to a marker mismatch, and this is data left in a slot |
| `POST /v1/slots/{slot}/wipe` | 500 `wipe_failed`, marker kept, when the wipe container reported `emptied` but named another filesystem than the one the runner sees at the slot (before the wipe and after it), or named none. A new blocked reason, **`root_metadata`**, at path `.`. Blocked `path` and `reason` are printable (§1.4) |
| `POST /v1/containers` with `workspace` | May run one check container before the job's container is created (finding 3). New answers from that: 409 `workspace_mismatch`, `field` `daemon_view_differs`; 409 `workspace_mismatch`, `field` `filesystem_changed` (the runner's view changed during the check); 409 `conflict` (the slot is busy); 502 `daemon_error` (the check left no valid report or did not finish in `check_wait`). All four were already answers of this route or of reserve |

### 1.3 One-off container profile

The check container's slot mount is now `"ReadOnly": true`. The wipe container's is unchanged (read-write). The report file mount is read-write for both.

### 1.4 A shown path

`blocked[].path` holds printable characters only. As before, a byte that is not UTF-8 is `\xNN` and the path is cut at 1024 bytes on a whole character or escape. Added: every control character (C0, DEL, C1), every invisible or direction-changing character (U+061C, U+200B to U+200F, U+2028 to U+202E, U+2060 to U+206F, U+FEFF, U+FFF9 to U+FFFB, U+E0000 to U+E007F) and **the backslash itself** are written as the `\xNN` of their UTF-8 bytes. Escaping the backslash (`\x5c`) is what makes the result unambiguous: a backslash in a shown path is always the start of an escape the walk wrote. A name with a literal backslash is therefore shown differently from before; nothing else about ordinary names changes.

A path below a directory that the depth limit moved is shown from its new place: it begins `.stratum-wipe-hoisted-<n>/`.

### 1.5 Rust API (all additive unless marked)

```rust
// wipe
pub const SLOT_ROOT_MODE: u32 = 0o700;
pub mod reasons { pub const ROOT_METADATA: &str = "root_metadata"; }
pub struct Filesystem { pub f_type: u64, pub fsid: Option<String> }
impl Filesystem { pub fn of<Fd: AsFd>(fd: Fd) -> Option<Self>; }
pub struct CheckReport { /* … */ pub root_attributes: Option<u64>, pub root_flags: Option<u32> }   // two fields added
impl CheckReport { pub fn root_is_clean(&self) -> bool; }
pub struct WipeReport { /* … */ pub f_type: Option<u64>, pub fsid: Option<String> }                // two fields added
impl WipeReport { #[must_use] pub fn on(self, filesystem: Filesystem) -> Self; }                   // emptied() and blocked() unchanged

// slots
pub struct SlotFacts { /* … */ pub mount_id: Option<u64> }       // field added; optional in a facts file, left out when None
pub fn wipe_view_agrees(facts: &SlotFacts, report: &WipeReport) -> bool;
pub trait SlotProbe { /* … */ fn wipe_view_agrees(&self, facts: &SlotFacts, report: &WipeReport) -> bool; }   // REQUIRED method added
```

- `SlotProbe` gains a required method: any implementor outside the crate would need it. There is none (nothing depends on `stratum-runner`). `FakeSlotProbe` answers `true`, as it does for `daemon_view_agrees`, because the fake engine runs containers on plain directories whose identity is not the facts file's.
- A struct literal of `CheckReport`, `WipeReport` or `SlotFacts` outside the crate would need the new fields. There is none.
- A `FakeSlotProbe` facts file needs no change. The end-to-end support's `healthy_facts` has no `mount_id`, which reads as "the kernel gives none".

### 1.6 What the end-to-end tests will notice

- With the fake-slots runner, after `restart(Part::Runner)` the first job to mount a slot is preceded by a `-check-<slot>` container, created, run and removed. It is never listed by `GET /v1/containers`. The fake engine's record of creates has one more entry.
- A reserve through a runner that is still running records the comparison, so the first job after it runs no extra container.

---

## 2. Findings: change, test, what is left open

Test names are in `crates/stratum-runner/src/wipe/walk/tests.rs` (prefix `wipe::walk::tests::`) or `crates/stratum-runner/src/tests/slots.rs` (prefix `tests::slots::`).

| # | Finding | Change | Test | Left open |
|---|---|---|---|---|
| 1 | M1, deep chain | The walk is inside at most `MAX_DEPTH` = 4 096 directories at once. One found deeper is not entered: one `renameat2(RENAME_NOREPLACE)` moves it to `.stratum-wipe-hoisted-<n>` in the slot's root, where it is an entry like any other. Per-level state is 32 bytes, so 128 KiB at most | `e3b_29_m1_a_chain_deeper_than_the_limit_is_wiped_with_bounded_per_level_state`, `e3b_29_m1_a_walk_killed_at_any_move_or_removal_is_finished_by_the_rerun`, `e3b_29_m1_a_moved_directory_never_takes_a_name_that_exists` | The real 256 MiB limit is not exercised here; the cost of `..` on a real slot is unmeasured (§7) |
| 2 | L1, slot root metadata | Before `emptied`: every `user.*` attribute and POSIX ACL removed, owner-settable inode flags cleared, mode set to 0700, all three read back; anything left is blocked `root_metadata` at `.`. `check-slot` reports them; the reserve refuses | `e3b_29_l1_an_emptied_slots_root_carries_no_attributes_acl_or_odd_mode`, `e3b_29_l1_check_reports_what_the_root_carries_and_a_wipe_removes_it`, `e3b_29_l1_a_root_that_keeps_its_metadata_is_never_called_emptied`, `e3b_28_l1_reserve_refuses_a_slot_whose_root_carries_a_previous_owners_metadata` | Nothing missing from rustix: no feature flag is needed. Not tried on a real slot as 65532 |
| 3 | L2, daemon view at mount time | The review's stronger proposal, without a container per job: a check container runs before a job mounts a slot when the daemon's view has not been compared with the runner's present view | `e3b_28_l2_the_daemons_view_is_compared_again_before_the_first_mount_after_a_start` | A change in the daemon's mount namespace alone, with the runner's view exactly as it was, is not seen until the runner restarts (§3, L2) |
| 4 | L3, wipe report names the filesystem | The report carries `f_type` and `fsid`; the marker is deleted only if they are the filesystem the runner saw before the wipe and sees after it | `e3b_29_l3_a_wipe_report_names_the_filesystem_it_worked_on`, `e3b_29_l3_the_marker_is_deleted_only_when_the_wipe_names_the_slots_filesystem` | With `FakeSlotProbe` the comparison always agrees, so no end-to-end test exercises it (as for the check) |
| 5 | L4, quadratic listing | A directory is read as one stream, each entry removed as it is read. After a climb the parent's stream is resumed at the position of the directory just emptied. No list of names is kept | `e3b_29_l4_a_directory_is_read_on_from_where_the_walk_left_it` | Linear on ext4 as measured here (§3, L4). On a filesystem that does not honour a directory position the walk is still correct, and slower |
| 6 | L5, check mounts read-only | `read_only: role == SlotRole::Check` on the slot mount | `e3b_29_the_wipe_container_runs_as_65532_with_only_the_slot_and_report_mounted` (existing, now asserts it per role); `e3b_28_l2_…` asserts it beside a writing job | The fake engine does not enforce a read-only bind, so a check that wrote would not be caught end to end. `check-slot` opens the root with `O_PATH` and `O_RDONLY` only; reading attributes and flags needs no write access |
| 7 | I1, control characters | `render` escapes them (§1.4). The runner applies the same rule again to `path` and `reason` when it reads a report | `e3b_29_i1_control_characters_in_a_name_are_escaped`, `e3b_29_i1_what_the_runner_passes_on_is_printable_whatever_wrote_it`, `e3b_29_i1_a_blocked_entry_is_answered_in_printable_characters_only` | The wire crate's doc comment on `BlockedEntry.path` still describes only the UTF-8 escape (§5, item 3) |

Not in the brief: I2 (recovered inodes in the host's `lost+found`) is unchanged, as the review asks only for a runbook line.

---

## 3. Each finding, as built

### M1: the deep chain

**What bounds memory.** The walk kept one record per level. It still does, but the number of levels is capped. `Level` is `(u64, u64)` + `usize` + `u64`, 32 bytes; the vector holds at most 4 096, 128 KiB. The descriptor bound is unchanged: the slot's root, the directory being emptied, and one transient.

**The move.** When the walk is `MAX_DEPTH` deep and finds a directory that holds entries, it has already examined it by a no-follow `statx`, repaired its permissions through a verified descriptor, opened it and checked the opened descriptor for identity and mount. It then closes that descriptor and calls `renameat2(current, name, root, ".stratum-wipe-hoisted-<n>", RENAME_NOREPLACE)`.

| Requirement in the brief | How it is met |
|---|---|
| A name the walk generates | A fixed prefix and the walk's own counter |
| Cannot collide | `RENAME_NOREPLACE`: `EEXIST` makes the walk take the next number. The counter never goes back in a run, so names of that form planted by the previous owner cost one refused call each, in total |
| Never followed | A rename does not follow its final component. The moved directory is not entered at its new name; it is found when the root is read, and examined afresh like any entry (no-follow `statx`, `openat2` with `NO_SYMLINKS \| NO_XDEV \| BENEATH`, descriptor check). A link the previous owner left under such a name is unlinked, never followed (tested) |
| Inside the same verified filesystem | The target directory is the root descriptor the walk opened and checked. A rename cannot cross a mount: `EXDEV` is reported as blocked `mount_point` |
| A kill at any point is finished by the rerun | The move is one system call. Before it, the tree is as it was. After it, the root holds one more ordinary directory. The rerun needs no knowledge of the name |

Where `renameat2` is missing (`ENOSYS`, `EINVAL`), the target is examined and a plain `renameat` follows. Nothing else writes to the slot during a wipe, and a plain rename of a directory can at most replace an empty directory. Tested with a seam that hides `renameat2`.

**Why 4 096 and not 65 536.** Measured in this build container, on ext4, at depth 60 000:

| Call | Cost |
|---|---|
| `openat(dir, "..")` | 1 406 µs |
| `openat(dir, child)`, `statx`, `fstat` | 1 to 2 µs |
| `mkdir` + `rmdir` of a child | 19 µs |

The cost of `..` is proportional to depth here. The kernel's `..` lookup checks that the parent is still under the mount's root (`path_connected`), which is free when the mount's root is the filesystem's own root and a walk over every ancestor otherwise. This container's workspace is a subdirectory bind, so it walks. A real slot is a whole ext4 filesystem bound at its root, so the free path should apply; I could not mount one to confirm (§7).

The limit bounds that walk either way. With 65 536, a chain of 132 000 levels took 131 s here (102 s of it system time). With 4 096, a chain of 41 083 levels is wiped in about 5 s, in the test below. 4 096 is also above anything a path can name: `PATH_MAX` is 4 096 bytes and a level takes at least two, so an honest tree is never moved.

**Tests.**

- `e3b_29_m1_a_chain_deeper_than_the_limit_…`: at the shipped limit, a chain of 10 × 4 096 + 123 directories. Emptied; every entry counted once; exactly ten moves; `level_bytes_peak` (the capacity of the level vector times the size of a level, tracked by the walk itself) equals 4 096 × 32 and is at most 128 KiB. This counts per-level state, not descriptors. The descriptor bound has its own existing test, whose 10 000-deep chain now crosses the limit too.
- `e3b_29_m1_a_walk_killed_at_any_move_or_removal_…`: limit 3 through a seam, a tree deep and wide at the limit, with three names of the walk's own form planted in the root (a file, a directory holding a file, a link out of the slot). The walk is stopped at every stage it passes (each move and each removal), and the rerun empties the slot; the two runs' counts sum to the count of the same tree wiped with no limit. Run with `renameat2` and with the fallback.
- `e3b_29_m1_a_moved_directory_never_takes_a_name_that_exists`: the move itself, with names 0 to 3 taken by a file, an empty directory, a full directory and a link. The directory lands on name 4; all four are untouched; nothing went through the link.

### L1: the slot root's own inode

rustix 1.1.6 with the `fs` feature already enabled exposes `flistxattr`, `fremovexattr`, `ioctl_getflags` and `ioctl_setflags` as safe functions. **Nothing is missing and no feature flag is needed.**

In `finish`, after the last entry is gone and before `syncfs`:

1. List the root's attribute names; remove each that is `user.*` or `system.posix_acl_*`. Other namespaces (`security.`, `trusted.`) need a capability no job has and may be the host's own labels (SELinux), so they are neither removed nor counted.
2. Clear the inode flags an owner can set without a capability: `SYNC`, `DIRSYNC`, `NOATIME`, `NODUMP`, `NOCOW`, `COMPRESSED`, `NOTAIL`, `SECURE_REMOVAL`, `UNRM`, `TOPDIR`, `PROJECT_INHERIT` and case-folding (`0x4000_0000`, which rustix does not name). Immutable, append-only and journalled data need capabilities, and the flags the filesystem sets itself (indexed, extents) are not the owner's: all left alone.
3. `fchmod` to 0700. This comes after the attributes because removing an access ACL leaves the group bits it masked.
4. Read all three back. Anything left: blocked `.` with `root_metadata`. The cause of a failed removal goes to the container's standard error.

`check-slot` reports `root_attributes` and `root_flags` through the read-only descriptor it lists the root with. The reserve requires `root_is_clean()`: mode exactly 0700, `Some(0)` and `Some(0)`.

**Tests.** On this filesystem (ext4, user attributes and ACLs on) the tests set two `user.*` attributes, a default ACL written in the kernel's binary form, mode 03777, and a real `NOATIME` flag, and read them back gone after the wipe. Where a filesystem takes no user attributes, the two tests that need them return early with a message on standard error; that did not happen here. The "will not go" cases use seams (removal disabled; a flag the filesystem keeps reporting).

### L2: the daemon's view at mount time

Built as the review's stronger proposal. `SlotStore` keeps, per slot and in memory only, the runner's view (identity, size, mount ID) that the daemon's view was last shown to agree with. `create`, under the owner's turn and after the marker and filesystem checks, compares the present view with that record:

- **Same:** the job is created. No container.
- **Different, or no record** (the runner has started since): the slot is marked busy (`Activity::Check`), one check container runs, and its report must agree with the runner's view (`daemon_view_agrees`: ext4, same size, same identity). The runner's view is read again afterwards and must still be the one compared. Then the record is written.

A reserve writes the record too, so reserve followed by create runs one check container, not two.

`SlotFacts` gains `mount_id` for this: the mount ID changes whenever the slot is mounted again, including a remount of the same image, which identity and size would not show.

**Residual, stated plainly.** This catches every case in which the runner can see that something changed, and it re-establishes agreement at every runner start. It does not catch a change in the tenant daemon's mount namespace alone while the runner's view of the slot stays byte for byte the same (for example the daemon restarted with other propagation, the runner not). Closing that would need a check container per job, which the brief rules out. Operationally: after mounting or unmounting slots on the host, restart the runner as well as the tenant daemon. The data never reaches another owner in that case either, because the reserve after a wipe compares again.

**Costs to know about.** The check runs while the create holds its owner's turn, so an enforcement stop for that owner waits behind it, for at most `check_wait` (60 s; in practice the time to start one container). The controller's default client timeout is 10 s: if a check takes longer the create continues in its own task, the record is written, and the retry finds it.

### L3: the wipe names its filesystem

`wipe-slot` reads `f_type` and `fsid` from the root descriptor the walk opened and checked, and writes them in every report it makes once the root is open (emptied or blocked).

On `emptied` the runner probes the slot again and deletes the marker only if `wipe_view_agrees` holds for the facts read before the wipe and for the facts read now. `wipe_view_agrees` is stricter than the check's rule: where the runner sees an identity, a report naming another, or none, does not agree. Otherwise 500 `wipe_failed` and the marker stays, with `wipe_begun_at` set.

**The marker's own record.** The brief asks that the identity equal "the marker's and its own probe's". For a wipe aimed at an owner, the pre-wipe facts were already required to equal the marker's recorded identity (`facts.problem(recorded)`, unchanged), so equality with the probe is equality with the marker. For a `quarantined` wipe the marker's record is deliberately not compared: a slot may be quarantined precisely because its filesystem is no longer the one its marker recorded, and the plan says such a slot is wiped as it is. Requiring the marker's identity there would make those slots unwipeable. The test covers both: a quarantined wipe whose report names the marker's stale identity is refused, and one that names the slot's present identity succeeds.

### L4: linear listing

The batch of 256 names and its re-listing are gone. `Listing` owns one rustix `Dir` on the directory's own descriptor (so there is no extra `openat(".")` per listing either) and hands out one name at a time. Rules:

- Entries are removed while the stream is read. POSIX lets a stream skip or repeat entries that were added or removed, never ones left alone.
- So the end of a stream proves nothing. The directory is then read again from its beginning, and only a pass from the beginning that shows no entry proves it empty.
- On entering a directory the walk records where that directory's entry was in the parent's stream (`d_off` of the entry before it). After the climb it seeks the parent's fresh descriptor there, so the next name read is the directory just emptied. A position the filesystem will not seek to, or does not honour, costs time only: every entry is examined afresh wherever it is read, and the pass from the beginning still decides.
- The two guards against a listing that does not follow the directory are kept: a pass in which every name was already gone, and a directory that `rmdir` called non-empty and no reading shows an entry in, are both blocked `changed`.

Memory: one directory-entry buffer, whatever the directory holds. rustix stops growing it once it holds 1 024 entry headers of 24 bytes, so it stays in the tens of KiB.

**Measured** (CPU time of the walking thread, this container's ext4, a root of N directories each holding one file):

| N | As built | With the resume removed |
|---|---|---|
| 10 000 | 97 µs per directory | 107 µs |
| 20 000 | 99 µs | 126 µs |
| 40 000 | 105 µs | 150 µs |
| 80 000 | 107 µs | 189 µs |

Flat as built; growing with width without the resume.

**Test.** `e3b_29_l4_…` counts readings begun at a directory's beginning. For 500 and 4 000 directories it is exactly two per directory entered, plus two for the root; reading the root again for each directory would be three per directory. A directory of 5 000 files is begun twice, not once per buffer.

### L5 and I1

As in §1.3 and §1.4. I1 is done in two places and nowhere else is needed:

- `wipe::walk::render` is the one place a tenant's file name becomes text. It feeds the report's `blocked[].path` and the wipe container's standard error.
- `slots::ops`, where the runner turns a blocked report into `SlotRefusal.blocked`: `printable` is applied to `path` and `reason`, so the answer is printable whatever wrote the report file. It leaves what `render` wrote exactly as it is.

No other report or API member carries an entry name: a check report holds counts and numbers only, and the runner logs neither path nor reason.

---

## 4. How "test first" went

- **Seen failing before the fix**, on the unchanged code: `e3b_29_l1_an_emptied_slots_root_…` (three attributes left), `e3b_29_i1_control_characters_…` (a raw ESC in the result), and the per-role read-only assertion of L5.
- **Shown by mutation instead**, because the tests need seams or members that did not exist: in a scratch copy of the tree outside the repository, since deleted, each fix was removed in turn and its test run. M1 (no depth limit), L3 (identity not compared), L2 (no comparison before a mount), L1's reserve check and I1's second pass each made their test fail.
- **One test did not catch its mutation.** My first L4 test counted entries handed to the walk and passed with the resume removed: a reading from the beginning hands over only live entries, and the cost is in what the kernel passes over to reach them. I replaced it with the count of readings begun at a beginning, which fails under that mutation (1 502 against 1 002).

---

## 5. Needed from others

1. **Owner of `crates/stratum-e2e/tests/e2e/support/work.rs`:** in `e3b_29_the_fake_engine_runs_the_real_wipe_and_check_on_a_temporary_slot`, the assertion "emptied by the rerun" compares the whole report with `{"mode":"wipe","version":1,"outcome":"emptied","entries_removed":3,"blocked":[]}`. The report now also has `f_type` and `fsid`. Compare the members, or add the two. Run alone, the test fails at that line and nowhere else. Its `run_slot_container` also builds the check container's body with `"ReadOnly": false`; that is the test's own body and still works, but it no longer matches what the runner sends.
2. **The two end-to-end engineers:** §1.6. I ran `cargo test -p stratum-e2e --test e2e -- step3b3` once against these changes: 17 passed, 0 failed.
3. **Owner of `stratum-work-wire`:** the doc comment on `BlockedEntry.path` says only "bytes that are not UTF-8 are written `\xNN`". It should now say what §1.4 says. `reasons::ROOT_METADATA` is new; the runner passes reasons through, so nothing needs changing unless a consumer keeps its own list.
4. **Owner of `stratum-node-cli`:** `sanitize` now receives paths that hold no control character. If it escapes backslashes itself, a path would be escaped twice.
5. **The lead:** the plan's §3.5.4, §3.5.6 and §5.2 and the contract do not yet say what this changes: the report's added members, the check's read-only mount, the eighth blocked reason, the depth limit and the moved names, the listing by stream, and the check container before a first mount.
6. **Operator's runbook:** after mounting or unmounting slots on the host, restart the runner as well as the tenant daemon (L2's residual).

---

## 6. Checks run

Shared checkout, the briefed `CARGO_TARGET_DIR`, after the last edit.

| Check | `stratum-runner` | `stratum-runner --features fake` | `stratum-fake-docker` |
|---|---|---|---|
| `cargo fmt -p stratum-runner -p stratum-fake-docker -- --check` | exit 0 | — | exit 0 |
| `cargo clippy --all-targets --locked -- -D warnings` | exit 0 | exit 0 | exit 0 |
| `cargo test --locked --no-fail-fast` | 148 passed, 0 failed, 1 ignored | 148 passed, 0 failed, 1 ignored | 33 passed, 0 failed |
| `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked` | generated, no warning | — | generated, no warning |

- `stratum-runner`: library 126 (was 112; 14 new, named for the findings), `boundary` 1, `fake_docker` 6, `normalise_profile` 2, `socket_mode` 2, doctests 11 (was 7). The one ignored test is the real nested mount, as before.
- `stratum-fake-docker`: 13 unit, 20 in `tests/engine.rs`. Unchanged.
- `cargo build -p stratum-runner --features fake --bin stratum-runner-fake-slots --locked` finishes.
- I formatted with `cargo fmt -p stratum-runner -p stratum-fake-docker`, which touched only files of those two crates.
- Beyond the brief, to see the effect on others: the e2e support tests (10 of 11 pass; the eleventh is §5, item 1) and the `step3b3` tests (17 pass). On the first run the eleventh timed out at 30 s while the machine was building inside two tests at once; run alone it takes 3 s and fails only at the assertion.

---

## 7. Not verified, and why

- **The wipe under its real 256 MiB limit.** No test here runs it in a cgroup, and an address-space limit would not be a sound substitute: the allocator's arena for the test thread is reserved before any limit could be set, so growth of a few MiB inside it would not be refused. What is shown is the direct count of per-level bytes. The host trial should wipe a chain deeper than 4 096 in the real container.
- **The cost of `..` on a real slot.** Expected constant, because the slot's bind is of a filesystem's root. Measured only where it is not (this container). The host trial should time a deep chain: if `..` is proportional to depth there too, the limit of 4 096 already bounds it at roughly 0.1 ms a level.
- **`renameat2`, `flistxattr`, `fremovexattr` and `FS_IOC_GETFLAGS` / `SETFLAGS` as 65532 under the tenant daemon's seccomp profile and user namespace.** Docker's default profile allows all of them. If one were refused: the move falls back to `rename` only on `ENOSYS` or `EINVAL`; an attribute or flag that cannot be read is treated as not clean, so the wipe would block with `root_metadata` rather than call the slot emptied. That fails closed, and would make slots unwipeable on such a host.
- **A real ACL through `setfacl`.** The tests write the default ACL's binary form with `setxattr`. An access ACL with named entries was not set; it is removed by the same name rule.
- **A filesystem that does not honour a directory position.** Reasoned (§3, L4), not run: every test here ran on ext4.
- **The daemon-view and wipe-view comparisons end to end.** `FakeSlotProbe` always agrees. The in-crate tests use a probe that really compares.

## 8. Plan questions (the reading taken)

1. **Depth limit 4 096 rather than the review's 65 536** (§3, M1).
2. **Root leftovers answer `not_empty`**, not a new field (§1.2).
3. **`quarantined` wipes do not compare the marker's recorded identity** (§3, L3).
4. **The backslash is escaped** (§1.4).
5. **Inode flags are cleaned as well as attributes.** The brief's item 2 lists attributes, ACLs and the mode; the review's L1 also names flags. Both are done.
6. **A check report that does not state the new members is not clean.** Both ends are the runner's own image, so a silent report means an older image, which also cannot have cleaned a root.

## 9. Process

- No advisor review was held: no advisor tool was available in this session. The orderings most worth a second reading are the create-time check under the owner's turn (`confirm_daemon_view`) and the end-of-stream rules in `Walk::empty`.
- No team message tool was available either; this file and my final reply are the report.
- Nothing was committed, staged or stashed; no branch or worktree was made; Docker was not run. The scratch copy and its build directory were deleted.
