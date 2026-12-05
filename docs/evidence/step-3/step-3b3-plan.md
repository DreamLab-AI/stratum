# Step 3b-3 build plan: workspace slots

Date: 2026-12-05
Contract: [`docs/expectations/step-3b.md`](../../expectations/step-3b.md), revision 2, part **3b-3 · Workspace slots** ("The split").
Baseline: `main` at `99714cf`, release `0.1.0-alpha.4` (3b-2 built, released and trialled on the target host).
Model: [`step-3b2-plan.md`](step-3b2-plan.md). Its §9 rules for one shared checkout apply unchanged; §10 below adds three.
Status: plan for the build lead. Every interface is fixed here. Where the contract is silent or contradicts itself, §4 resolves it and proposes a row for "Contract changes". Only §4.3 needs the owner.

How to read this. §1 is what exists, checked against the code. §2 is the design in one page, with the invariant each boundary protects. §3 fixes every interface. §4 lists contract tensions and the owner-level items. §5 is the wipe. §6 is waves and ownership, §7 the expectation table, §8 the host trial, §9 the risks. Code is cited as `path:line` at the baseline.

---

## 1. What exists today (checked against the code)

| Seam | What is there | Where | Verdict against the brief |
|---|---|---|---|
| `CreateRequest.workspace` | `Option<WorkspaceMount { slot, mode }>`, `deny_unknown_fields` | `crates/stratum-work-wire/src/runner.rs:321-326`, `:352` | As stated. The runner refuses any `Some` with 400 `bad_request` field `workspace` (`crates/stratum-runner/src/validate.rs:304-309`) |
| `Info.slots` | `Vec<SlotInfo { slot, total_bytes, usable_bytes: Option, marker: Option<SlotMarker { owner, generation }> }>` | `runner.rs:110-130`, `:164` | As stated. The runner always answers `slots: Vec::new()` (`crates/stratum-runner/src/service.rs:304`) |
| Consent's slot step | `workspace_slot(mode)` answers 409 `workspace_unavailable` for any mode but `none`; called by create through `check_workspace` and by consent | `crates/stratum-controller/src/api/installations.rs:441-451`, `:481-492`, `:769` | As stated. Consent already holds the owner lock and the store response is built in the transaction (`:776-794`); the key enable is finished after the commit in `confirmed()` (`:826-892`). That is the pattern 3b-3 copies for the slot |
| Normalised profile's slot mount | **No dedicated field.** `NormalisedProfile.mounts` and `effective_mounts` are lists; a slot mount is a second `ProfileMount` in them | `crates/stratum-runner/src/profile.rs:181-184`, `:269-313` | The 3b-2 plan's wording ("an optional slot mount, absent") is loose; nothing needs adding to the profile type |
| `workspace_slot` table | Schema v4: `slot` PK, `state` CHECK of five, `owner REFERENCES member(did)`, `generation`, `total_bytes`, `usable_bytes`, `wipe_begun_at`, `quarantine_reason TEXT`, `updated_at`; `UNIQUE (owner, generation)`; `quarantined` is the only non-free state that may have a NULL owner | `crates/stratum-store/src/schema.rs:376-390` | As stated; no method reads or writes it. `foreign_keys` is on (`schema.rs:433`), so an owner must be a member row. Member rows are never deleted |
| `MemberView.workspace` | `Option<WorkspaceView { slot, state, usable_bytes }>`; always `None` | `crates/stratum-node-core/src/members.rs:456`; set at `crates/stratum-controller/src/api/lifecycle.rs:363` | As stated |
| Other published workspace types | `WorkspaceSlotState` (five states), `WorkspaceView`, `WorkspaceGrant { slot, usable_bytes }`, `ConsentResponse.workspace` | `crates/stratum-node-core/src/installations.rs:546-602`, `:853-858` | Already there (not in the brief) |
| Error codes | `WORKSPACE_UNAVAILABLE` 409 only; `ErrorCode::ALL` is a fixed `[Self; 23]` | `crates/stratum-node-core/src/error_code.rs:173`, `:237` | As stated. Adding codes changes the array's length: a published API change, acceptable at alpha.5 |
| Job outcomes | `JobOutcome` ends at `LimitAboveCeiling`; store `ResultKind::ALL: [Self; 7]`; `ExpiryCause::{Deadline, ClaimLost, LimitsNotApplied}` | `installations.rs:498-544`; `crates/stratum-store/src/job.rs:120-145`; `crates/stratum-store/src/lease.rs:286-313` | No outcome for a refused workspace |
| Scheduler | A job of an installation with a workspace is `Refused::Other`: left `pending` and logged on every pass | `crates/stratum-controller/src/work/scheduler.rs:241-245` | Such jobs would also crowd the bounded `eligible_jobs` window (`:191`); 3b-3 must fail them visibly |
| Launch | `create_request` sets `workspace: None` | `crates/stratum-controller/src/work/launch.rs:241` | As stated |
| Runner container list | `entry()` sets `slot: None` and warns on any node container without a lease label | `service.rs:630-640`, `:667-679` | A wipe container must not trigger the warning |
| Runner flags | `--socket`, `--docker-socket`, `--node`, `--lease-bridge` (the daemon's view), `--cgroup-root /run/cgroup-tenant`, four ceilings. No workspace flags | `crates/stratum-runner/src/main.rs:43-72` | As stated. `ContainerSpec` has **no `cmd` field** (`backend.rs:111-154`): a one-off container needs one |
| Runner self-knowledge | None: no flag or lookup gives the runner its own image ID | — | To build |
| `ScriptedRunner` | Refuses `workspace: Some` | `crates/stratum-work-wire/src/testing.rs:503-509` | Needs slot behaviour |
| `RunnerClient` | Blocking, 10 s default timeout, `with_timeout` | `runner.rs:33`, `:579-600` | A wipe needs a long timeout |
| Config | No `limits.workspace_bytes_per_tenant` anywhere; `limits.job_*` and `runner.max_concurrent_jobs` end the field table | `crates/stratum-node-config/src/schema.rs:633-706` | As stated |
| Wipe code | None | — | To build. **A reviewed model exists:** the Step 3a purge walk in `crates/stratum-controller/src/poddata.rs:1-41`, `:118-171`, `:541-725` works by descriptor, uses `statx` mount IDs (refusing when the kernel gives none), holds a fixed number of descriptors by climbing `..` and checking device and inode, and has thread-local test seams for mounts (`:727-765`) and a read-only `/proc` mount test (`:771-791`) |
| rustix | 1.1.6, workspace features `std`, `fs`, `process`, `time` (`Cargo.toml:40`, `Cargo.lock:1981`). It has `openat`, `openat2`, `statx` (with `StatxAttributes::MOUNT_ROOT` and `StatxFlags::MNT_ID`), `statat`, `fstat`, `fstatfs`, `unlinkat`, `fchmod`, `chmodat`, `fsync`, `Dir`; all safe. `chmodat` with `AtFlags::SYMLINK_NOFOLLOW` returns `EOPNOTSUPP` (`backend/linux_raw/fs/syscalls.rs:130`) | — | No Cargo change is needed for the wipe. rustix 1.1.6 declares `rust-version = "1.65"`, and none of the calls in §5 needs a newer toolchain, so MSRV 1.89 holds. `rustix::system::uname` would need the `system` feature; read `/etc/hostname` instead (§3.5.7) |
| Unprivileged mounts here | `unshare --user --map-root-user --mount` fails with `EPERM` in this container | probe run for this plan | No test here can make a real mount: §5.4 |
| Host script item 7 | `add-slots`: preallocates, `mkfs.ext4 -m 0`, mounts `loop,nodev,nosuid,noexec`, measures `f_bavail × f_frsize`, enlarges by shortfall plus 1 %, at most `SLOT_ATTEMPTS=3`, prints each attempt and the final file size, usable size and overhead, refuses after three attempts and removes the image; root owned by tenant-mapped 65532, mode 0700; mount unit `Before=user@<uid>.service`; `markers/` owned by the tenant daemon user, 0700. `check` prints the same per slot. `undo` refuses a slot holding data or a marker unless `--delete-slots-with-tenant-data`; `slot_holds_data` ignores `lost+found` at the root | `deploy/host/stratum-host.sh:19-22`, `:690-789`, `:1175-1310`, `:1391-1393` | Complete against item 7 and E3b.36a's recorded output and three-attempt rule. Gaps, all operational: (a) `undo` removes `markers/` with `rmdir`, so the runner's scratch (§3.5.4) must be cleared first; (b) after `add-slots` the runner must be reconfigured and restarted, which the script does not say; (c) `--usable-size` must equal `limits.workspace_bytes_per_tenant` and nothing checks that, except the reservation-time check of §3.5.5; (d) the three-attempt refusal is reachable only by reading the code: there is no harness for the script |
| Propagation | rootlesskit runs with `--propagation=rslave`; a slot mounted after the tenant daemon started was seen by a container | `docs/evidence/step-3/host-spike-3b.md:328-331` | The runner's own bind of the workspace root needs `propagation: rslave` too (§3.9) |
| 3b-2 trial leftovers | The runner's cgroup slice is mounted at `/run/cgroup-tenant`; a finished lease's directory survives a stop and blocks `undo` | `docs/evidence/step-3/step-3b2-host-trial.md:157`, `:164-171` | The second affects E3b.37a's teardown (§8, risk 7) |
| Dockerfile | The runner stage's entry point is `stratum-runner`; the image build names packages and binaries with no `--features` | `deploy/Dockerfile:113-120`, `:237-243` | The wipe runs from the same image, so no new image is needed |
| bollard boundary test | Every workspace member on a normal path to bollard must be `stratum-runner` alone | `crates/stratum-work-wire/tests/boundary.rs:11-58` | Rules out making a test-support crate depend on the runner; §3.5.9 uses a feature-gated binary inside the runner instead |

---

## 2. The design in one page

**Constraints that force it.** No Stratum process has root or capabilities. The runner is container UID 0 in the tenant user namespace with every capability dropped, so it can stat and `statfs` a slot but **cannot read inside it** (root owned by tenant-mapped 65532, mode 0700). The store is schema v4, released; no schema change. Slots are few (3 in the trial, `max_tenants` on a node) and wipes are rare and administrator-driven. Restore brings back a store older than the slots.

**The recommendation.** The store records assignment; the marker beside each slot records ownership; the runner refuses any act on a slot whose marker disagrees; the controller reconciles the two every 30 s and quarantines on disagreement. Anything that must look inside a slot (emptiness, wipe) runs as a one-off container from the runner's own image, as 65532, with only that slot and one report file mounted.

| Boundary | Invariant it protects |
|---|---|
| Store `UNIQUE (owner, generation)` plus a `state = 'free'` guard in the consent transaction | One slot per owner and generation; one owner per slot |
| The marker (`<workspace root>/markers/<slot>`), written only by the runner, never mounted into a job | A slot is mounted only into containers of the owner and generation that hold it; a restored store cannot hand a slot's data to someone else |
| The runner's per-use filesystem checks (mount point, ext4, owner 65532, total size equal to the marker's) | A job never writes to the host filesystem beneath an unmounted slot |
| The one-off container (`wipe/1` profile) | Deletion runs with the job's identity and no more: it cannot follow a link out, cross a mount or touch another slot |
| `wipe_begun_at` in the store and in the marker | A half-wiped slot is never mounted, reserved or treated as empty; re-admission stays refused until the wipe finishes |

**What it costs.** Two extra container starts per reservation and per wipe; the runner reads a report file instead of logs; an administrator must resolve every quarantine by hand (reinstate or wipe). It rules out any automatic deletion, and any slot use while the runner is unreachable.

**Rejected alternative.** Let the runner itself read and delete slot contents, by giving it `CAP_DAC_OVERRIDE` and `CAP_FOWNER`. It loses because the runner already holds the tenant daemon's socket; adding capabilities widens the one process every tenant shares, and a bug in a walk with override capabilities deletes across slots. The one-off container confines each walk to one slot by mount.

**Migration.** Nodes without slots run exactly as 3b-2: the runner has no `--slots`, `Info.slots` is empty, the store has no slot rows, create and consent with a workspace answer 409 `workspace_unavailable` as E3b.28a requires. Slots appear only when root runs `add-slots`, the operator adds the workspace override to the tenant project (§3.9) and restarts the runner. No flag day: the controller learns slots from `/v1/info` and records them on its next reconcile.

**Failure modes.** First to break under trouble is the runner being unreachable: consents asking for a workspace answer 503 `runner_unavailable` (after committing, as the key enable does), invitations answer 503 while slot rows exist and the runner has not been read since start, jobs keep their state. A slot unmounted at boot is quarantined on the next reconcile and visible in `stratum workspace list` and the member view; the administrator reinstates it once root remounts it. A long wipe outlives the client's call; rerunning attaches to it.

---

## 3. Interfaces fixed up front

Wave 0 lands §3.1 to §3.4 as compiled, documented, tested code, plus the stubs named in §6.1. "Contract:" points at the contract; "Plan:" marks an addition, each listed again in §4.

### 3.1 `stratum-node-core` (published, 0.1.0-alpha.5)

Every new public item gets rustdoc with a compiling example, as the 3b-2 types have.

| Item | Change |
|---|---|
| `ErrorCode` (`error_code.rs`) | Add `WORKSPACE_PRESENT` 409, `WORKSPACE_IN_USE` 409 (contract), and Plan: `WORKSPACE_MISMATCH` 409 ("a slot's marker or filesystem disagrees with the request; the slot is quarantined") and `WORKSPACE_WIPE_INCOMPLETE` 409 ("the wipe stopped at an entry it could not remove; the slot keeps its state and marker; `error.errors` names the entry"). `ALL: [Self; 27]` |
| `JobOutcome` (`installations.rs:498`) | Add `WorkspaceUnavailable => "workspace_unavailable"`. `is_reportable()` returns `false` for it |
| `CreateInstallationResponse` (`installations.rs:811`) | Plan: add `#[serde(default, skip_serializing_if = "Option::is_none")] pub workspace_min_usable_bytes: Option<u64>`: `limits.workspace_bytes_per_tenant` when the request asked for a workspace, else absent. Old clients ignore it (the struct does not deny unknown fields) |
| `ConsentResponse.workspace` | Unchanged type; the doc says "the slot and its usable size once assigned; `null` when no slot could be prepared (see `GET /api/v1/members/{pk}`)" |
| New module `workspace` (administrator wire) | `SlotListResponse { slots: Vec<SlotEntry> }`; `SlotEntry { slot: String, state: WorkspaceSlotState, owner: Option<DidNostr>, generation: Option<u64>, total_bytes: Option<u64>, usable_bytes: Option<u64>, wipe_begun: bool, quarantine: Option<QuarantineView>, runner: Option<SlotRunnerView> }`; `QuarantineView { cause: String, marker: Option<MarkerView> }`; `MarkerView { owner: DidNostr, generation: u64 }` (owner serialised as 64 hex); `SlotRunnerView { marker: Option<MarkerView>, wiping: bool, problem: Option<String> }` (from the controller's last runner read, `None` if none since start); `WipeWorkspaceRequest { operation_id: OperationId, #[serde(default)] slot: Option<String>, #[serde(default)] quarantined: bool }` (`deny_unknown_fields`); `WipeWorkspaceResponse { slot: String, entries_removed: u64 }`; `ReinstateSlotRequest { operation_id }`; `ReinstateSlotResponse { slot, state, owner: DidNostr, generation: u64 }`; `WipeBlockedEntry { path: String, reason: String }` (the shape of each item in `error.errors` for `workspace_wipe_incomplete`) |

### 3.2 `stratum-node-config` (published)

One field, after `runner.max_concurrent_jobs` in `schema.rs`, read in `config.rs` with an accessor `workspace_bytes_per_tenant() -> u64`:

```rust
FieldDescriptor {
    path: "limits.workspace_bytes_per_tenant",
    value_type: ValueType::Integer { min: 67_108_864, max: 1_099_511_627_776 },
    default: StaticDefault::Int(10_737_418_240),
    description: "Usable bytes each workspace slot must show when empty: 10737418240 is 10 GiB. \
        The host script sizes each slot to it (--usable-size must be the same value); a slot \
        whose measured usable size is below it is never reserved. At least 67108864 (64 MiB, \
        the host script's floor) and at most 1099511627776 (1 TiB).",
    apply_class: ApplyClass::Live,
    rule: None,
}
```

Plan: the ceiling (1 TiB) and the floor (64 MiB, equal to the host script's `MIN_SLOT_BYTES`, `stratum-host.sh:19`) are the contract's missing "ceiling" for E3b.32. It changes the public configuration hash, as every field does.

### 3.3 `stratum-work-wire` (unpublished): `runner.sock` additions

```rust
pub const LABEL_SLOT: &str = "org.stratum.slot";       // the slot a container mounts
pub const LABEL_ROLE: &str = "org.stratum.role";       // "wipe" | "check"; absent on job containers
pub const LABEL_RUNNER: &str = "org.stratum.runner";   // on the runner's own container: the node DID
pub const WIPE_PROFILE_VERSION: &str = "wipe/1";
pub const WORKSPACE_TARGET: &str = "/workspace";
pub const WIPE_REPORT_TARGET: &str = "/run/stratum-wipe/report.json";
pub const WIPE_TIMEOUT: Duration = Duration::from_secs(1800);   // the controller's client timeout for a wipe
pub const RESERVE_TIMEOUT: Duration = Duration::from_secs(90);  // and for a reserve (one check container)

pub mod codes { /* existing */ pub const SLOT_TOO_SMALL: &str = "slot_too_small";
                pub const WIPE_RUNNING: &str = "wipe_running"; pub const WIPE_FAILED: &str = "wipe_failed"; }

#[non_exhaustive] #[serde(rename_all = "snake_case")]
pub enum SlotProblem { NotMounted, NotExt4, WrongOwner, SizeChanged, MarkerUnreadable, MarkerOtherNode, Unreadable }

pub struct SlotInfo {
    pub slot: String,
    pub total_bytes: u64,                 // f_blocks × f_frsize now; 0 when unreadable
    pub usable_bytes: Option<u64>,        // the marker's (measured at reservation); for an unmarked healthy slot, f_bavail × f_frsize now
    pub marker: Option<SlotMarker>,       // present when the marker names an owner and generation
    #[serde(default)] pub wiping: bool,   // the marker records a wipe begun, or one is running
    #[serde(default)] pub problem: Option<SlotProblem>,
}

#[serde(deny_unknown_fields)] pub struct ReserveRequest { #[serde(with = "hex_pk")] pub owner: DidNostr, pub generation: u64, pub min_usable_bytes: u64 }
pub struct Reserved { pub slot: String, pub total_bytes: u64, pub usable_bytes: u64 }
#[serde(deny_unknown_fields)] pub struct WipeRequest { pub expect: Option<SlotMarker>, #[serde(default)] pub quarantined: bool }
pub struct Wiped { pub slot: String, pub entries_removed: u64 }
pub struct BlockedEntry { pub path: String, pub reason: String }
// WireErrorBody gains: #[serde(default, skip_serializing_if = "Vec::is_empty")] pub blocked: Vec<BlockedEntry>
```

| Route | Body | Answer | Refusals |
|---|---|---|---|
| `POST /v1/slots/{slot}/reserve` | `ReserveRequest` | `Reserved` | 404 `not_found` (slot not configured); 409 `conflict` (a reserve or wipe of the slot is running); 409 `workspace_mismatch`, `field` naming the cause (`marker`, `not_empty`, `daemon_view_differs` or a `SlotProblem`); 409 `slot_too_small`; 503/502 for the daemon |
| `POST /v1/slots/{slot}/wipe` | `WipeRequest` | `Wiped` | 404; 409 `conflict`; 409 `workspace_in_use`; 409 `workspace_mismatch` (`field` `marker` or a problem); 409 `workspace_wipe_incomplete` with `blocked`; 409 `wipe_running` (the call's wait ran out; the container still runs); 500 `wipe_failed` (no valid report); 503/502 |

`RunnerClient` gains `reserve(&self, slot: &str, request: &ReserveRequest) -> Result<Reserved, ClientError>` and `wipe(&self, slot: &str, request: &WipeRequest) -> Result<Wiped, ClientError>`. The controller calls `wipe` on a client built `with_timeout(WIPE_TIMEOUT)` and `reserve` on one built `with_timeout(RESERVE_TIMEOUT)`; the runner bounds its own wait for a check container at 60 s, so a reserve answers inside the client's timeout.

`ContainerEntry.slot` is filled from `LABEL_SLOT`. `GET /v1/containers` never lists a container carrying `LABEL_ROLE`.

`ScriptedRunner` (feature `testing`) gains: `set_slots(Vec<SlotInfo>)`; `set_reserve(ReserveBehaviour::{Ok, Mismatch(&'static str), TooSmall, Down})`, which on `Ok` writes the marker into its slot list; `set_wipe(WipeBehaviour::{Ok(u64), InUse, Mismatch, Incomplete(Vec<BlockedEntry>), Running})`; a create with `workspace: Some` is accepted only for a listed slot whose marker equals the request's owner and generation, else 409 `workspace_mismatch`; `RunnerCall::{Reserve, Wipe}` recorded.

### 3.4 `stratum-store`

New file `crates/stratum-store/src/slot.rs`. Every write is one immediate transaction, guarded by source state, owner and generation; a failed guard changes nothing and writes no audit record (E3b.30).

**Quarantine identity without a schema change.** A restored store may not hold the member a marker names, so the foreign key forbids keeping it in `owner`, and keeping `(owner, generation)` would also block a replacement reservation through `UNIQUE`. So `quarantine_reason` holds fixed JSON, written and read only through `slot.rs`:

```json
{"v":1,"cause":"marker_mismatch","marker":{"owner":"<64 hex>","generation":3}}
```

`marker` is `null` when there was none. SQLite's `json_extract` works on STRICT tables and is used by the re-admission check (below). The owner columns are kept **only** for the one case where the data is shown to be that owner's: an `assigned` slot whose marker matches and whose filesystem check failed (§3.7.3). Every other quarantine sets `owner` and `generation` to NULL.

```rust
#[non_exhaustive] pub enum SlotState { Free, Reserved, Assigned, WipePending, Quarantined }
#[non_exhaustive] pub enum QuarantineCause {
    MarkerUnrecorded, MarkerOnFreeSlot, MarkerMismatch, MarkerMissing, MarkerUnreadable, MarkerOtherNode,
    SlotMissing, NotMounted, NotExt4, WrongOwner, SizeChanged, NotEmpty, DaemonViewDiffers }
pub struct MarkerIdentity { pub owner: DidNostr, pub generation: u64 }
pub struct Quarantine { pub cause: QuarantineCause, pub marker: Option<MarkerIdentity> }
pub struct WorkspaceSlot { /* slot, state, owner, generation, total_bytes, usable_bytes, wipe_begun_at,
                              quarantine: Option<Quarantine>, updated_at; getters only */ }
pub struct SlotSeen<'a> { pub slot: &'a str, pub marker: Option<MarkerIdentity>, pub any_marker: bool,
                          pub total_bytes: u64, pub usable_bytes: Option<u64> }
pub enum WipeFrom { WipePending { owner: DidNostr }, Quarantined }
pub enum WorkspaceEvidence { Absent, Present }   // markers naming the key, from the runner, computed by the controller
#[non_exhaustive] pub enum SlotError { UnknownSlot, InvalidTransition { from: SlotState }, OwnerMismatch,
    NoFreeSlot, OperationConflict, Database(DatabaseError) }
```

| Method | Guard and effect | Audit |
|---|---|---|
| `workspace_slots(&self) -> Result<Vec<WorkspaceSlot>, DatabaseError>`; `workspace_slot(&self, slot: &str)`; `workspace_slot_of(&self, owner: DidNostr, generation: u64) -> Result<Option<WorkspaceSlot>, _>`; `workspace_slots_naming(&self, owner: DidNostr) -> Result<Vec<WorkspaceSlot>, _>` (owner column or quarantine marker) | reads | — |
| `record_slot_seen(&mut self, seen: &SlotSeen<'_>, now: UnixTime) -> Result<Option<WorkspaceSlot>, SlotError>` | Inserts a slot the store has never seen: `free` with `usable_bytes`, or, when `any_marker`, `quarantined` with cause `MarkerUnrecorded` and the marker. `None` if the row exists | `workspace.recorded` (Plan), plus `workspace.quarantined` |
| `consent_installation(&mut self, mutation, id, consent, slots: &[&str], combine, respond)` (existing, `installation.rs:877`, gains `slots`) | For a workspace mode other than `none`, in the same transaction: reuse the owner's `reserved` or `assigned` row of this generation; else reserve the first `free` row (by slot name) whose name is in `slots`; else `InstallationError::WorkspaceUnavailable` and nothing is committed. A `quarantined` or `wipe_pending` row for this owner and generation also gives `WorkspaceUnavailable`. `Consented` gains `slot: Option<WorkspaceSlot>` | `workspace.reserved` (actor the member) |
| `reserve_slot(&mut self, owner: DidNostr, generation: u64, slots: &[&str], now: UnixTime) -> Result<Option<WorkspaceSlot>, SlotError>` | Plan (reconcile): only for an owner `active`, `provisioned` or `suspended` in `generation` with an `active` installation whose mode is not `none`, and no row for `(owner, generation)`; reserves as above; `Ok(None)` when no free candidate | `workspace.reserved` (actor `system`) |
| `assign_slot(&mut self, slot: &str, owner: DidNostr, generation: u64, total_bytes: u64, usable_bytes: u64, now: UnixTime) -> Result<WorkspaceSlot, SlotError>` | `reserved (owner, generation)` → `assigned`, storing the sizes; already `assigned` to the same pair returns the row and writes nothing | `workspace.assigned` |
| `quarantine_slot(&mut self, slot: &str, from: SlotState, owner: Option<(DidNostr, u64)>, quarantine: &Quarantine, keep_owner: bool, actor: Actor, now: UnixTime) -> Result<WorkspaceSlot, SlotError>` | Guard on state and owner pair; `keep_owner` is accepted only from `assigned` | `workspace.quarantined` (cause; marker if any) |
| `finish_purge` (existing, `lifecycle.rs:881`) | In both its fresh and its already-done paths: every `reserved` or `assigned` row of `(did, generation)` → `wipe_pending` (Plan: `reserved` too) | `workspace.wipe_pending` |
| `begin_wipe(&mut self, mutation: &Mutation, slot: &str, from: WipeFrom) -> Result<Outcome<WorkspaceSlot>, SlotError>` | Replay check first, bound to `workspace.wipe.done` and the slot: a finished operation returns its stored response. Then the slot must be `wipe_pending` for that owner, or `quarantined`; sets `wipe_begun_at` if it is NULL | `workspace.wipe.begun`, only when `wipe_begun_at` was NULL |
| `finish_wipe<F>(&mut self, mutation: &Mutation, slot: &str, entries_removed: u64, respond: F) -> Result<Outcome<WorkspaceSlot>, SlotError>` | Same source states with `wipe_begun_at` set → `free`, owner, generation, sizes, `wipe_begun_at` and `quarantine_reason` cleared; records the response | `workspace.wipe.done` |
| `reinstate_slot<F>(&mut self, mutation: &Mutation, slot: &str, seen: MarkerIdentity, total_bytes: u64, respond: F) -> Result<Outcome<WorkspaceSlot>, SlotError>` | Plan. `quarantined` with no `wipe_begun_at`, whose kept owner pair or quarantine marker equals `seen`; the member holds a membership in that generation; no other row for the pair; → `assigned` with `total_bytes` | `workspace.reinstated` |
| `issue_invitation`, `redeem` (existing, `membership.rs:472`, `:692`) | `NewInvitation` and `Admission` gain `workspace: WorkspaceEvidence`. For an invitation that admits a new generation (departed key, or a key the store does not hold) and for every redemption that admits: refuse `InvitationError::WorkspacePresent` / `RedeemError::WorkspacePresent` when `workspace` is `Present`, or when a row names the key (owner column, or `json_extract(quarantine_reason, '$.marker.owner')`) in `reserved`, `assigned`, `wipe_pending` or `quarantined`, or with `wipe_begun_at` set. Checked after `pod_data`, before capacity | — (refusals write nothing) |
| `fail_job_workspace_unavailable(&mut self, job: &str, now: UnixTime) -> Result<Job, JobError>` | As `fail_job_above_ceiling` (`job.rs:852`): `pending`, no current lease → `failed`, outcome `ResultKind::WorkspaceUnavailable` | `job.failed` (`reason = workspace_unavailable`) |
| `expire_lease(…, ExpiryCause::WorkspaceRefused)` (new variant) | A `claimed` lease whose create the runner refused `workspace_mismatch`: expires without counting the attempt; the job is `failed` with `WorkspaceUnavailable`, same transaction | `lease.expired` (`cause = workspace_refused`), `job.failed` |

Audit action names go in `audit.rs`'s `action` module: `workspace.recorded`, `workspace.reserved`, `workspace.assigned`, `workspace.wipe_pending`, `workspace.wipe.begun`, `workspace.wipe.done`, `workspace.quarantined`, `workspace.reinstated`. Every record carries actor, target (the slot), the generation (when known) and the operation ID (for administrator acts). No record holds a file name from a slot.

### 3.5 The runner

#### 3.5.1 Configuration and flags (`stratum-runner serve`)

| Flag | Meaning |
|---|---|
| `--slots=<a,b,…>` | The configured slots, comma-separated; an empty value means none. Each name must match `^slot[0-9]{1,3}$`, the host script's grammar (`stratum-host.sh:729`) |
| `--workspace-root <path>` (default `/run/workspaces`) | The workspace root **as the runner sees it**: used for every check, marker and report file |
| `--workspace-source <path>` | The workspace root **as the tenant daemon resolves it** (the host path): used only to build bind sources, `<source>/<slot>` and `<source>/markers/reports/<slot>.json`. Required when `--slots` names any slot. The runner never opens this path |
| `--wipe-image <sha256:…>` | Optional. The image for wipe and check containers. Without it the runner finds its own image (§3.5.7) |

At start, when slots are configured, the runner refuses to start unless: the workspace root is a directory; `markers/` in it is a directory (not a link) owned by the runner's own UID with mode 0700; every `<root>/<slot>` exists and is a directory, not a link (mounted or not: an unmounted slot is a reported problem, not a start failure); the wipe image is present on the daemon and declares no volume. It creates `markers/reports/` (mode 0700) if missing, and removes stale `markers/.tmp-*` and `markers/reports/*.json`.

#### 3.5.2 The marker (`slots/marker.rs`)

Path `<root>/markers/<slot>`. JSON, `deny_unknown_fields`, at most 4096 bytes:

```json
{"version":1,"node":"did:nostr:<64 hex>","slot":"slot0","owner":"<64 hex>","generation":3,
 "total_bytes":1182793728,"usable_bytes":1077936128,"assigned_at":1800000000,"wipe_begun_at":null}
```

- `owner` and `generation` are both `null` only in a wipe-only marker, written when a wipe starts on an unmarked slot; `wipe_begun_at` is then set.
- **Write** (one function, `marker::write`): create `markers/.tmp-<slot>-<16 random hex>` with `create_new` and mode 0600, write, `sync_all`, `rename` onto `markers/<slot>`, then open `markers/` and `sync_all` it. A crash leaves the old marker or the new one, never a torn one; stale temporaries are removed at start.
- **Read**: open relative to a descriptor of `markers/` with `O_NOFOLLOW`, `fstat` must show a regular file of at most 4096 bytes, parse. Any failure is `SlotProblem::MarkerUnreadable`; a `node` other than the runner's is `MarkerOtherNode`.
- **Delete**: `unlinkat` and `fsync` of `markers/`.

#### 3.5.3 Filesystem checks (`SlotProbe`, `slots/probe.rs`)

```rust
pub trait SlotProbe: Send + Sync + 'static {
    /// The runner's view of `<root>/<slot>`.
    fn inspect(&self, slot: &str) -> Result<SlotFacts, SlotProbeError>;
    /// Whether a check container's report (the slot as the daemon resolved it) agrees with `facts`.
    fn daemon_view_agrees(&self, facts: &SlotFacts, report: &CheckReport) -> bool;
}
pub struct SlotFacts { pub mount_point: bool, pub ext4: bool, pub root_uid: u32, pub total_bytes: u64, pub avail_bytes: u64 }
pub const SLOT_OWNER_UID: u32 = 65532; // tenant-mapped 65532, as the runner's user namespace shows it
```

`FsSlotProbe` holds a descriptor of the workspace root. `mount_point`: `statx(root, slot, AT_SYMLINK_NOFOLLOW, TYPE | UID | MNT_ID)` against `statx(root, "", AT_EMPTY_PATH, MNT_ID)`; a different mount ID, or a different device, is a mount point; no mount ID and the same device is **not** (fails closed). `root_uid` from the same `statx`. `ext4`, `total_bytes`, `avail_bytes`: open the slot with `O_PATH | O_DIRECTORY | O_NOFOLLOW` (needs no permission on the slot root) and `fstatfs`; `f_type == 0xEF53`; total `f_blocks × f_frsize`; avail `f_bavail × f_frsize`. Problems are evaluated in the order `NotMounted`, `NotExt4`, `WrongOwner`, then, with a marker, `SizeChanged` (total differs from the marker's). `daemon_view_agrees`: the report's `f_type` is ext4 and its total equals `facts.total_bytes`.

`FakeSlotProbe` (feature `fake`) reads `SlotFacts` from `<facts dir>/<slot>.json` and always agrees with the daemon view. Tests edit the file to unmount or resize a slot.

#### 3.5.4 Report file

Each check or wipe container gets one file bind-mounted read-write at `WIPE_REPORT_TARGET`. The runner creates it fresh before the container starts: unlink, `create_new`, then `fchmod` 0666 (the container writes it as 65532, which is "other" to the runner's UID; the file sits in a 0700 directory only the tenant daemon user can reach). After the container exits the runner reads at most 64 KiB with `O_NOFOLLOW`, parses, then unlinks it. Report shapes:

```json
{"version":1,"mode":"check","entries":0,"root_uid":65532,"root_mode":448,"f_type":61267,"total_bytes":…,"avail_bytes":…}
{"version":1,"mode":"wipe","outcome":"emptied","entries_removed":1234,"blocked":[]}
{"version":1,"mode":"wipe","outcome":"blocked","entries_removed":17,"blocked":[{"path":"a/b","reason":"mount_point"}]}
```

`entries` excludes a root-level `lost+found` directory not owned by 65532 (§4, row 11). `path` is relative to the slot root, non-UTF-8 bytes written `\xNN`, cut at 1024 bytes. Rejected: reading the container's logs, which would need a log driver on, a `logs` call added to the pinned Docker API subset and to the fake, and stream demultiplexing.

#### 3.5.5 Reserve

Under a per-slot busy flag (a `std::Mutex<HashMap<String, SlotRuntime { busy: bool }>>`; never held across an `.await`):

1. Slot configured, else 404; busy, else set it.
2. Marker equal to `(owner, generation)`, this node, no `wipe_begun_at`: re-run the probe; any problem is 409 `workspace_mismatch` with that field; else answer the marker's sizes (idempotent). Any other marker: 409 `workspace_mismatch`, field `marker`.
3. No marker: probe; a problem is 409 `workspace_mismatch` with that field.
4. Run the **check container** (§3.5.6, `Cmd ["check-slot"]`). `entries > 0` or an unreadable root: 409 `workspace_mismatch`, field `not_empty`. `!daemon_view_agrees`: 409 `workspace_mismatch`, field `daemon_view_differs`.
5. `usable = facts.avail_bytes`, read after the check; below `min_usable_bytes`: 409 `slot_too_small`, no marker written.
6. Write the marker with `total_bytes`, `usable_bytes`, `assigned_at`. Answer `Reserved`.

#### 3.5.6 One-off containers (`profile::oneoff_spec`)

`ContainerSpec` gains `cmd: Vec<String>` (empty for jobs, so the image's command runs as today; `DockerBackend` sets `Config.Cmd` only when non-empty). `NormalisedProfile` does not gain `cmd`: the job identity check would then compare against the image's default command. One-off containers are never identity-checked; any existing one is removed and recreated.

| Member | Value |
|---|---|
| Name | `stratum-<node tag>-wipe-<slot>` or `stratum-<node tag>-check-<slot>` |
| Labels | `org.stratum.node` (the node DID), `org.stratum.role` (`wipe`/`check`), `org.stratum.slot`, `org.stratum.profile` = `wipe/1`. No owner, generation, installation or lease label, so no owner stop, list or reconcile ever sees it |
| Image, command | The wipe image; `["wipe-slot"]` or `["check-slot"]` (paths come from the binary's defaults) |
| Profile | User `65532:65532`, read-only root, `CapDrop ALL`, `no-new-privileges`, network `none`, IPC, PID and cgroup namespaces private, no devices, not privileged, log driver `none`, restart `no`, no tmpfs |
| Mounts (`HostConfig.Mounts`, type `bind`) | `<source>/<slot>` at `/workspace`, read-write; `<source>/markers/reports/<slot>.json` at `/run/stratum-wipe/report.json`, read-write. Nothing else |
| Limits | 1 CPU, 256 MiB memory and swap, 64 processes. Not cgroup-verified: the code is the runner's own, the container holds no secret and has no network, and the limits are hygiene, not a boundary |

The runner waits by polling `inspect` every 250 ms, up to `WIPE_TIMEOUT`, then reads the exit code and the report and removes the container.

#### 3.5.7 The runner's own image ID

With `--wipe-image`, that ID (tests use this). Otherwise, at start: read `/etc/hostname` (the runtime's generated file; Compose sets no hostname, so it is the container's 12-hex ID prefix), `inspect` it (bollard and the fake accept a unique prefix), require the label `org.stratum.runner` to equal the runner's node DID, and take the inspected `Image`, which is a `sha256:` image ID. Anything else refuses to start. The tenant Compose file sets that label (§3.9).

#### 3.5.8 Create with a slot, wipe, info

- **Create.** Validation accepts `workspace: Some` only for a configured slot and mode `read` or `write` (else 400 `bad_request`, field `workspace`). In `create_begun`, under the owner turn: the slot must not be busy; its marker must equal `(owner, generation)`, this node, no `wipe_begun_at`; the probe must show no problem and the marker's total. Else 409 `workspace_mismatch` with the field. The spec gains one mount, `<source>/<slot>` at `/workspace`, `read_only = (mode == Read)`, and the label `org.stratum.slot`.
- **Wipe.**
  1. Slot configured; not busy.
  2. Read the marker. Without `quarantined`, it must be absent or equal `expect` (with or without `wipe_begun_at`), else 409 `workspace_mismatch`, field `marker`. With `quarantined`, any marker is accepted.
  3. Take the owner turns of the marker's owner and `expect`'s owner, in key order. While holding them, list every container of the node: any container whose owner label is one of them, in any state, or whose `org.stratum.slot` names the slot, or one of whose requested or effective mount sources is `<source>/<slot>` (other than this slot's own one-off container) gives 409 `workspace_in_use`. Then set busy and release the turns. A wipe never holds an owner turn while its container runs, so enforcement stops are not delayed.
  4. Probe: `NotMounted`, `NotExt4` or `WrongOwner` gives 409 `workspace_mismatch` (a wipe never binds the directory beneath).
  5. Rewrite the marker with `wipe_begun_at`, or write a wipe-only marker.
  6. An existing `-wipe-<slot>` container: wait while it runs, then remove it.
  7. Report file, create, start, wait.
  8. Results:
     - `emptied`: delete the marker, then answer `Wiped`.
     - `blocked`: keep the marker, answer 409 `workspace_wipe_incomplete` with `blocked`.
     - Wait ran out: 409 `wipe_running`, container left running.
     - No valid report: 500 `wipe_failed`.
  9. Clear busy.
- **Info.** Per configured slot: probe, marker, then `SlotInfo` as in §3.3; `wiping` is the marker's `wipe_begun_at` or the busy flag of a running wipe.

#### 3.5.9 Binaries and the fake-slots binary

- `stratum-runner wipe-slot [--workspace-dir /workspace] [--report /run/stratum-wipe/report.json]` and `stratum-runner check-slot [same]`: §5. They live in `stratum_runner::wipe` and are dispatched from `main.rs`.
- `stratum-runner-fake-slots`: a second `[[bin]]` in `crates/stratum-runner/Cargo.toml` with `required-features = ["fake"]`, path `src/bin/fake_slots.rs`. It is `serve` with `FakeSlotProbe` and one more flag, `--fake-slot-facts <dir>`. Its `wipe-slot` honours `STRATUM_WIPE_STOP_AFTER=<n>` (exit 137 after n removals) under `#[cfg(feature = "fake")]` only. e2e builds it with `cargo build -p stratum-runner --features fake --bin stratum-runner-fake-slots`, which uplifts only that binary, so the plain `stratum-runner` binary is never rebuilt with the feature. The Dockerfile names `--bin stratum-runner` and no features; a Compose/Dockerfile test asserts that no build line carries `--features` or `--all-features` (§3.9). Nothing depends on `stratum-runner`, so the bollard boundary test is unchanged.

### 3.6 The controller

#### 3.6.1 Locks and shared state

Lock order, never reversed: **owner lock, writer lock, slot lock, `Core`, directory reservation.** The slot lock is a new `tokio::sync::Mutex<()>` on `App` (`App::slot_lock()`); slot operations are rare, so one lock for all slots is enough. `Core` is never held across an `.await`, as before.

`App` gains `slots: SlotView` and `wiping: std::sync::Mutex<HashSet<String>>` (in `work/slots.rs`):

```rust
pub(crate) struct SlotView { inner: std::sync::Mutex<Option<SlotSnapshot>> }   // None until the first read since start
pub(crate) struct SlotSnapshot { pub boot: BootId, pub slots: Vec<SlotInfo> }
pub(crate) enum Evidence { Absent, Present, Unknown }
impl SlotView {
    pub(crate) fn update(&self, info: &Info);
    pub(crate) fn snapshot(&self) -> Option<SlotSnapshot>;
    /// Markers (including wipe-begun ones) naming `key`.
    pub(crate) fn evidence_for(&self, key: DidNostr) -> Evidence;
    /// Unmarked, not wiping, no problem, usable at or above `min`; sorted by name.
    pub(crate) fn candidates(&self, min_usable: u64) -> Vec<String>;
}
```

It is updated by every `info()` the controller makes, and after every reserve and wipe answer (by a fresh `info()`). `work::runner::check_node` (`work/runner.rs:118`) returns the `Info` it already reads, instead of discarding it.

#### 3.6.2 The slot reconcile (`work/slots.rs`)

`pub(crate) async fn reconcile(app: &App, runner: &RunnerHandle, info: &Info)`, called on every full pass of `work/reconcile.rs` after `check_node` succeeds, and once at start. It takes the slot lock with `try_lock` and skips the pass when the lock is held, so the container reconcile, the exit poll and lease expiry never wait on slot work; it skips any slot in `App::wiping` (§3.6.5). It takes the owner lock of a row's owner while acting on that row (the order is owner lock, then slot lock: it releases the slot lock, takes the owner lock, retakes the slot lock and re-reads the row). First `record_slot_seen` for every reported slot the store lacks. Then, per row:

| Store row | Slot not reported | No marker, no problem | No marker, a problem | Marker = row's pair, no wipe begun | Any other marker (another pair, wipe begun, unreadable, other node) |
|---|---|---|---|---|---|
| `free` | keep (never a candidate) | keep (a candidate if usable ≥ the minimum) | keep (not a candidate) | — | quarantine, NULL owner, `marker_on_free_slot` (restore case 1) |
| `reserved (o, g)` | keep; retried later | finish: runner `reserve` → `assign_slot`; on `workspace_mismatch` quarantine NULL owner with that cause and reserve again for `(o, g)` | keep; retried later | `assign_slot` with the marker's sizes (a crash after the marker) | quarantine, NULL owner, `marker_mismatch` |
| `assigned (o, g)` | quarantine, **owner kept**, `slot_missing` | quarantine, NULL owner, `marker_missing` (restore: the data is gone) | quarantine, NULL owner, `marker_missing` | no problem: keep. A problem: quarantine, **owner kept**, cause = the problem | quarantine, NULL owner, `marker_mismatch` (restore case 2) |
| `wipe_pending`, `quarantined` | keep | keep | keep | keep | keep; a wipe refuses a wrong marker itself (§3.6.5) |

Then **reserve on demand**: for each `(o, g)` with an `active` installation whose mode is not `none`, a member holding a membership in `g`, and no row, `reserve_slot` from `SlotView::candidates(config.workspace_bytes_per_tenant())`, then finish it as in the `reserved` row. Every quarantine and reservation here is actor `system`.

#### 3.6.3 Create, consent and the answer

- **Create** (`installations.rs:481`). `check_workspace` keeps the manifest check. It replaces `workspace_slot()` with: a mode other than `none` is 409 `workspace_unavailable` when the node has no runner or the store has no slot rows (this keeps E3b.28a on nodes without slots); otherwise it is accepted, and nothing is reserved. The create answer carries `workspace_min_usable_bytes`.
- **Consent** (`installations.rs:736`).
  - For a workspace installation, read `SlotView::candidates(min)`. `Unknown` means no read since start: 503 `runner_unavailable`, nothing committed.
  - Pass the candidates to `consent_installation`. `WorkspaceUnavailable` is 409 `workspace_unavailable`, nothing committed.
  - The stored response is `{"state":"active","workspace":null}`.
- **`confirmed()`** (`:826`). After the key step, for a workspace installation, under the slot lock, it finishes the owner's row for this generation exactly as the reconcile's `reserved` column does.
  - The answer's `workspace` is replaced from the row: `assigned` gives `{slot, usable_bytes}`.
  - Still `reserved` (the runner was unreachable) is 503 `runner_unavailable`, "consent recorded; send the request again". The resend, or the reconcile, finishes it.
  - No row, because every candidate failed its check, is 200 with `workspace: null`. The installation is `active`, and reserve on demand gives it a slot once one is free. This is the same pattern the key enable uses.

#### 3.6.4 Scheduler and launch

`Candidate` (`scheduler.rs:139`) gains `workspace: Option<WorkspaceMount>`. In `candidate()`, replacing `:241-245`:

| The owner's row for the job's generation | Result |
|---|---|
| `assigned` | `Some(WorkspaceMount { slot, mode })`, with the mode from this installation |
| `reserved` | `Ok(None)`: the job stays pending until the reservation is finished |
| none, `wipe_pending`, `quarantined` | New `Refused::Workspace`, leading to `fail_job_workspace_unavailable` |

`launch.rs:241` sends `launch.workspace`. A create refused 409 `workspace_mismatch`:

- quarantines the slot under the slot lock. The owner is kept when the field is a `SlotProblem` other than the marker ones and the marker matched (the controller re-reads `info()` to decide); every other case clears it;
- expires the lease with `ExpiryCause::WorkspaceRefused`.

`refusal_counts` (`:246`) excludes `workspace_mismatch`.

#### 3.6.5 Administrator routes (`api/workspace.rs`, merged into the loopback router)

| Route | Does | Answers |
|---|---|---|
| `GET /api/v1/workspace/slots` (Plan) | Every row, joined with the last runner read | `SlotListResponse` |
| `POST /api/v1/members/{pk}/wipe-workspace` (contract) | Body `WipeWorkspaceRequest`. Without `quarantined`: the slot is the member's `wipe_pending` row (`slot` optional; if given it must match). With `slot` and `quarantined: true`: that slot must be `quarantined`, and `pk` must be its kept owner or its quarantine marker's owner | `WipeWorkspaceResponse` |
| `POST /api/v1/workspace/slots/{slot}/wipe` (Plan) | Body `{operation_id, quarantined: true}`: `quarantined` → `free`, whoever the marker names, including no one | `WipeWorkspaceResponse` |
| `POST /api/v1/workspace/slots/{slot}/reinstate` (Plan) | `quarantined` → `assigned`, when the runner's marker for the slot equals the row's kept pair or quarantine marker, the runner reports no problem and no wipe, and the store's guard holds | `ReinstateSlotResponse`; 409 `workspace_mismatch` otherwise |

The wipe sequence for both wipe routes (D06: intent first). **No controller lock is held during the runner call**, which can last 30 minutes:

1. Owner lock (if the row has an owner), slot lock. Refuse 409 `conflict` if the slot is in `App::wiping` (a `std::Mutex<HashSet<String>>`). `begin_wipe`; a replay returns the stored response. Add the slot to `App::wiping`. Release both locks.
2. Runner `wipe` with `expect` = the row's pair (wipe pending) or `None` and `quarantined: true`.
3. Retake the owner lock and the slot lock, re-read the row, apply the effect below, remove the slot from `App::wiping` (also on every early return, through a drop guard), release.
4. Map the runner's answer:

| Runner answer | Controller effect | Administrator sees |
|---|---|---|
| 200 | `finish_wipe` records the response | 200 `WipeWorkspaceResponse` |
| `workspace_in_use` | Nothing changes, though `wipe_begun_at` may already be set | 409 `workspace_in_use` |
| `workspace_mismatch` | `quarantine_slot` with a NULL owner, cause `marker_mismatch`, the runner's marker kept in the reason | 409 `workspace_mismatch` |
| `workspace_wipe_incomplete` | Nothing changes | 409 with `errors` = `WipeBlockedEntry` list |
| `wipe_running`, or unreachable | Nothing changes | 503 `runner_unavailable`: "the wipe may still be running; send the same request again" |

Reinstate takes the owner lock of the identified owner, then the slot lock, and holds them over one `info()` call (10 s timeout). Consent's finishing step (§3.6.3) holds the owner lock and the slot lock over one `reserve` call, bounded by `RESERVE_TIMEOUT`.

#### 3.6.6 Member view, invitations, redemption

- `GET /api/v1/members/{pk}` (`api/lifecycle.rs:363`): `workspace` is the member's row for the current generation, or else the most recent non-free row in `workspace_slots_naming(pk)`, as `WorkspaceView`.
- Issue (`api/members.rs:209-258`) and redeem (`api/tenant.rs:170-207`): `evidence_for(key)`. `Unknown` while the store has at least one slot row is 503 `runner_unavailable`; `Unknown` with no rows is `Absent`. The store refusal `WorkspacePresent` is 409 `workspace_present`.

### 3.7 Client (`stratum-node-cli`, published)

| Command | Route | Output and exit |
|---|---|---|
| `stratum app install … --workspace read\|write` (exists) | create, consent | **After any 503 at consent** (`runner_unavailable` or `signer_unavailable`) the client reads `GET /api/v1/installations/{id}` and never removes the grants on a 503: `active` means consent is recorded, so it keeps the grants, says "consent recorded; the node is still preparing the workspace (or key); run `stratum app install` again with the same operation ID", exit 45 (or 46); `pending_consent` means nothing was committed, so it keeps the grants and says to resend, exit 45. Only a 4xx refusal of consent removes what was written. Before asking: "Workspace: write, at least N bytes usable; the exact size is given after consent. Workspaces are not backed up, and the operator can read them." After consent: "workspace slot1: N bytes usable"; for `workspace: null`: "no workspace slot could be prepared now; the node assigns one when a slot is free, and jobs that need it fail until then", exit 0 |
| `stratum member show <did>` (exists) | member view | Gains a `workspace` line: slot, state, usable bytes |
| `stratum member wipe-workspace <did> [--slot <slot>]` | members route | "wiped slot1: 1234 entries removed". The request uses `post_with_timeout` of 40 min |
| `stratum member wipe-workspace --slot <slot> --quarantined [<did>]` | slot route without a DID; members route with one | As above |
| `stratum workspace list` (Plan) | `GET /api/v1/workspace/slots` | One line per slot: slot, state, owner, generation, usable, runner marker, problem, `wipe begun` |
| `stratum workspace reinstate <slot>` (Plan) | reinstate route | "slot1 is assigned to <did> generation 3" |

Exit 45's text (`exit.rs:49`) becomes: "Server error `runner_unavailable`: the node's runner could not be reached or refused. An approval stored nothing; a consent may have been recorded, and the client says which." New exit codes (`exit.rs`): **47** `workspace_present` ("the key's earlier workspace has not been wiped"), **48** `workspace_in_use`, **49** `workspace_wipe_incomplete` (prints each blocked entry), **50** `workspace_mismatch`. `stratum invite create` and `stratum join` map `workspace_present` to 47. Every command honours `--json`.

### 3.8 The fake engine (`stratum-fake-docker`)

- After the existing `--lease-dir <source>` (`engine.rs:645`), append `--workspace-dir <source>` when a bind targets `/workspace`, and `--report <source>` when a bind targets `/run/stratum-wipe/report.json`. The literals are duplicated, and a runner integration test fails if they drift.
- A bind source that is a regular file is accepted when it exists, and refused when missing, as directories are.
- A new control route, `POST /_fake/v1/inject-env {"name_contains": str, "env": [str]}`, adds environment entries to the next create whose name contains the string. The e2e wipe kill point uses it to set `STRATUM_WIPE_STOP_AFTER`.
- The images in e2e: `--image <wipe image id>=<path to stratum-runner-fake-slots>`.

### 3.9 Compose, Dockerfile, host script

- **`deploy/tenant-compose.workspace.yml`** (new override, used as `-f tenant-compose.yml -f tenant-compose.workspace.yml` only on a node with slots):
  - It adds `labels: {org.stratum.runner: ${STRATUM_NODE_DID}}`.
  - It adds a long bind of `${STRATUM_WORKSPACE_ROOT:?…}` at `/run/workspaces`, read-write, `bind: {create_host_path: false, propagation: rslave}`.
  - It restates `command` as the base command plus `--workspace-root /run/workspaces --workspace-source ${STRATUM_WORKSPACE_ROOT} --slots=${STRATUM_SLOTS:?…}`.
  - The label is also added to the base file. It is harmless there, and lets a slot-less runner be upgraded later.
- **Compose test** (`crates/stratum-e2e/tests/e2e/compose.rs`):
  - the override's `command` equals the base `command` plus exactly those flags;
  - the workspace bind is long-form with `create_host_path: false` and `propagation: rslave`;
  - no service of the node project mounts the workspace root;
  - no `RUN … cargo … build` line in `deploy/Dockerfile` carries `--features` or `--all-features`.
- **Dockerfile:** unchanged.
- **Host script and READMEs:**
  - `undo`, before removing `markers/`, when no slot marker remains: delete `markers/reports/*.json` and `markers/.tmp-*`, then `rmdir markers/reports`.
  - `add-slots` ends by printing the `STRATUM_SLOTS` value and "restart the tenant project with the workspace override".
  - The overhead line also prints the overhead in bytes.
  - `deploy/host/README.md` and `deploy/README.md`: `STRATUM_WORKSPACE_ROOT`, `STRATUM_SLOTS`, the override, and that `--usable-size` must equal `limits.workspace_bytes_per_tenant`.

---

## 4. Contract tensions and gaps

### 4.1 Resolved here: proposed rows for "Contract changes"

Each row is written for the contract's table: change, then why.

| # | Change | Why |
|---|---|---|
| 1 | A quarantined slot keeps its owner and generation only when it was `assigned`, its marker matches, and a filesystem check failed; every other quarantine clears them and keeps the marker's identity in the reason. Re-admission reads both | The foreign key forbids an owner the restored store lacks, and `UNIQUE (owner, generation)` would block a replacement slot. Schema v4 is released |
| 2 | The reconcile also reserves a slot for an owner with an active workspace installation and no slot in its generation, and finishes any reservation; consent remains the only place that refuses 409 | A quarantine after consent, or a restore, would otherwise leave an installation without a slot for ever |
| 3 | Consent with a workspace answers 503 `runner_unavailable` after committing while the slot is not yet assigned, as for the key enable; if every candidate fails its check the answer is 200 with `workspace: null` | The reservation must be in the consent transaction; the runner's check can only come after |
| 4 | A job whose owner has no `assigned` slot stays pending while the slot is `reserved`, and is otherwise `failed` with outcome `workspace_unavailable` without a lease; a create refused `workspace_mismatch` quarantines the slot and fails the job without counting the attempt | A refused workspace must be visible to the owner and must not clog the scheduler |
| 5 | The administrator can reinstate a quarantined slot whose marker and filesystem match (`quarantined → assigned`, `workspace.reinstated`) | Otherwise a slot unmounted at boot could only be wiped, destroying the member's data for a fault of the host |
| 6 | Administrator routes `GET /api/v1/workspace/slots`, `POST /api/v1/workspace/slots/{slot}/wipe`, `POST /api/v1/workspace/slots/{slot}/reinstate`; client `stratum workspace list` and `reinstate`; `wipe-workspace --slot <slot> --quarantined` without a DID uses the slot route | "After reading what the marker names" needs a route that shows it, and a quarantined slot may name no member |
| 7 | `workspace_present` refuses an admission while any row or marker names the key, in any generation, in a blocking state or with an unfinished wipe; markers come from the controller's last runner read since start, and with slot rows present and no read yet the answer is 503 `runner_unavailable` | After a restore the store's generation can be behind the marker's, so "earlier generation" cannot be decided by number |
| 8 | Purge moves a `reserved` slot of the purged generation to `wipe_pending` as well as an `assigned` one | A crash between reservation and marker followed by removal leaves a reserved slot that may hold a marker |
| 9 | New codes `workspace_mismatch` 409 and `workspace_wipe_incomplete` 409; job outcome `workspace_unavailable`; client exit codes 47 to 50 | The administrator needs to tell a wrong marker from a blocked wipe, and the owner a refused workspace from a failed run |
| 10 | Runner wire: the reserve body carries `min_usable_bytes`; the wipe body carries the expected marker or `quarantined`; `SlotInfo` gains `wiping` and `problem`; the marker records the node, the sizes and `wipe_begun_at`; `org.stratum.slot`, `org.stratum.role` and `org.stratum.runner` labels | The configured size lives in the controller; a wipe must refuse the wrong data; a half-wiped slot must be visible |
| 11 | "Empty" means no entry but a root-level `lost+found` directory not owned by tenant-mapped 65532; the wipe leaves that entry | `mkfs.ext4` creates it owned by host root; neither the job nor the wipe can read or remove it. The host script already ignores it |
| 12 | The check container also reports the slot's filesystem as the tenant daemon resolved it; a difference from the runner's view refuses the reservation | The runner's and the daemon's mount namespaces could disagree; only a container sees what a job would see |
| 13 | A `free` slot that fails a filesystem check or is below `workspace_bytes_per_tenant` is not offered, and is not quarantined | Quarantine needs an administrator; a free slot holds nothing to protect |
| 14 | The wipe or check container's result is a report file under `<workspace root>/markers/reports/`, made by the runner and bind-mounted as the container's second and last mount; the wipe stops at the first entry it cannot remove; the runner finds its own image by its hostname and the `org.stratum.runner` label | Logging is off; the runner cannot read inside a slot; the image must be the runner's own |
| 15 | The create answer carries `workspace_min_usable_bytes`; the client states it with "not backed up" before the member agrees, and the exact usable size after consent | "The client says so the first time … with the usable size": the exact size is only known once a slot is assigned |
| 16 | A wipe is one synchronous call of up to 30 minutes; a repeated call attaches to the running wipe container; the store's `workspace.wipe.begun` is written once per wipe | Deleting many files takes time; idempotence is by slot |
| 17 | `limits.workspace_bytes_per_tenant` takes values from 64 MiB (the host script's floor) to 1 TiB | E3b.32 needs a ceiling; the contract gives a default only |

### 4.2 Not changed, but worth stating

- A wipe after a crash reports only the entries removed by the run that finished.
- The contents of `lost+found` after an `fsck` cannot be seen by the wipe; the host script's `slot_holds_data` sees them as root.
- After a restore onto a store with no slot rows, an invitation can be issued before the first reconcile; the slot is quarantined at that reconcile and nothing is inherited.

### 4.3 Owner-level (irreversible or touching the host)

1. **Approve host item 7 on the target host for the trial**, with the slot count and size. The recommendation is the contract's: 3 slots of 1 GiB usable for the trial project, about 3.5 GiB of disk held. It writes three mount units under the system unit directory and three image files.
2. **After the trial, keep or delete the trial slots** (E3b.37a: "as the owner decides"). Once wiped, `undo` deletes the images and units; that is reversible only by running `add-slots` again.

The operator's own node's slots (8 × 10 GiB) are not needed for acceptance and stay deferred.

---

## 5. The wipe, implemented safely

### 5.1 Where it runs and why it is confined

`stratum-runner wipe-slot` runs in the one-off container of §3.5.6, as 65532 with no capabilities, read-only root, no network, only the slot and the report file mounted. So even a wrong walk can only delete what 65532 may delete inside that one slot. The runner refuses to start it while any container of the slot's owner, or any container mounting the slot, exists, so nothing writes to the slot while it runs.

### 5.2 The walk (`crates/stratum-runner/src/wipe/walk.rs`)

Copy the primitives of `crates/stratum-controller/src/poddata.rs` into the runner and keep their invariants: `meta_at` (`statx` with `MNT_ID`), `open_dir_at` (`O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`), `list` (`Dir::read_from`), the frame stack with `..` climb checked by device and inode, and the thread-local seam. The purge code stays untouched: changing it would reopen E3a.18. A later step may merge the two into one crate. Differences from purge:

1. **Root.**
   - `statx(CWD, "/workspace", AT_SYMLINK_NOFOLLOW)` must be a directory owned by `getuid()`; if its mode lacks `0o700`, `chmodat` to `mode | 0o700`.
   - Then open it, and `fstat` must show the same device and inode.
   - The root's mount ID must be known, or nothing is deleted (blocked `mount_id_unavailable`), as purge refuses.
2. **Each entry**, relative to its parent's descriptor:
   - `statx` with no-follow. `NOENT`: done.
   - On another mount: blocked `mount_point`. Mount unknown: blocked `mount_id_unavailable`.
   - At the root, a directory named `lost+found` not owned by `getuid()`: kept, not counted.
   - Not a directory, including a symbolic link, FIFO or socket: `unlinkat(0)`. This removes the link, never its target, and needs only write and search on the parent, which is ours.
   - A directory owned by `getuid()`:
     - Repair: if `mode & 0o700 != 0o700`, `chmodat(parent, name, mode | 0o700, AtFlags::empty())`.
     - Open it with `openat2(parent, name, RDONLY | DIRECTORY | CLOEXEC, RESOLVE_NO_SYMLINKS | RESOLVE_NO_XDEV | RESOLVE_BENEATH)`, falling back to `open_dir_at` on `ENOSYS` or `EPERM` (an old kernel or a seccomp profile). `EXDEV` is blocked `mount_point`; `ELOOP` or `ENOTDIR` means it was swapped, so unlink the name.
     - `fstat` must match the examined device and inode, else blocked `changed`.
     - Descend.
   - A directory not owned by us: `unlinkat(AT_REMOVEDIR)` (succeeds when empty); otherwise blocked `not_owned`.
   - After a directory's entries are gone: climb, then `unlinkat(parent, name, AT_REMOVEDIR)`.
3. **Stop at the first blocked entry.** Write the report with that entry, `fsync` the root, exit 0. On success: `fchmod(root, 0o700)`, `fsync` the root, write the `emptied` report, exit 0. Exit non-zero only when no report could be written.

**Why following a link in `chmodat` is safe here.** rustix 1.1.6 refuses `SYMLINK_NOFOLLOW` for `chmodat`. The entry has just been shown by a no-follow `statx` to be a directory owned by us, and no other process writes to the slot (the runner's in-use refusal). Even if the name were swapped for a link in between, the chmod would act on something reachable from inside the container. Its root is read-only, the slot is the only writable tree, and 65532 without `CAP_FOWNER` can change the mode only of files it owns. The reopen-and-compare then refuses to descend.

**Fixed descriptors.** At most the current directory, its parent while climbing, and the root are open at any depth, as in purge (`poddata.rs:631-700`).

**Crash and rerun.** Each removal is a single syscall, and the marker keeps `wipe_begun_at` until the runner sees `emptied`. A kill at any point leaves a slot that a second run empties.

### 5.3 `check-slot`

It modifies nothing.

- It opens `/workspace` without repairing it. An unreadable root reports `entries: null`, which the runner treats as not empty.
- It lists the root, excluding the `lost+found` rule above.
- It `fstatfs`es the root and writes the check report.

### 5.4 How the hard cases are tested without privileges here

| Case | Test here (unprivileged user, no mounts possible) | Real check |
|---|---|---|
| Symbolic link | Plant links to a file and a directory in a sibling temporary directory; the wipe removes the links and both targets are intact | Host trial, planted by the probe |
| Directory made unreadable by its owner | `chmod 000` a directory holding files and a subdirectory, `chmod 0100` another, a file `chmod 000`; all removed. Skipped with a message when run as root, since root bypasses permissions | Host trial |
| Nested mount | The seam `seam::own_mount((dev, ino))` marks a planted directory as its own mount: the walk reports it blocked `mount_point`, nothing beneath it is touched, its ancestors stay. A read-only test calls `examine` on `/` and `proc` and sees `mount_point` (as `poddata.rs:771-791`); it never walks `/` | Host trial: root mounts a tmpfs inside the slot (§8, step 9) |
| No mount IDs | `seam::hide_mount_ids()`: nothing deleted, blocked `mount_id_unavailable` | — |
| `lost+found` of another owner | Seam `seam::foreign_owner((dev, ino))`: kept and not counted; an owned `lost+found` is removed | Host trial (the real one exists) |
| Crash and rerun | Walk hook per stage, as purge's `DeleteStage`; stop at each, rerun, empty. e2e: `STRATUM_WIPE_STOP_AFTER` through the fake | Host trial: kill the wipe container from the host shell |
| Depth | A 10 000-deep chain; the count of `/proc/self/fd` entries during the walk stays under a fixed bound | — |

---

## 6. Waves and ownership

The waves are: 0 (shared types and store, two engineers), 1 (four engineers in parallel), 2 (end to end here, two engineers), 3 (host trial), 4 (review and fixes), 5 (release `0.1.0-alpha.5`, lead only). No file has two owners in one wave.

### 6.1 Wave 0

| Part | Owns (files) | Delivers |
|---|---|---|
| **0a: types, config, wire, wiring** | `crates/stratum-node-core/src/{error_code.rs, installations.rs, workspace.rs (new), lib.rs}`; `crates/stratum-node-config/src/{schema.rs, config.rs}`, `crates/stratum-node-config/tests/validation.rs`; `crates/stratum-work-wire/src/{runner.rs, testing.rs}`; `crates/stratum-runner/Cargo.toml` (the `[[bin]]`), `crates/stratum-runner/src/{lib.rs, main.rs}` (subcommand dispatch, flag parsing into `RunnerConfig`), `src/wipe/mod.rs` and `src/slots/mod.rs` (final public signatures, `todo`-free bodies that return a "not built" refusal), `src/bin/fake_slots.rs` (compiling stub); controller `server.rs` (`slots`, `slot_lock`), `api/mod.rs` (merge `api::workspace::router`), `work/mod.rs` (`mod slots`), `work/slots.rs` and `api/workspace.rs` (signatures, routes answering 404); test-target files: `crates/stratum-controller/tests/step3b3/main.rs` declaring `slots`, `api` (each created holding module documentation only); `crates/stratum-runner/src/tests/mod.rs` gaining `mod slots;` and an empty `src/tests/slots.rs`; `crates/stratum-e2e/tests/e2e/main.rs` gaining `mod step3b3_workspace; mod step3b3_restore;`, with both files created holding module documentation only | §3.1, §3.2, §3.3, the stubs; **E3b.32** (`e3b_32_workspace_bytes_per_tenant_has_the_contract_default_floor_and_ceiling`, `e3b_32_workspace_bytes_per_tenant_changes_the_public_hash`); rustdoc for every new public item; `cargo doc --no-deps -p stratum-node-core -p stratum-node-config` with no warnings |
| **0b: store** | `crates/stratum-store/src/{slot.rs (new), installation.rs, membership.rs, lifecycle.rs, job.rs, lease.rs, audit.rs, error.rs, lib.rs}`; `crates/stratum-store/tests/acceptance/{slots.rs (new), main.rs}` | §3.4, with the store tests named in §7 |

No `Cargo.toml` dependency changes are needed (rustix already has every call). The exit criterion is the 3b-2 one: `cargo clippy --workspace --all-targets --locked -- -D warnings`; `cargo test -p stratum-node-core -p stratum-node-config -p stratum-store -p stratum-work-wire`; `cargo build -p stratum-runner --features fake --bin stratum-runner-fake-slots`.

### 6.2 Wave 1: four engineers

| Engineer | Owns | Builds | Delivers (tests, §7 names) |
|---|---|---|---|
| **A: runner service** | `crates/stratum-runner/src/{slots/**, service.rs, server.rs, profile.rs, validate.rs, backend.rs, docker.rs, main.rs, bin/fake_slots.rs, fake.rs}`; `src/tests/{slots.rs, profile.rs}`; `tests/slots.rs` (new). `slots/**` includes `slots/marker.rs` and `slots/probe.rs` | §3.5 except `wipe/**`: flags and start checks, marker, `SlotProbe` real and fake, reserve, wipe orchestration and in-use check, one-off spec and `cmd`, self image, create with a slot, info, `entry()` changes | E3b.28 runner half, E3b.29 runner half, E3b.13 rerun with a slot |
| **W: wipe walk and fake engine** | `crates/stratum-runner/src/wipe/**`; `crates/stratum-fake-docker/**`; `crates/stratum-e2e/tests/e2e/support/{work.rs, binaries.rs}` | §5 (walk, `wipe-slot`, `check-slot`, report writer, seams, the `fake`-only stop hook); §3.8; the e2e `WorkStack` with a workspace root, fake slot facts and the fake-slots runner | E3b.29 walk tests; the fake's own tests for file binds and argument appending |
| **B: controller** | controller `work/{slots.rs, scheduler.rs, launch.rs, runner.rs, reconcile.rs (the call line)}`, `api/{installations.rs, workspace.rs, members.rs, tenant.rs, lifecycle.rs}`, `runner_client.rs`, `convert.rs`; `tests/step3b3/{slots.rs, api.rs}`; the E3b.6 route inventory in `tests/step3b2/api.rs` | §3.6 | E3b.28 and E3b.29 controller halves |
| **C: client and deployment** | `crates/stratum-node-cli/src/{lib.rs, main.rs, exit.rs, error.rs, app.rs, admin.rs, lifecycle.rs, join.rs, workspace.rs (new)}`, `tests/workspace.rs` (new); `deploy/tenant-compose.yml`, `deploy/tenant-compose.workspace.yml` (new), `deploy/README.md`, `deploy/host/{stratum-host.sh, README.md}`; `crates/stratum-e2e/tests/e2e/compose.rs` | §3.7, §3.9 | Client tests per command and exit code (scripted node), including `e3b_28_a_503_after_a_recorded_consent_keeps_the_grants_and_exits_45` and `e3b_28_a_503_before_consent_was_recorded_keeps_the_grants_and_asks_for_a_resend`; Compose and Dockerfile tests |

A and W meet only at `stratum_runner::wipe::{wipe_main, check_main, CheckReport, WipeReport}`, whose signatures wave 0 fixes. B builds against `ScriptedRunner`. C builds against a scripted controller.

### 6.3 Wave 2: end to end here (two engineers)

`step3b3_workspace.rs` and `step3b3_restore.rs` in `crates/stratum-e2e/tests/e2e/`. They use real binaries: `stratumd`, the gate, the signer, the pod server, the proxy, `stratum-runner-fake-slots` and `stratum-fake-docker`. The fake runs the probe as a job and `stratum-runner-fake-slots wipe-slot|check-slot` as one-off containers on temporary directories. This proves routing, markers, quarantine, wipe, re-admission and recovery. It does not prove ext4, mount isolation or `ENOSPC`, which is wave 3.

### 6.4 Waves 3 to 5

Wave 3 is §8, run by the lead from the host shell. Wave 4 is one independent review over the full diff, with fix briefs per crate. Wave 5:

1. Bump to `0.1.0-alpha.5`.
2. Publish `stratum-node-core`, `stratum-node-config` and `stratum-node-cli`.
3. Run `deploy/refresh-lock.sh`.
4. Run the Step 1 release checks.

---

## 7. Expectations: tests and where they run

"Unit" means crate tests with fakes; "Here" means e2e against the fake engine in this container; "Host" means the target host.

| ID | Unit (owner: test names) | Here (wave 2) | Host (wave 3) |
|---|---|---|---|
| **E3b.28** | 0b: `e3b_28_two_owners_consenting_at_once_never_share_a_slot`, `e3b_28_consent_with_no_free_slot_is_workspace_unavailable_and_commits_nothing`, `e3b_28_consent_reuses_the_owners_slot_in_the_same_generation`, `e3b_28_assign_needs_that_owners_reservation`, `e3b_28_suspension_and_removal_keep_the_slot_assigned`, `e3b_28_quarantine_keeps_the_owner_only_for_a_filesystem_fault_of_an_assigned_slot`, `e3b_28_every_slot_transition_is_audited_and_a_failed_guard_writes_nothing`. A: `e3b_28_reserve_checks_mount_ext4_owner_and_emptiness_then_writes_the_marker`, `e3b_28_reserve_is_idempotent_for_the_same_owner_and_generation`, `e3b_28_reserve_refuses_another_owners_marker`, `e3b_28_a_slot_below_the_minimum_is_refused_without_a_marker`, `e3b_28_create_mounts_the_slot_only_when_the_marker_matches`, `e3b_28_create_refuses_an_unmounted_non_ext4_or_resized_slot`, `e3b_28_the_slot_is_read_only_unless_the_mode_is_write`, `e3b_28_info_reports_markers_problems_and_wiping`, `e3b_28_a_marker_is_never_torn_by_a_crash_mid_write`, `e3b_28_a_daemon_view_that_differs_refuses_the_reservation`, `e3b_13_the_slot_is_the_only_added_bind_mount`. B: `e3b_28_consent_reserves_and_assigns_a_slot`, `e3b_28_consent_answers_runner_unavailable_until_the_slot_is_assigned`, `e3b_28_a_crash_between_reservation_and_marker_is_finished_by_the_reconcile`, `e3b_28_a_failed_emptiness_check_quarantines_and_reserves_the_next_slot`, `e3b_28_a_job_gets_only_its_owners_assigned_slot_in_its_installations_mode`, `e3b_28_a_job_without_an_assigned_slot_fails_workspace_unavailable`, `e3b_28_an_unmounted_slot_is_quarantined_and_mounted_into_nobody`, `e3b_28_a_free_slot_with_a_marker_is_quarantined`, `e3b_28_an_assigned_slot_whose_marker_names_another_owner_is_quarantined`, `e3b_28_reinstate_returns_a_matching_slot_to_assigned`, `e3b_28_no_free_slot_at_consent_is_409` | `e3b_28_end_to_end_reserve_assign_mount_quarantine_and_reinstate`, `e3b_28_restore_quarantines_a_free_slot_holding_a_marker`, `e3b_28_restore_quarantines_a_slot_assigned_to_another_owner` | Fill to `ENOSPC` within 1 % of the reported usable size, the other slot and the host unaffected; unmounted slot quarantined; restore quarantines |
| **E3b.29** | 0b: `e3b_29_wipe_is_refused_unless_wipe_pending_or_quarantined_with_the_option`, `e3b_29_purge_moves_the_slot_to_wipe_pending`, `e3b_29_readmission_is_workspace_present_at_issue_and_redemption` (each blocking state, an unfinished wipe, a quarantine marker, evidence `Present`), `e3b_29_a_finished_wipe_frees_the_slot_and_answers_a_replay`. W: `e3b_29_a_symbolic_link_is_removed_and_its_target_kept`, `e3b_29_a_directory_made_unreadable_by_its_owner_is_repaired_and_removed`, `e3b_29_a_nested_mount_is_not_crossed_and_is_named`, `e3b_29_proc_is_refused_as_a_mount_point`, `e3b_29_without_mount_ids_nothing_is_deleted`, `e3b_29_another_owners_lost_and_found_is_kept_and_not_counted`, `e3b_29_the_wipe_can_be_run_again_after_a_stop_at_each_stage`, `e3b_29_a_deep_tree_is_removed_with_a_fixed_number_of_descriptors`, `e3b_29_check_reports_emptiness_and_the_filesystem`. A: `e3b_29_wipe_is_refused_while_any_container_of_the_owner_exists_even_exited`, `e3b_29_wipe_is_refused_while_a_container_mounts_the_slot`, `e3b_29_the_wipe_container_runs_as_65532_with_only_the_slot_and_report_mounted`, `e3b_29_the_marker_records_the_wipe_before_anything_is_deleted`, `e3b_29_a_blocked_wipe_keeps_the_marker_and_names_the_entry`, `e3b_29_a_wipe_aimed_at_another_owners_marker_is_refused`. B: `e3b_29_wipe_route_refuses_unless_wipe_pending`, `e3b_29_a_quarantined_slot_needs_the_option`, `e3b_29_in_use_is_409_and_changes_nothing`, `e3b_29_a_wrong_marker_quarantines_the_slot`, `e3b_29_invitation_is_workspace_present_while_a_marker_names_the_key`, `e3b_29_no_runner_read_with_slot_rows_refuses_invitations_503`. C: `e3b_29_wipe_workspace_prints_the_result_and_maps_each_code` | `e3b_29_end_to_end_wipe_after_purge_with_planted_entries`, `e3b_29_a_wipe_stopped_mid_way_completes_on_the_rerun`, `e3b_29_rejoin_is_refused_until_the_wipe_is_done` | Wipe after purge, with an exited container present (refused), a nested tmpfs mount (refused, named), the planted link and unreadable directory, a killed wipe rerun, re-admission refused then allowed |
| **E3b.32** (workspace field) | 0a: the two tests in §6.1 | — | — |
| **E3b.36a** | — (no harness for the script; the three-attempt refusal is checked by reading `stratum-host.sh:1219-1241`) | — | `add-slots` output: each attempt, file size, usable size, overhead in bytes and per cent, for 3 slots at 1 GiB |
| **E3b.37a** | — | — | §8 entire |
| E3b.13, E3b.16 (rerun with a slot) | A: `e3b_13_the_slot_is_the_only_added_bind_mount`; W/e2e: the fake records the slot bind in the create body | the recorded create compared with `expected` | `normalise-profile` with the slot; the probe's `mountinfo` shows `/workspace` as ext4, `nodev,nosuid,noexec`, `rw` for write and `ro` for read, and no other slot |
| E3b.30 (slot transitions) | 0b, in the E3b.28 audit test | secret search unchanged | evidence search |

---

## 8. Host trial outline (E3b.36a, E3b.37a)

Run by the lead from the host shell, after the owner's approval (§4.3). Evidence goes to `docs/evidence/step-3/step-3b3-host-trial.md`, with hosts, users, UIDs and paths written as placeholders. Every step records the commands and outputs that the claims rest on.

0. **Before.**
   - Record the operator's node: container IDs, images, start times, restart counts, ports, mounts, volumes, networks.
   - Record the host's loop devices, the managed mount units, and the free space on the filesystem holding `<slot dir>`.
   - Fix or note the 3b-2 leftover lease directory, so `undo` can finish (risk 7).
1. **E3b.36a.**
   - `stratum-host.sh check` with the item 7 arguments: records "no slots".
   - `add-slots --slots 3 --usable-size 1GiB`: record every attempt line and the final lines.
   - `check` again: three healthy slots.
2. **Start.** First check: the runner starts with the workspace override and `propagation: rslave` (a rootless daemon can refuse that propagation on a source that is not a shared or slave mount). If it refuses, drop `rslave` from the override, record it, and from then on restart the runner after any remount of a slot (step 6 does so). Then run the trial node project with `limits.workspace_bytes_per_tenant` set to 1 GiB, and the tenant project with the workspace override, `STRATUM_SLOTS=slot0,slot1,slot2`. `stratum workspace list` shows three `free` slots with their usable sizes.
3. **Install.**
   - Approve the probe image with manifest `workspace: "write"`.
   - Tenant A installs with `--workspace write`, B with `--workspace read`. Record the size printed before consent and the slot printed after.
   - Run a third tenant C's consent while A's runs, as a concurrency observation; E3b.28's guarantee itself is the unit test.
4. **E3b.13 and E3b.16 with the slot.**
   - Run `normalise-profile` on A's and B's job containers.
   - The probe's `mountinfo` and `statfs` on `/workspace`: ext4, the expected size, `rw` for A and `ro` for B.
   - B's container shows no other slot and no lease directory but its own. A write attempt from B fails `EROFS`.
5. **Fill (E3b.28).**
   - A's probe writes 1 MiB blocks until `ENOSPC`. Measured: bytes written against the `usable_bytes` the runner reported, within 1 %.
   - B's slot `statfs` before and after, unchanged.
   - Free space on the host's `<slot dir>` filesystem before and after: unchanged apart from noise.
   - The operator's containers: unchanged.
6. **Unmounted slot (E3b.28).**
   - As root, stop C's slot's mount unit (restart the runner afterwards if step 2 fell back from `rslave`). Within 30 s `workspace list` shows the slot `quarantined` with its owner kept, cause `not_mounted`.
   - C's next job is `failed` `workspace_unavailable`.
   - As root, the directory beneath is empty.
   - Start the unit, then `stratum workspace reinstate`. C's job runs.
7. **Restore (E3b.28).**
   - Take a backup while `slot2` is free.
   - D consents, gets `slot2`, and writes a file.
   - Restore the backup into the trial node and start it. `slot2` is `quarantined`, owner NULL, cause `marker_on_free_slot`, and the marker names D. No job mounts it.
   - `wipe-workspace --slot slot2 --quarantined` frees it.
8. **Plant (E3b.29).** B's probe, run as a write-mode installation of B's for this step, plants in B's slot: a symbolic link to a file outside the slot, a directory `chmod 000` with files in it, a file `chmod 000`.
9. **Wipe after purge (E3b.29).**
   - Suspend B, remove B, purge B. The slot is `wipe_pending`.
   - Invite B again: 409 `workspace_present`.
   - With B's exited container still listed: `wipe-workspace` gives 409 `workspace_in_use`. Let the reconcile remove it.
   - As root, mount a tmpfs at a directory inside B's slot. `wipe-workspace` gives 409 `workspace_wipe_incomplete`, naming that directory.
   - As root, unmount it.
   - Start `wipe-workspace` and, from the host shell as the tenant daemon user, kill the wipe container part way. Rerun: `wiped slot1: n entries removed`.
   - Afterwards: the link's target is intact; `lost+found` remains; the marker is gone.
   - Invite B again: accepted.
10. **E3b.33 for the runner.** `docker inspect` of the runner shows the workspace root as the only new mount. No service of the node project mounts it.
11. **Secret search** over every evidence file, as in 3b-2.
12. **Teardown.**
    - Withdraw every installation, remove and purge every trial member, wipe every slot.
    - `workspace list` shows all `free`, and the markers directory holds no marker.
    - Stop both projects.
    - Run `undo` for the trial project, slots included or not as the owner decided (§4.3).
    - Remove the trial checkout, keys and working files.
    - Record the operator's node again and compare it with step 0.
    - List what was removed and what was kept.

Measured and recorded: the per-slot sizes and overhead (E3b.36a); the `ENOSPC` point; the time from unmount to quarantine; the wipe's `entries_removed` and its duration; the time from the restored node's start to quarantine.

---

## 9. Risks

| # | Risk | How it goes wrong | What catches it |
|---|---|---|---|
| 1 | **A wipe deletes the wrong data** | A wrong slot path; a wipe of an unmounted slot; a marker of another owner; crossing a mount; following a link | The wipe body's expected marker and the runner's refusal (`e3b_29_a_wipe_aimed_at_another_owners_marker_is_refused`); the probe before any wipe; the one-off container's single slot mount (`e3b_29_the_wipe_container_runs_as_65532_…`); the walk tests of §5.4; host step 9 |
| 2 | **A job writes to the host filesystem under an unmounted slot** | The runner's mount namespace and the daemon's disagree; `propagation` missing; a check skipped on create | The probe at every create (`e3b_28_create_refuses_an_unmounted_…`); the daemon-view check at reservation; the Compose test for `rslave`; host steps 4 and 6 |
| 3 | **A half-wiped or quarantined slot is mounted** | The marker's `wipe_begun_at` ignored; the scheduler sends a mount for a non-`assigned` row | `e3b_29_the_marker_records_the_wipe_before_anything_is_deleted`; create's marker check; the scheduler table in §3.6.4 |
| 4 | **A restore hands data to the wrong member** | The reconcile skips a case | The matrix of §3.6.2 tested row by row; both restore e2e tests; host step 7 |
| 5 | **The `fake` feature reaches a shipped binary** | A `--features` in the Dockerfile; a dependent enabling it | The Dockerfile test (§3.9); `required-features` on the fake binary; nothing depends on `stratum-runner` |
| 6 | **Lock order** | The slot lock taken before an owner lock, or `Core` held across a runner call | The order in §3.6.1 repeated in B's brief; `clippy::await_holding_lock` under `-D warnings` |
| 7 | **Teardown cannot finish** | A finished lease's directory left in the lease bridge (3b-2 trial), or runner scratch left in `markers/` | The host script's `undo` change (§3.9); fix the lease directory removal before wave 3, or remove it by hand and record that |
| 8 | **Published API breaks** | `ErrorCode::ALL` length, new struct fields | Release at `0.1.0-alpha.5` with rustdoc; `cargo doc --no-deps` without warnings |
| 9 | **`rslave` refused by the rootless daemon** | The runner does not start with the override, or starts without seeing a slot remounted later | Trial step 2 checks it first; fallback: no `rslave`, and a runner restart after any remount, which the reconcile then sees. The probe and the daemon-view check keep a job from writing beneath an unmounted slot either way |
| 10 | **Slot file names leak into the audit** | Names of tenant files written into an audit record | Rule in §3.4; the E3b.30 secret search extended with a canary file name planted in a slot during e2e |

---

## 10. Additions to the shared-checkout rules (3b-2 plan §9)

- The wave-0 owner alone edits `crates/stratum-runner/Cargo.toml`, `crates/stratum-runner/src/lib.rs` and `main.rs`'s subcommand list; A then owns `main.rs`'s `serve` flags.
- Every test that changes permissions restores them in a drop guard, so a failed test leaves a removable temporary directory.
- No test walks, wipes or chmods anything outside its own temporary directory; the only real-mount test is the read-only `/proc` one.

---

## 11. Amendments at plan lock (these override the sections they name)

An outside review of the design before lock raised eight points. Four were already covered (the per-slot busy flag and owner turn fence a create against a wipe; a reserve never overwrites another marker; images are preallocated; a rerun attaches to a running wipe container). Four change the plan:

| # | Overrides | Change | Why |
|---|---|---|---|
| A1 | §5.2, step 2, "Repair" and the paragraph "Why following a link in `chmodat` is safe here" | Permission repair goes through a verified descriptor, not a name. Open the entry with `O_PATH \| O_NOFOLLOW \| O_DIRECTORY \| O_CLOEXEC` (needs no permission on the entry), `fstat` it and require a directory owned by `getuid()` with the device and inode the no-follow `statx` showed, then change the mode through `/proc/self/fd/<n>` (`chmodat(CWD, "/proc/self/fd/<n>", mode \| 0o700, AtFlags::empty())`), which reaches exactly that inode. The same for the slot root. If `/proc/self/fd` cannot be used, the entry is blocked `repair_unavailable`; there is no fallback to a chmod by name | A no-follow `statx` followed by a following chmod leaves a window; the descriptor closes it without relying on "nobody else writes" |
| A2 | §5.2, step 2, the `openat2` fallback | After any open of a directory, by `openat2` or by the fallback, `statx` the opened descriptor (`AT_EMPTY_PATH`, `MNT_ID`) and require the root's mount ID; else blocked `mount_point`. An unknown mount ID is blocked `mount_id_unavailable` | Comparing device and inode does not show a bind mount of the same filesystem |
| A3 | §5.2, step 3 | Before the `emptied` report is written, `syncfs` the slot root's descriptor; a failure is reported as blocked `sync_failed` and the marker stays | The runner deletes the marker on `emptied`; the deletions must be on disk first, or a crash could bring entries back under a slot the store calls free |
| A4 | §3.5.2, §3.5.3, §3.3 | The marker also records the filesystem's identity, `fsid` (the two words of `f_fsid` from `fstatfs`, as 16 hex), when the reservation is made, and `SlotProblem` gains `FilesystemChanged`: at every later use the slot's `fsid` must equal the marker's. Engineer A adopts this only if rustix exposes `f_fsid` without `unsafe`; if it does not, A reports that and the field is left out | The probe otherwise shows only the properties of a slot, so a different ext4 filesystem of the same size mounted in its place would pass |

Added to the contract's accepted limits rather than changed: after an `fsck`, recovered files in a slot's `lost+found` are visible only to host root; neither the emptiness check nor the wipe can see or remove them, and the host script's `slot_holds_data` is what reports them.

Wave 0 note: part 0b changes the signatures of `consent_installation`, `NewInvitation` and `Admission`. 0b also makes the mechanical edits to their callers in `stratum-controller` so the workspace compiles (an empty slot list, `WorkspaceEvidence::Absent`), and lists each one for engineer B. 0a does not touch those caller files.
