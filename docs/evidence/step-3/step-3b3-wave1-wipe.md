# Step 3b-3 wave 1, engineer W: the wipe walk, the fake engine, the e2e support

Date: 2026-12-05. Plan: [`step-3b3-plan.md`](step-3b3-plan.md) §5 with §11's A1, A2 and A3, §3.8, and row W of §6.2. Signatures as wave 0 fixed them: [`step-3b3-wave0-types.md`](step-3b3-wave0-types.md) §1.4.

Status in one paragraph. `wipe-slot` and `check-slot` are built behind the wave 0 signatures, the fake engine runs them as one-off containers, and the e2e support starts a stack with slots. Format, clippy, tests and documentation are clean for `stratum-runner` (with and without `fake`) and `stratum-fake-docker`; `stratum-e2e` checks and lints clean and its support tests pass, including one where A's `reserve` runs this `check-slot` through the fake engine. Four things to read before the rest: one formatter run of mine rewrote a file of A's (§6, item 1); the walk departs from the purge model in how it lists (§5, question 2); the two job binaries do not accept the flag the fake now appends for a mounted slot (§6, item 2); and the real-mount test cannot run here (§7).

---

## 1. What other crates see

### 1.1 `stratum_runner::wipe`

The wave 0 signatures are unchanged: `wipe_main(&SlotArgs) -> ExitCode`, `check_main(&SlotArgs) -> ExitCode`, `CheckReport`, `WipeReport`, `Report`, `ReportError`, `SlotArgs`, `REPORT_VERSION`, `REPORT_MAX_BYTES`, `EXIT_NO_REPORT`. Added, all additive:

```rust
pub const EXIT_STOPPED: u8 = 137;                              // a wipe stopped by STOP_AFTER_ENV; no report
pub const STOP_AFTER_ENV: &str = "STRATUM_WIPE_STOP_AFTER";   // read only in a build with `fake`
pub mod reasons { /* the six of wave 0, and: */ pub const IO_ERROR: &str = "io_error"; }
pub fn filesystem_id<Fd: AsFd>(fd: Fd) -> Option<String>;      // CheckReport.fsid: fstatvfs, written by slots::fsid_hex
```

Behaviour A's service can rely on:

| Run | Exit | Report file |
|---|---|---|
| `wipe-slot`, slot emptied and `syncfs` done | 0 | `{"mode":"wipe","version":1,"outcome":"emptied","entries_removed":n,"blocked":[]}` |
| `wipe-slot`, stopped at an entry | 0 | `outcome: "blocked"`, exactly one entry in `blocked`, `entries_removed` what this run removed before it |
| `wipe-slot`, report file missing or a symbolic link | 2 | untouched; **nothing in the slot is touched** (the file is opened before anything is deleted) |
| `wipe-slot` in a `fake` build with `STRATUM_WIPE_STOP_AFTER=n`, once n entries are gone (at once for 0) | 137 | empty, as the runner made it |
| the same variable in a build without `fake` | as if unset | — |
| the variable set to something that is not a number, `fake` build | 2 | empty; nothing touched |
| `check-slot` | 0 | `{"mode":"check","version":1,"entries":n,"root_uid":…,"root_mode":…,"f_type":…,"total_bytes":…,"avail_bytes":…,"fsid":"<16 hex>"}` |
| `check-slot`, root cannot be listed | 0 | the same with `"entries":null` |
| `check-slot`, root is not a directory or cannot be examined, or no report file | 2 | untouched |

- **The report file must exist.** Neither subcommand creates it; it is opened write-only with `O_TRUNC | O_NOFOLLOW`.
- **`blocked[0].path`** is relative to the slot's root, `.` for the root itself, bytes that are not UTF-8 written `\xNN`, at most 1024 bytes and never cut inside a character or an escape.
- **`blocked[0].reason`** is one of seven fixed names:

| Reason | When |
|---|---|
| `mount_point` | The entry's mount ID or device differs from the root's, by name or once opened; or `openat2` answered `EXDEV` |
| `mount_id_unavailable` | The kernel gave no mount ID for the root (path `.`, nothing deleted) or for an entry |
| `not_owned` | A directory of another user that holds entries; or the root is not this user's (path `.`) |
| `changed` | An opened directory is not the one examined; a climb through `..` reached another directory; `rmdir` said a directory held entries and a listing shows none; or the root is not a directory (path `.`) |
| `repair_unavailable` | A directory's mode needed repair and `/proc/self/fd/<n>` could not change it |
| `sync_failed` | Everything was removed and `syncfs` failed (path `.`) |
| `io_error` (new) | Any other failed call on the entry. The cause goes to the container's standard error only |

- **`entries` in a check report** excludes a root-level `lost+found` directory of another user; the wipe leaves that entry and does not count it. A `lost+found` of the slot's own user, or one deeper down, is an entry like any other.
- **`total_bytes`, `avail_bytes`, `fsid`** are computed as A's probe computes them (`f_blocks` and `f_bavail` times the fragment size, falling back to the block size; identity through `slots::fsid_hex`), so `daemon_view_agrees` compares like with like.
- A wipe leaves the root's mode `0700`.

### 1.2 `stratum-fake-docker`

- **Arguments appended to a container's process**, in this fixed order whatever the order of the mounts: `--lease-dir <source>` for a bind at `/run/stratum`, `--workspace-dir <source>` for a bind at `/workspace`, `--report <source>` for a bind at `/run/stratum-wipe/report.json`. They follow the image's `arg=` values or the create's `Cmd`.
- **A bind source may be a regular file.** It must exist at create and at start, as a directory must; a missing one is 400 and is not created.
- **`POST /_fake/v1/inject-env`**, body `{"name_contains": str, "env": ["NAME=value", …]}` (unknown members refused), answers `{"waiting": n}`. The entries are added to the environment of the next create whose name contains the string, once, oldest injection first. They reach the process and win over the create's own entry of the same name. They are **not** in `inspect`'s `Config.Env` nor in the recorded request, so the runner sees the container it asked for. 400 for an empty `name_contains`, an empty `env`, or an entry without a name.
- **`GET /_fake/v1/containers`** gains `workspace_dir`, `report` and `injected_env` per container.

### 1.3 e2e support (`support/work.rs`, `support/binaries.rs`)

```rust
// binaries.rs
pub(crate) fn fake_slots_runner() -> &'static PathBuf;   // cargo build -p stratum-runner --features fake --bin stratum-runner-fake-slots, on first use

// work.rs
pub(crate) const WIPE_IMAGE: &str = "wipe";               // its ID is image_id(WIPE_IMAGE)
pub(crate) const SLOT_TOTAL_BYTES: u64 = 1_182_793_728;
pub(crate) const SLOT_USABLE_BYTES: u64 = 1_077_936_128;  // just over 1 GiB
impl JobImage { pub(crate) fn wipe() -> Self; }           // JobBinary::FakeSlotsRunner
impl FakeDocker { pub(crate) fn inject_env(&self, name_contains: &str, env: &[&str]); }

pub(crate) struct Workspace { /* a temporary directory of its own */ }
impl Workspace {
    pub(crate) fn new(slots: &[&str]) -> Self;            // each slot empty, unmarked, healthy
    pub(crate) fn healthy_facts(slot: &str) -> Value;
    pub(crate) fn slots(&self) -> &[String];
    pub(crate) fn root(&self) -> PathBuf;                 // --workspace-root and --workspace-source
    pub(crate) fn slot_dir(&self, slot: &str) -> PathBuf;
    pub(crate) fn marker_path(&self, slot: &str) -> PathBuf;
    pub(crate) fn marker(&self, slot: &str) -> Option<Value>;
    pub(crate) fn facts_dir(&self) -> PathBuf;            // --fake-slot-facts
    pub(crate) fn facts(&self, slot: &str) -> Value;
    pub(crate) fn set_facts(&self, slot: &str, facts: &Value);          // replaced by rename
    pub(crate) fn set_fact(&self, slot: &str, member: &str, value: Value);
}
impl WorkStack {
    pub(crate) fn fresh_with_slots(images: Vec<JobImage>, slots: &[&str], sets: &[&str], initial_clock: Option<&str>) -> Self;
    pub(crate) fn on_restored_with_workspace(node_dirs: Dirs, admin_key: PathBuf, images: Vec<JobImage>,
                                             initial_clock: Option<&str>, workspace: Workspace) -> Self;
    pub(crate) fn workspace(&self) -> &Workspace;
    pub(crate) fn take_workspace(&mut self) -> Workspace;  // after stop_all
}
pub(crate) fn slots_runner_command(dirs: &WorkDirs, docker_socket: &Path, node: &str, workspace: &Workspace) -> Command;
```

For wave 2:

- A stack with slots adds the wipe image to the engine's images itself, and starts `stratum-runner-fake-slots serve` with `--slots=…`, `--workspace-root` and `--workspace-source` (the same path: the fake engine resolves bind sources on this filesystem), `--wipe-image` and `--fake-slot-facts`. `restart(Part::Runner)` starts the same binary again.
- **Pass `limits.workspace_bytes_per_tenant=1073741824` in `sets`**, or no fake slot is large enough for the 10 GiB default.
- Unmount a slot with `set_fact(slot, "mount_point", json!(false))`; resize with `"total_bytes"`. The runner reads the file at every request.
- The wipe kill point: `stack.fake.inject_env("-wipe-", &["STRATUM_WIPE_STOP_AFTER=2"])` before the wipe request. The next wipe container exits 137 with no report; the one after it is not injected.
- The slot directories and markers are real files and the wipe and check are the real code. The facts are whatever the file says: nothing is a mount, and the containers run as the test's user, not 65532.
- `on_restored_with_workspace` carries `#[expect(dead_code)]` until `step3b3_restore.rs` calls it; the attribute then fails the build and is to be deleted.

---

## 2. Expectations and their tests

### 2.1 E3b.29, the walk: `crates/stratum-runner/src/wipe/walk/tests.rs`

The names in the plan's §7, row W:

| Plan's name | What it shows |
|---|---|
| `e3b_29_a_symbolic_link_is_removed_and_its_target_kept` | Links to a file, to a directory, upwards and to nowhere, at the root and nested, and a socket: all removed through `wipe_main`, each counted once; the file and the directory outside the slot are intact; the root ends `0700` |
| `e3b_29_a_directory_made_unreadable_by_its_owner_is_repaired_and_removed` | Directories `0000` (with a `0000` subdirectory), `0100` and `0300`, a `0000` file, and the root itself at `0500`: all ten entries removed. Skipped with a message as root |
| `e3b_29_a_nested_mount_is_not_crossed_and_is_named` | Through the seam: the report names `a/b/mounted` as `mount_point`, nothing in or beneath it is touched, its ancestors stay |
| `e3b_29_proc_is_refused_as_a_mount_point` | On the real `/proc`, read-only: examined by name it is refused as `mount_point`; opened, `openat2` answers `EXDEV`, and with `openat2` hidden the opened descriptor's mount ID shows the mount. `/` is never walked |
| `e3b_29_without_mount_ids_nothing_is_deleted` | Blocked `.` `mount_id_unavailable`, 0 removed, every entry and the link still there |
| `e3b_29_another_owners_lost_and_found_is_kept_and_not_counted` | Kept with its content, not counted by the wipe nor by the check; a nested directory of that name is removed; an owned root-level one is counted and removed |
| `e3b_29_the_wipe_can_be_run_again_after_a_stop_at_each_stage` | Stopped at `Opened`, after each of the nine removals, and at `Emptied`: the rerun empties the slot, the two runs' counts sum to nine, the link's target survives |
| `e3b_29_a_deep_tree_is_removed_with_a_fixed_number_of_descriptors` | A 10 000-deep chain, in a child process whose descriptor limit is 8 above what it held: emptied, and at most 2 more descriptors open after any removal |
| `e3b_29_check_reports_emptiness_and_the_filesystem` | Empty and planted counts; owner, mode, type, size and identity against `statfs`; nothing removed and no mode repaired; a file gives no report; a `0000` root gives `entries: null` and stays `0000` |

Beyond the table, for §11 and the entry points:

| Test | What it shows |
|---|---|
| `e3b_29_without_proc_self_fd_an_unreadable_directory_is_not_repaired_by_name` | A1: blocked `repair_unavailable`; the mode is unchanged and nothing inside is removed |
| `e3b_29_an_unreadable_root_is_repaired_only_through_its_descriptor` | A1 for the root: the same, path `.` |
| `e3b_29_a_mount_seen_only_once_the_directory_is_open_is_not_crossed` | A2: a directory that looks ordinary by name and shows another mount once opened is refused, with `openat2` and with the fallback |
| `e3b_29_an_unknown_mount_id_is_not_the_same_mount` | Same ID is the same mount; an unknown ID is not; another ID on one device (a bind mount) is another mount |
| `e3b_29_a_failed_sync_is_reported_and_the_slot_is_not_called_emptied` | A3: blocked `.` `sync_failed` |
| `e3b_29_a_stopped_wipe_writes_no_report_and_the_rerun_reports_emptied` | Every stop point through the entry point: exit 137, empty report file, then a rerun reporting what it removed itself |
| `e3b_29_the_stop_variable_is_honoured_only_in_a_fake_build` | In a child process with the variable set: 137 in a `fake` build, a full wipe in the shipped build |
| `e3b_29_a_directory_of_another_owner_blocks_the_wipe_unless_it_is_empty` | An empty one is removed; one holding entries is named `not_owned` and untouched |
| `e3b_29_a_directory_larger_than_a_batch_is_removed_in_batches` | 529 files in one directory and 259 directories each holding a file: every entry removed once |
| `e3b_29_a_path_is_shown_with_escapes_and_cut_at_1024_bytes` | Escapes, the cut, and a report with such a path that still parses |
| `e3b_29_without_a_report_file_the_subcommands_touch_nothing` | No file, or a link at its name: exit 2 from both, the link's target unwritten, the slot untouched |
| `e3b_29_a_slot_that_is_not_this_users_directory_is_refused_whole` | A file, a link to the slot, another user's root, a missing path: each blocked at `.`, nothing removed |
| `e3b_29_a_real_nested_mount_is_not_crossed` | **Ignored** (§7) |

The three report tests of wave 0 in `wipe/mod.rs` are kept. `e3b_29_until_the_walk_lands_…` is deleted, as wave 0 asked.

### 2.2 The fake engine (§3.8)

| Where | Test |
|---|---|
| `tests/engine.rs` | `e3b_29_a_slot_and_a_report_bind_are_passed_to_the_process_after_the_lease_dir`: a one-off container gets `wipe-slot --workspace-dir … --report …`; a job with a read-only slot gets `--lease-dir` first; `inspect` shows both binds; the recorded create holds them as sent (E3b.13's "the fake records the slot bind") |
| `tests/engine.rs` | `e3b_29_a_bind_source_that_is_a_file_is_accepted_and_a_missing_one_refused`: missing is 400 and not created; present is accepted; gone before the start is 400 |
| `tests/engine.rs` | `e3b_29_injected_environment_reaches_only_the_next_create_whose_name_contains_the_string`: skipped by a check container, used by the next wipe container, absent from `inspect` and from the record, used once; five malformed bodies are 400 |
| `src/engine.rs` | `e3b_29_bind_sources_become_arguments_in_a_fixed_order`, `e3b_29_an_injection_that_could_never_apply_is_refused`, `e3b_29_injected_environment_follows_the_creates_own_and_wins` |

### 2.3 The e2e support (`support/work.rs`, `mod tests`)

| Test | What it shows |
|---|---|
| `e3b_29_the_fake_engine_runs_the_real_wipe_and_check_on_a_temporary_slot` | Containers named, labelled and mounted as the runner's, at the wire crate's `WORKSPACE_TARGET` and `WIPE_REPORT_TARGET` (so it fails if the fake's copies of those two texts drift). Check counts 0 then 4; an injected stop gives exit 137, no report and two of five entries gone; the rerun reports `emptied` with 3; the link's target and the other slot are untouched |
| `e3b_28_a_workspace_holds_the_slots_markers_and_facts_the_runner_is_started_on` | `markers/` and slots `0700`, the facts' members, an identity per slot, `set_fact`, a marker read back |
| `e3b_28_the_fake_slots_runner_lists_a_workspaces_slots_from_its_facts_files` | A's `serve` on a workspace: two healthy slots; an edited facts file shows `not_mounted` at the next request |
| `e3b_28_a_reserve_runs_the_real_check_through_the_fake_engine` | A's `reserve`: the check container is created from the wipe image with `Cmd ["check-slot"]`, the marker names the owner and generation; a slot holding a file is `workspace_mismatch`, field `not_empty`, with no marker |
| `e3b_28_a_work_stack_with_slots_runs_the_fake_slots_runner_on_its_workspace` | The whole stack: the node's runner lists the slots and the wipe image, makes `markers/reports/`, comes back after a restart, and the workspace outlives the stopped stack |

---

## 3. Checks run

All on the shared checkout, with a private `CARGO_TARGET_DIR`, after the last edit.

| Check | `stratum-runner` | `stratum-runner --features fake` | `stratum-fake-docker` | `stratum-e2e` |
|---|---|---|---|---|
| format (`--check`) | clean | — | clean | clean for my two files (`rustfmt --check`) |
| `cargo clippy --all-targets --locked -- -D warnings` | exit 0 | exit 0 | exit 0 | exit 0 |
| `cargo test --locked --no-fail-fast` | 130 passed, 0 failed, 1 ignored | 130 passed, 0 failed, 1 ignored | 33 passed, 0 failed | see below |
| `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked` | no warnings | — | no warnings | — |

- `stratum-runner`: library 112 (24 of them in `wipe`, and the 1 ignored), `boundary` 1, `fake_docker` 6, `normalise_profile` 2, `socket_mode` 2, doctests 7. The library count includes A's tests as they stood.
- `stratum-fake-docker`: 13 unit (3 new), 20 in `tests/engine.rs` (3 new).
- `stratum-e2e`: `cargo check --all-targets --locked` finishes. Beyond the brief, I ran the support tests only, with the pod server variable set: `cargo test -p stratum-e2e --test e2e -- support::work::tests`, 11 passed, 0 failed (5 new, 6 existing). **The rest of the e2e suite was not run.**
- `cargo build -p stratum-runner --features fake --bin stratum-runner-fake-slots --locked` finishes. No `Cargo.toml` and no `Cargo.lock` change; no new dependency; no `unsafe`.
- `openat2` is usable in this container: the `/proc` test sees `EXDEV` from it.

---

## 4. How the walk works, briefly

1. The report file is opened. Then the root: a no-follow `statx` must show a directory of this user with a mount ID; an `O_PATH` handle on it must be the same directory; its mode is repaired through the handle if needed; it is opened for reading **through the handle**, and the opened descriptor must be the same directory on the same mount.
2. In the directory being emptied, at most 256 names are listed, and each is examined by a no-follow `statx`: gone; on another mount (blocked); the root's foreign `lost+found` (kept); not a directory (`unlinkat`); a directory (`unlinkat` with `AT_REMOVEDIR`, which removes an empty one whoever owns it).
3. A directory of this user that holds entries is repaired if its mode lacks `0700` (handle, check, `/proc/self/fd/<n>`, check the mode took), opened with `openat2` (`NO_SYMLINKS | NO_XDEV | BENEATH`, falling back on `ENOSYS` or `EPERM`), and its descriptor checked for identity and mount. The walk descends, dropping the rest of the batch.
4. When a listing is empty the walk opens `..`, checks it is the parent by device and inode and on the root's mount, and lists the parent again; the directory it came from is now empty and step 2 removes it.
5. At the end: `fchmod(root, 0700)`, `syncfs`, then the `emptied` report.

Open at any moment: the report file, the root, the current directory, and one of a listing, a `..` descriptor or a repair handle.

---

## 5. Plan questions

Each is the reading taken, with the reason.

1. **The brief cites "§3.10"; the plan ends at §3.9.** Read as §3.8 (the fake engine) and row W of §6.2 (the e2e `WorkStack` with a workspace root, fake slot facts and the fake-slots runner).
2. **The walk does not hold a directory's names, which the purge model does.** Purge lists a whole directory, and keeps one such list per level. The wipe runs under 256 MiB on a tree its owner chose: a 10 GiB ext4 slot has about 655 000 inodes, and one directory of long names is roughly 190 MiB of names, more for any larger slot. The wipe would be killed before deleting anything, on every rerun, and only host root could then free the slot. So it lists 256 names at a time and keeps per level only the device, inode and a path offset (about 32 bytes). The model's invariants are kept: descriptor-relative, no-follow, mount IDs, `..` checked by device and inode, a fixed number of descriptors. The cost is one extra listing of the parent per directory that held entries. Two guards stop the loop this could otherwise become: a directory that `rmdir` called non-empty and that lists empty, and a batch whose every name was already gone, are both blocked `changed`. **This is new code that the Step 3a review did not see; it deserves the reviewer's attention in wave 4.**
3. **An empty directory is removed without being opened, whoever owns it.** The plan does this for another user's directory only. Doing it for every directory is what makes question 2 work, and it removes less, not more: `rmdir` cannot remove anything that holds an entry. The mount check comes first.
4. **`io_error` is a seventh reason.** The plan's six do not cover a failed `unlinkat` or a read error. Without it such a run could only exit without a report, which the runner answers as 500 `wipe_failed` naming nothing. With it the administrator gets 409 `workspace_wipe_incomplete` and the entry.
5. **A root that is wrong is reported, not a missing report.** Not this user's: `not_owned`. Not a directory, or a link: `changed`. Cannot be examined: `io_error`. All at path `.`, nothing removed. The contract is "exit 2 only when no report could be written", and one can be.
6. **The root is opened through its checked handle** (`openat(handle, ".")`), not by name a second time. A1 asks for the handle for the repair; using it for the open too means the directory read is the one checked, with no second lookup.
7. **A2 is also applied to the directory reached through `..`.** The amendment says "after any open of a directory"; a climb is one.
8. **After the repair the mode is read back through the handle.** If `/proc/self/fd` were not the real one, the `chmod` could succeed on something else; the read-back makes that `repair_unavailable`.
9. **`STRATUM_WIPE_STOP_AFTER=0` stops before the first removal**, and a value that is not a number exits 2 touching nothing, so a mistyped test never runs a whole wipe by accident.
10. **Injected environment is kept apart from the create** (§1.2). The plan says "adds environment entries to the next create". Putting them in `Config.Env` would show the runner a container it did not ask for.
11. **`wipe-slot` does not refuse to run as root.** The one-off profile makes it 65532, and the ownership check limits it to a root directory of its own user. A refusal for UID 0 in `wipe_main` would be a cheap further guard against the subcommand being run by hand somewhere else. Not added, because the plan does not ask for it: the lead's call.
12. **A blocked path is a tenant's file name, by design in three places**: the report file, the 409 answer's `errors`, and (for `io_error` only) the wipe container's standard error, which the fake engine keeps in its state directory. Risk 10's canary search must therefore cover the audit records, not every log, or a test with a blocked wipe will find its own canary.

---

## 6. Needed from others

1. **A, and the lead: I reformatted one of A's files.** I ran `cargo fmt -p stratum-runner` once, which formats the whole crate, not only `wipe/`. It rewrote `crates/stratum-runner/src/tests/validate.rs`, which A had edited and not yet formatted. The change is formatting only. I did not try to undo it, since that would have been a second edit of a file that is not mine. Every later format of mine named my own files. If A's editor reported that file as changed on disk at about that time, this was the cause.
2. **Whoever owns `crates/stratum-report` (no wave 1 row): the job binaries must accept `--workspace-dir <path>`.** The fake now appends it to any container with a bind at `/workspace`, as §3.8 says. `stratum-report` and `stratum-probe` take `--lease-dir` only, so a job with a slot would exit on the unknown flag. Wave 2's "mount a slot into a job" needs this first, plus a probe subcommand that writes into the slot.
3. **A:** `wipe::filesystem_id` calls `slots::fsid_hex(u64)`, so the identity's text has one definition. If that function's signature changes the crate stops compiling, which is the intent. Wave 0's note that `f_fsid.val` is public was wrong for rustix 1.1.6; `fstatvfs`, which A also found, is the safe route.
4. **A:** `reasons::IO_ERROR` is new; the service passes reasons through, so nothing should need changing. If the service has its own list of reasons, add it.
5. **Wave 2:** §1.3. Delete the `#[expect(dead_code)]` on `on_restored_with_workspace` with its first caller.
6. **The lead:** the plan's §3.8 and §5.2 and the contract do not yet say what §5 here changes (the seventh reason, the batch listing, `rmdir` first).

---

## 7. Unfinished, and what was not verified

- **The real nested mount.** `e3b_29_a_real_nested_mount_is_not_crossed` is `#[ignore]`: it needs `unshare -rm`, which this container refuses. Run here with `--ignored` it fails with "this host does not allow `unshare -rm`", as intended, so it cannot pass without making a mount. It has therefore **never passed anywhere**; the script inside it is untested. The refusal logic is covered by the seam tests and by the real `/proc`. The first real check is the host trial's step 9.
- **`openat2`'s `EXDEV` inside a slot, and a directory swapped for a link between `statx` and open** (`ELOOP`, `ENOTDIR`), are not exercised: the first needs a real mount, the second a race.
- **`syncfs` on a real slot** ran in every passing test, on the temporary filesystem. Its failure path is exercised only through the seam.
- **`on_restored_with_workspace` has no test**: it needs a backup and a restore, which are wave 2's scenario.
- **The e2e suite beyond the support tests was not run** (§3).
- **The advisor consultation** the workspace notes ask for before declaring done was not held: no advisor tool was available in this session.
- Nothing was committed, staged or stashed; no branch or worktree was made.
