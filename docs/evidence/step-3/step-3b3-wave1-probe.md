# Step 3b-3 wave 1, engineer P: the report application and the probe

Date: 2026-12-05. Plan: [`step-3b3-plan.md`](step-3b3-plan.md) §2, §3.8 and §8. The flag this answers is item 2 of §6 in [`step-3b3-wave1-wipe.md`](step-3b3-wave1-wipe.md).

Status in one paragraph. Both job binaries accept the `--workspace-dir` the fake engine appends, and the probe has seven workspace probes, each a subcommand, a plan step and a library function. Format, clippy, tests (43 passed, 0 failed, 0 ignored) and documentation are clean for `stratum-report`. Three things to read before the rest: the refusals the host trial looks for (`EROFS`, a slot-sized `ENOSPC`, `noexec`) cannot be produced here and are covered only by stand-ins (§6); `--help` and `--version` now exit 0 in both binaries, where they exited 64 (§4, question 1); and `probe.json` still asks for no workspace, so a job with a slot needs another manifest (§5, item 1).

---

## 1. What other crates see

### 1.1 The flag

- **Both binaries accept `--workspace-dir <dir>`**, default `/workspace` (the wire crate's `WORKSPACE_TARGET`).
- `stratum-report` accepts it and does nothing with it.
- In `stratum-probe` it is global: it is accepted before or after the subcommand, so `<image arguments> --lease-dir <dir> --workspace-dir <dir>` parses whatever the image's arguments are, including none (plan mode).
- **In a plan, a `workspace-*` step acts on the process's directory**, the one the engine appended. A step that carries its own `--workspace-dir` acts there instead.

### 1.2 The probes

No workspace probe uses the lease socket. Each prints one JSON line with `"probe": "<name>"` and `"dir"`, and exits 0 whether or not the filesystem refused it: the refusal is the outcome.

| Subcommand and plan step | Flags | Members of the outcome |
|---|---|---|
| `workspace-stat` | | `exists`, `error`, `uid` and `gid` (the probe's own), `root {is_dir, uid, gid, mode, mode_octal}`, `entries`, `entries_error`, `filesystem {total_bytes, free_bytes, available_bytes, block_size, fragment_size, files, files_free, name_max, fsid, read_only, noexec, nosuid, nodev, error}`, `mount {mount_point, fstype, source, options[], super_options[], read_only, noexec, nosuid, nodev, line}`. A missing directory gives `exists: false` and none of `root`, `filesystem`, `mount` |
| `workspace-write` | `--name` (default `stratum-probe.txt`), `--body` (default `stratum-probe`) | `name`, `written`, `bytes`, `error` |
| `workspace-read` | `--name` (same default) | `name`, `read`, `error`; on success `bytes`, `sha256`, `body` (first 4,096 bytes), `truncated` |
| `workspace-list` | | `error`; on success `names[]` (sorted, at most 1,000), `entries` (all of them), `truncated` |
| `workspace-fill` | `--limit <bytes>`, `--keep` | `file`, `limit`, `written`, `stopped` (`"refused"` or `"limit"`), `error`, `sync_error`, `kept`, `remove_error` |
| `workspace-plant` | | `root` (`"planted"`), `entries`, `made[] {path, kind, error, …}`, `error` |
| `workspace-exec` | | `file`, `ran`, `stage` (`null`, `"copy"`, `"chmod"`, `"run"`; `"current_exe"` from the binary), `error`, `removed`, `remove_error`; when it ran `exit_code`, `stdout` |

- **An error is always `{"message", "kind", "os_error", "errno"}`** or `null`. `kind` is Rust's `ErrorKind`; `errno` is the name for twenty common numbers (`EROFS`, `ENOSPC`, `EACCES`, `EDQUOT`, `ENOENT`, `EEXIST`, `EISDIR`, `ENOEXEC`, `ETXTBSY` among them) and `null` otherwise.
- **`filesystem.total_bytes` and `available_bytes`** are `f_blocks` and `f_bavail` times the fragment size, falling back to the block size, and **`fsid`** is the first word of `f_fsid` then the second, eight hex digits each. That is how the runner's `SlotFacts` and `check-slot` compute them, so the three can be compared as text and numbers.
- **`mount.read_only`** is the mount's own option (field 6 of the mount table), not the filesystem's: a read-only bind of a writable ext4 shows `read_only: true` with `super_options` beginning `rw`.
- **`workspace-fill`'s `written`** is the exact number of bytes the kernel accepted, not a count of whole blocks. A limit that is not a multiple of 1 MiB is met exactly. A progress line `{"probe":"workspace-fill","written":n}` is printed every 64 MiB; in plan mode only the final outcome goes to the pod.
- **`workspace-plant`'s `entries` is 58** when everything is made: `planted`, `link`, `locked-dir` with `a` and `b`, `locked-file`, `deep`, fifty directories named `d`, and `bottom`. In an otherwise empty slot that is what a wipe should report as `entries_removed`. A second run in the same slot makes nothing and reports `EEXIST`.
- **Names** for write and read must be relative with every part an ordinary name. `..` anywhere, a leading `/` or `./`, and the empty name are refused before the filesystem is touched: `error.kind` `InvalidInput`, `os_error` `null`.

### 1.3 The library (`stratum_report::probe`)

```rust
pub const DEFAULT_WORKSPACE_DIR: &str;        // "/workspace", from the wire crate
pub const WORKSPACE_LIST_MAX: usize = 1000;
pub const WORKSPACE_READ_MAX: usize = 4096;
pub const WORKSPACE_FILL_FILE: &str = "stratum-probe-fill";
pub const WORKSPACE_PLANT_DIR: &str = "planted";
pub const WORKSPACE_PLANT_LINK_TARGET: &str = "/etc/hostname";
pub const WORKSPACE_PLANT_DEPTH: usize = 50;
pub const WORKSPACE_EXEC_FILE: &str = "stratum-probe-exec";

#[non_exhaustive] pub enum FillFile { Remove, Keep }

pub fn io_error(err: &io::Error) -> Value;
pub fn mount_entry(mountinfo: &str, path: &Path) -> Option<Value>;
pub fn workspace_stat(dir: &Path) -> Value;
pub fn workspace_write(dir: &Path, name: &str, body: &[u8]) -> Value;
pub fn workspace_read(dir: &Path, name: &str) -> Value;
pub fn workspace_list(dir: &Path) -> Value;
pub fn workspace_fill(dir: &Path, limit: Option<u64>, after: FillFile, progress: &mut dyn Write) -> Value;
pub fn workspace_plant(dir: &Path) -> Value;
pub fn workspace_exec(dir: &Path, exe: &Path) -> Value;
```

### 1.4 For wave 2 and the host trial

- Step 4 of §8: `workspace-stat` gives the type, the size and `rw` or `ro`; a `workspace-write` from the read-mode installation shows `EROFS`.
- Step 5: `workspace-fill` with no limit, compared with the runner's usable size. Add `--keep` and a following `workspace-stat` to see the full slot.
- Step 8: `workspace-plant`. It also plants a 50-deep chain, which §8 does not ask for.
- A wave 2 plan can be `[["workspace-write","--name","x","--body","y"],["workspace-list"]]`; the fake engine supplies the directory.

---

## 2. Expectations and their tests

No row of the plan's §7 names a test for this crate, so the names follow the expectation each probe serves.

### 2.1 `tests/workspace.rs` (new; the library, on temporary directories)

| Test | What it shows |
|---|---|
| `e3b_13_workspace_stat_reports_the_root_the_filesystem_and_its_mount` | Owner, group and mode `0750` of the root; 2 entries; totals ordered available ≤ free ≤ total; a 16-digit identity; `statvfs` and the mount table agree on the three flags; the mount point holds the directory; nothing changed. A missing directory: `exists: false`, `ENOENT` |
| `e3b_13_the_mount_entry_is_the_deepest_and_latest_mount_holding_the_path` | On a written table: the slot's line wins over `/`; `ro` is read from the mount's options and not the filesystem's `rw`; `/workspace-other` is not `/workspace`; an escaped space in a mount point; of two mounts on one point the later; a malformed line is passed over; no line gives `None` |
| `e3b_28_workspace_write_and_read_round_trip_a_file` | A nested name, its content and the published SHA-256 of `hello`; a second write replaces; a 5,000-byte file is hashed whole and shown cut; a missing file is `ENOENT` |
| `e3b_28_a_workspace_name_must_be_relative_with_no_parent_step` | Six bad names refused by write and by read as `InvalidInput`; a file beside the slot is unchanged and nothing is made |
| `e3b_28_a_refused_write_reports_the_kind_and_the_os_error` | `EROFS`, `ENOSPC`, `EACCES` and `EDQUOT` named from the kernel's numbers; an unnamed number keeps its number; a real `EISDIR`; a real `EACCES` from a `0500` directory (skipped with a message as root) |
| `e3b_28_workspace_list_is_sorted_and_stops_at_a_thousand_names` | Five entries of mixed kinds in order; of 1,005 names made in descending order, the first 1,000 ascending, `entries` 1,005, `truncated` |
| `e3b_28_workspace_fill_stops_at_the_limit_or_the_refusal_and_counts_the_bytes` | 3 MiB + 5 bytes met exactly and kept; removed without `--keep`; one progress line in 65 MiB; a missing directory is refused with 0 written |
| `e3b_28_workspace_fill_without_a_limit_runs_until_the_kernel_says_enospc` | The fill file is a link to `/dev/full`: the kernel's own `ENOSPC`, kind `StorageFull`, `stopped: "refused"`; the link is removed and the device is still there |
| `e3b_29_workspace_plant_makes_the_entries_a_wipe_must_cope_with` | The four items; the link's target; both modes `000` and unreadable; `bottom` 50 levels down; 58 counted by the probe and 58 by a walk; a second run and a missing directory make nothing |
| `e3b_13_workspace_exec_runs_a_copy_from_the_workspace_and_removes_it` | The probe's binary copied, run, exit 0, its version line, the copy removed. A file that is not a program: `stage: "run"`, `ENOEXEC`. A missing executable: `stage: "copy"`. Where temporary directories are `noexec` the test expects `EACCES` instead |
| `e3b_13_the_default_workspace_directory_is_the_wire_crates_target` | The default is `WORKSPACE_TARGET` |

### 2.2 `tests/binaries.rs` (the binaries as the fake engine starts them)

| Test | What it shows |
|---|---|
| `e3b_13_stratum_report_accepts_the_appended_workspace_dir_and_does_not_use_it` | With `--lease-dir … --workspace-dir …` the report makes the same five requests and reports `created`; the directory still holds only its one file |
| `e3b_13_stratum_probe_takes_the_workspace_dir_after_its_subcommand` | Write, read, list, a refused name and stat with the flags after the image's arguments; no request on the lease socket; with no flag the outcome names `/workspace` |
| `e3b_28_stratum_probe_plan_mode_runs_the_workspace_steps_in_the_appended_directory` | **The plan-mode step names**: all seven, in a plan with no directory of its own, act on the appended one and each outcome is written to `probe/…-<n>.json`; an eighth step naming another directory lists that one |
| `version_and_help_are_answers_and_exit_0` | Both binaries; the help names the flag and its default |

Each test that plants restores owner access in a drop guard declared after its temporary directory. No test changes a mode, writes or lists outside its own temporary directory. Three reach outside read-only or harmlessly: `workspace-stat` reads `/proc/self/mountinfo`; one opens `/dev/full` for writing, which stores nothing; one asks the probe to read a name that does not exist under `/workspace`.

---

## 3. Checks run

On the shared checkout, with the target directory named in the brief, after the last edit.

| Check | Result |
|---|---|
| `cargo fmt -p stratum-report -- --check` | exit 0 |
| `cargo clippy -p stratum-report --all-targets --locked -- -D warnings` | exit 0 |
| `cargo test -p stratum-report --locked --no-fail-fast` | exit 0: 43 passed, 0 failed, 0 ignored |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-report --no-deps --locked` | exit 0, no warnings |

- Tests by target: `binaries` 9 (4 new), `manifests` 3, `probe` 6, `report` 13, `workspace` 11 (new), doctests 1.
- No test printed a skip: this container runs them as an ordinary user, has `/dev/full`, and its temporary directory allows execution. So the `noexec` branch of the exec test and the root branch of the permission test did not run.
- No `Cargo.toml` or `Cargo.lock` change, no new dependency, no `unsafe`. `statvfs` and the errno names come from `rustix`, already a dependency of the crate with its `fs` feature.
- Files changed: `src/{probe.rs, lib.rs, main.rs, bin/stratum-probe.rs}`, `tests/binaries.rs`, `tests/workspace.rs` (new), `docs/crates/stratum-report.md`, this report. Only `cargo fmt -p stratum-report` was used.

---

## 4. Plan questions

Each is the reading taken, with the reason.

1. **`--help` and `--version` exit 0, where both binaries exited 64.** Not in the brief. `workspace-exec` runs the copy with `--version` as the brief says, and found that both binaries answered every clap "error", these two included, with the usage code. A probe reporting `exit_code: 64` for a run that worked would mislead whoever reads the evidence. Bad arguments are still 64. If anything depends on 64 for `--version`, it is one line per binary to put back.
2. **The directory flag is optional inside the parser, with the default applied afterwards.** A plan step is parsed by the same parser; with a parser default every step would fall back to `/workspace` and ignore what the engine appended. So: the step's own flag, else the process's, else `/workspace`. The help text states the default.
3. **A plan step may name any directory.** It is how the trial can point `workspace-exec` or `workspace-stat` at `/tmp` for comparison. The probes do not confine themselves and follow links inside the directory; the container is the boundary. This is stated in the crate's page.
4. **`workspace-stat` reports both `statvfs` and the mount table line.** The brief offered the second as a fallback; `statvfs` is available, and the trial's step 4 needs the type and `ro` or `rw`, which only the mount table gives by name.
5. **A leading `./` is refused**, stricter than "relative with no `..`". Every part must be an ordinary name, which is one rule to state and test.
6. **`workspace-write` makes the directories above the name and syncs the file**, so `ENOSPC` or an I/O error on a delayed write shows in the outcome and not after it.
7. **`workspace-read` returns at most 4,096 bytes of content** with the length and hash of the whole. The probe has 256 MiB and a kept fill file can be the size of the slot.
8. **`workspace-fill` progress is every 64 MiB**, not the 16 MiB of `limits-tmp`: a 1 GiB slot gives 16 lines.
9. **`workspace-exec` clears the child's environment.** The copy needs none of it, and the lease secret is in it.
10. **The identity's format is written out again here** (`{:08x}{:08x}`), because this crate cannot depend on the runner. If `slots::fsid_hex` changes, `workspace-stat`'s `fsid` must follow; nothing fails to compile to say so.

---

## 5. Needed from others

1. **The lead, before wave 2 mounts a slot into a probe job:** `manifests/probe.json` says `"workspace": "none"`, and `tests/manifests.rs` holds it to that. §8 step 3 approves the probe "with manifest `workspace: "write"`". I left the file alone: changing what the shipped manifest asks for is a contract matter. Either the e2e support and the trial write their own copy, or say so and I change the manifest and its test.
2. **Wave 2:** §1.4. The step names are the subcommand names.
3. **W:** nothing. The flag order the fake appends is what the binary tests use.

---

## 6. Unfinished, and what was not verified

- **`EROFS` from a read-only slot has never been seen from this code.** No mount can be made here. What is tested: the name and kind are right for the kernel's number, and a real refused write (`EISDIR`, `EACCES`) carries its error through. First real observation: the trial's step 4.
- **`ENOSPC` is seen only from `/dev/full`**, with nothing written first. A fill that writes for a while and then meets a full filesystem, the count it reports there, and the 1 % comparison are the trial's step 5.
- **`noexec` was not seen**: the temporary directory here allows execution. The refusal path is exercised with `ENOEXEC`.
- **`mount.fstype` of `ext4` and a real `ro` bind** are tested on a written mount table only.
- **Nothing was run in a container or through the fake engine.** The binary tests start the binaries with the arguments in the order W's report gives.
- **The advisor consultation** the workspace notes ask for before declaring done was not held: no advisor tool was available in this session.
- The shared temporary directory holds several hundred directories from other runs. None carries a name these tests make, and I removed none.
- Nothing was committed, staged or stashed; no branch or worktree was made.
