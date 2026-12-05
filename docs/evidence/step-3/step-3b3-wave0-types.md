# Step 3b-3 wave 0, part 0a: types, config, wire, wiring

Date: 2026-12-05. Baseline `99714cf`. Plan: [`step-3b3-plan.md`](step-3b3-plan.md) §3.1 to §3.3 and the stubs of §6.1, with §11's A4.

Status in one paragraph. `stratum-node-core`, `stratum-node-config`, `stratum-work-wire` and `stratum-runner` build, lint, test and document clean. `stratum-controller` does **not** compile in the shared checkout, for one reason: the plan adds a member to a published answer type, and the one place that builds it is in a file part 0a may not edit (see "Needed from others", item 1). With that one line added in a scratch copy, the controller, its new test target and the e2e crate lint clean and the controller's unit tests pass. One test of `stratum-node-cli` fails until engineer C adds the new exit codes (item 2).

---

## 1. What other crates see

### 1.1 `stratum-node-core` (published)

```rust
impl ErrorCode {
    pub const WORKSPACE_PRESENT: Self;          // "workspace_present", 409
    pub const WORKSPACE_IN_USE: Self;           // "workspace_in_use", 409
    pub const WORKSPACE_MISMATCH: Self;         // "workspace_mismatch", 409
    pub const WORKSPACE_WIPE_INCOMPLETE: Self;  // "workspace_wipe_incomplete", 409
    pub const ALL: [Self; 27];                  // was [Self; 23]; the four are appended
}

// JobOutcome gains WorkspaceUnavailable => "workspace_unavailable"; is_reportable() is false for it.

pub struct CreateInstallationResponse {
    pub installation: InstallationId,
    pub app_did: DidNostr,
    pub grant: OfferedGrant,
    pub state: InstallationState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_min_usable_bytes: Option<u64>,   // new
}
// ConsentResponse: type unchanged; documentation only.

// New module `workspace`, re-exported at the crate root:
pub struct MarkerView { #[serde(with = hex)] pub owner: DidNostr, pub generation: u64 }   // owner is 64 hex digits
pub struct QuarantineView { pub cause: String, pub marker: Option<MarkerView> }
pub struct SlotRunnerView { pub marker: Option<MarkerView>, pub wiping: bool, pub problem: Option<String> }
pub struct SlotEntry {
    pub slot: String, pub state: WorkspaceSlotState,
    pub owner: Option<DidNostr>,                 // did:nostr text, as every other route's owner
    pub generation: Option<u64>, pub total_bytes: Option<u64>, pub usable_bytes: Option<u64>,
    pub wipe_begun: bool, pub quarantine: Option<QuarantineView>, pub runner: Option<SlotRunnerView>,
}
pub struct SlotListResponse { pub slots: Vec<SlotEntry> }
#[serde(deny_unknown_fields)]
pub struct WipeWorkspaceRequest {
    pub operation_id: OperationId,
    #[serde(default)] pub slot: Option<String>,
    #[serde(default)] pub quarantined: bool,
}
pub struct WipeWorkspaceResponse { pub slot: String, pub entries_removed: u64 }
#[serde(deny_unknown_fields)]
pub struct ReinstateSlotRequest { pub operation_id: OperationId }
pub struct ReinstateSlotResponse { pub slot: String, pub state: WorkspaceSlotState, pub owner: DidNostr, pub generation: u64 }
pub struct WipeBlockedEntry { pub path: String, pub reason: String }
```

All derive `Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize` (`MarkerView` also `Copy`). Requests deny unknown members; answers ignore them. `WipeWorkspaceRequest` serialises all three members (`"slot":null,"quarantined":false` when unset), so a client signs exactly those bytes.

### 1.2 `stratum-node-config` (published)

- Field `limits.workspace_bytes_per_tenant`: integer, `67108864..=1099511627776`, default `10737418240`, apply class `Live`, placed after `runner.max_concurrent_jobs` in the schema table as the plan says. The seed document prints it in the `[limits]` section, because the seed groups fields by section.
- `Config::workspace_bytes_per_tenant(&self) -> u64`.
- The default public hash changes, as for every new field: now `e0f447bda84e3e314c39fb4450199aff0e23ad0058da69c86d50e071885be67c`. It was recomputed outside the crate by the method the pinned test documents (`sha256sum` over the prefix line and the canonical text); the same method reproduces the previous pin `8a7d1871…0018`. `PUBLIC_HASH_VERSION` stays 1, as in Step 3b-2: the encoding is unchanged.

### 1.3 `stratum-work-wire` (unpublished): `stratum_work_wire::runner`

```rust
pub const LABEL_SLOT: &str = "org.stratum.slot";
pub const LABEL_ROLE: &str = "org.stratum.role";
pub const LABEL_RUNNER: &str = "org.stratum.runner";
pub const WIPE_PROFILE_VERSION: &str = "wipe/1";
pub const WORKSPACE_TARGET: &str = "/workspace";
pub const WIPE_REPORT_TARGET: &str = "/run/stratum-wipe/report.json";
pub const WIPE_TIMEOUT: Duration = Duration::from_secs(1800);
pub const RESERVE_TIMEOUT: Duration = Duration::from_secs(90);

pub mod codes { pub const SLOT_TOO_SMALL: &str = "slot_too_small";
                pub const WIPE_RUNNING: &str = "wipe_running";
                pub const WIPE_FAILED: &str = "wipe_failed"; /* and the existing five */ }

pub fn is_slot_name(name: &str) -> bool;                                   // ^slot[0-9]{1,3}$
#[non_exhaustive] pub enum SlotRole { Wipe, Check }                        // as_str(): "wipe" | "check"
pub fn slot_container_name(node: &DidNostr, role: SlotRole, slot: &str) -> String;  // stratum-<16 hex>-<role>-<slot>

#[non_exhaustive] #[serde(rename_all = "snake_case")]
pub enum SlotProblem { NotMounted, NotExt4, WrongOwner, SizeChanged, FilesystemChanged,
                       MarkerUnreadable, MarkerOtherNode, Unreadable }
impl SlotProblem {
    pub const ALL: [Self; 8];
    pub fn as_str(self) -> &'static str;          // the wire name, and the `field` of a workspace_mismatch
    pub fn from_name(name: &str) -> Option<Self>; // reads a refusal's `field`
    pub fn is_filesystem(self) -> bool;           // the first five: the cases where an assigned slot keeps its owner
}   // also Display

pub struct SlotInfo {
    pub slot: String, pub total_bytes: u64, pub usable_bytes: Option<u64>, pub marker: Option<SlotMarker>,
    #[serde(default)] pub wiping: bool,
    #[serde(default)] pub problem: Option<SlotProblem>,
}
#[serde(deny_unknown_fields)]
pub struct ReserveRequest { #[serde(with = "hex_pk")] pub owner: DidNostr, pub generation: u64, pub min_usable_bytes: u64 }
pub struct Reserved { pub slot: String, pub total_bytes: u64, pub usable_bytes: u64 }
#[serde(deny_unknown_fields)]
pub struct WipeRequest { pub expect: Option<SlotMarker>, #[serde(default)] pub quarantined: bool }
pub struct Wiped { pub slot: String, pub entries_removed: u64 }
pub struct BlockedEntry { pub path: String, pub reason: String }

pub struct WireErrorBody { pub code: String, pub message: String, pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub blocked: Vec<BlockedEntry> }
impl WireError { pub fn new(code: &str, message: &str, field: Option<&str>) -> Self;   // unchanged
                 #[must_use] pub fn with_blocked(self, blocked: Vec<BlockedEntry>) -> Self; }

#[non_exhaustive] pub enum ClientError {
    Io(std::io::Error),
    Refused { status: u16, code: String, message: String, field: Option<String> },   // unchanged
    Blocked { status: u16, code: String, message: String, blocked: Vec<BlockedEntry> },   // new
    Protocol,
    InvalidSlot,                                                                     // new
}
impl ClientError { pub fn code(&self) -> Option<&str>;      // Some for Refused and Blocked
                   pub fn field(&self) -> Option<&str>;     // new
                   pub fn blocked(&self) -> &[BlockedEntry]; }  // new; empty unless Blocked

impl RunnerClient {
    pub fn reserve(&self, slot: &str, request: &ReserveRequest) -> Result<Reserved, ClientError>;
    pub fn wipe(&self, slot: &str, request: &WipeRequest) -> Result<Wiped, ClientError>;
}
```

Wire behaviour to rely on:

- **`WipeRequest.expect` must be present** (it may be `null`); a body without it is refused. `quarantined` defaults to `false`.
- **An error answer whose `blocked` is not empty becomes `ClientError::Blocked`**, on any route; otherwise `Refused` as before. Code that matches only `Refused { .. }` never sees a blocked wipe, so the wipe path must match `Blocked` or use `err.code()` and `err.blocked()`.
- **`reserve` and `wipe` send nothing for a name that is not a slot name** and return `ClientError::InvalidSlot`.
- `SlotInfo` without `wiping` and `problem` (a 3b-2 runner's answer) reads as `false` and `None`.
- `ContainerEntry.slot` is documented as filled from `LABEL_SLOT`; its type is unchanged.

`stratum_work_wire::testing` (feature `testing`):

```rust
#[non_exhaustive] pub enum ReserveBehaviour { Ok, Mismatch(&'static str), TooSmall, Down }      // Copy
#[non_exhaustive] pub enum WipeBehaviour { Ok(u64), InUse, Mismatch, Incomplete(Vec<BlockedEntry>), Running }
// RunnerCall gains:
//   Reserve { slot: String, request: ReserveRequest }
//   Wipe { slot: String, request: WipeRequest }
// RecordedCreate gains: pub mount: Option<WorkspaceMount>   (`workspace: bool` is kept)
impl ScriptedRunner {
    pub fn set_slots(&self, slots: Vec<SlotInfo>);
    pub fn slots(&self) -> Vec<SlotInfo>;
    pub fn update_slot(&self, slot: &str, change: impl FnOnce(&mut SlotInfo)) -> bool;
    pub fn set_reserve(&self, behaviour: ReserveBehaviour);   // Ok at start
    pub fn set_wipe(&self, behaviour: WipeBehaviour);         // Ok(0) at start
}
```

How the double answers:

| Call | Behaviour | Answer and effect |
|---|---|---|
| reserve, any behaviour but `Down` | slot not listed | 404 `not_found` |
| reserve | `Ok` | A problem: 409 `workspace_mismatch`, `field` = the problem's name. A wipe begun or another marker: 409 `workspace_mismatch`, `field` `marker`. The same owner and generation again: the same sizes, nothing changes. Unmarked and `usable_bytes` (or `total_bytes` when `None`) below `min_usable_bytes`: 409 `slot_too_small`, no marker. Otherwise the marker is written into the slot list and `Reserved` answered |
| reserve | `Mismatch(field)` | 409 `workspace_mismatch` with that `field`; nothing changes |
| reserve | `TooSmall` | 409 `slot_too_small`; nothing changes |
| reserve | `Down` | the connection is closed without an answer (`ClientError::Io`), for reserves only; the call is still recorded |
| wipe, any behaviour | slot not listed | 404 `not_found` |
| wipe | `Ok(n)` | Without `quarantined`, a marker other than `expect`: 409 `workspace_mismatch`, `field` `marker`, nothing changes. Otherwise the marker and `wiping` are cleared and `Wiped { entries_removed: n }` answered |
| wipe | `InUse` | 409 `workspace_in_use`; nothing changes |
| wipe | `Mismatch` | 409 `workspace_mismatch`, `field` `marker`; nothing changes |
| wipe | `Incomplete(entries)` | 409 `workspace_wipe_incomplete` with `blocked`; the marker stays and the slot reports `wiping: true` |
| wipe | `Running` | 409 `wipe_running`; the marker stays and the slot reports `wiping: true` |
| create with `workspace: Some` | — | Accepted only for a listed slot with no problem, no wipe begun and a marker equal to the create's owner and generation; else 409 `workspace_mismatch` (`field` = the problem's name, or `marker`). The created entry's `slot` is the slot's name |

A reserve or wipe body that does not parse is 400 `bad_request`, `field` `body`, and is not recorded as a `Reserve` or `Wipe`.

### 1.4 `stratum-runner`: the signatures wave 1 fills

**`stratum_runner::wipe`** (A reads reports, W writes them; they meet here and nowhere else):

```rust
pub const REPORT_VERSION: u32 = 1;
pub const REPORT_MAX_BYTES: usize = 64 * 1024;
pub const EXIT_NO_REPORT: u8 = 2;
pub mod reasons { pub const MOUNT_POINT: &str = "mount_point";
                  pub const MOUNT_ID_UNAVAILABLE: &str = "mount_id_unavailable";
                  pub const NOT_OWNED: &str = "not_owned";
                  pub const CHANGED: &str = "changed";
                  pub const REPAIR_UNAVAILABLE: &str = "repair_unavailable";   // §11 A1
                  pub const SYNC_FAILED: &str = "sync_failed"; }               // §11 A3

#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct SlotArgs {
    #[arg(long, default_value = WORKSPACE_TARGET)]   pub workspace_dir: PathBuf,
    #[arg(long, default_value = WIPE_REPORT_TARGET)] pub report: PathBuf,
}

pub fn wipe_main(args: &SlotArgs) -> std::process::ExitCode;
pub fn check_main(args: &SlotArgs) -> std::process::ExitCode;

#[serde(deny_unknown_fields)]
pub struct CheckReport {
    pub version: u32, pub entries: Option<u64>, pub root_uid: u32, pub root_mode: u32,
    pub f_type: u64, pub total_bytes: u64, pub avail_bytes: u64,
    #[serde(default)] pub fsid: Option<String>,        // 16 hex; §11 A4
}
#[non_exhaustive] #[serde(rename_all = "snake_case")] pub enum WipeOutcome { Emptied, Blocked }
#[serde(deny_unknown_fields)]
pub struct WipeReport { pub version: u32, pub outcome: WipeOutcome, pub entries_removed: u64, pub blocked: Vec<BlockedEntry> }
impl WipeReport { pub fn emptied(entries_removed: u64) -> Self;
                  pub fn blocked(entries_removed: u64, entry: BlockedEntry) -> Self; }

#[non_exhaustive] #[serde(tag = "mode", rename_all = "snake_case")]
pub enum Report { Check(CheckReport), Wipe(WipeReport) }
impl Report { pub fn to_json(&self) -> Vec<u8>;
              pub fn parse(bytes: &[u8]) -> Result<Self, ReportError>; }
#[non_exhaustive] pub enum ReportError { Empty, TooLong, Malformed, Version, Inconsistent }
```

- The contract of both entry points: exit success whenever a report was written, whatever it says; `EXIT_NO_REPORT` (2) only when none could be. `wipe_main` built with the `fake` feature, and only then, honours `STRATUM_WIPE_STOP_AFTER` (exit 137, no report); W reads the variable inside `wipe_main` under `#[cfg(feature = "fake")]`, so the signature is the same in both builds.
- `Report::parse` and `Report::to_json` are built and tested, not stubs. `parse` reads the plan's three shapes exactly, and refuses an empty file, more than 64 KiB, an unknown member, another version, and a wipe report that says `emptied` with a blocked entry or `blocked` with none. So a truncated or contradictory file is never read as `emptied`.
- **Wave 0 bodies of `wipe_main` and `check_main`:** they write "not built" to standard error, touch nothing, write no report and return exit code 2.

**`stratum_runner::slots`**:

```rust
pub const SLOT_OWNER_UID: u32 = 65532;
pub const EXT4_MAGIC: u64 = 0xEF53;
pub const DEFAULT_WORKSPACE_ROOT: &str = "/run/workspaces";
pub const MAX_SLOTS: usize = 1000;

pub struct SlotsConfig { /* private */ }
impl SlotsConfig {
    pub fn none() -> Self;
    pub fn from_flags(slots: &str, workspace_root: &Path, workspace_source: Option<&str>,
                      wipe_image: Option<ImageId>) -> Result<Self, SlotsConfigError>;
    pub fn slots(&self) -> &[String];                       // sorted by name
    pub fn is_empty(&self) -> bool;
    pub fn has(&self, slot: &str) -> bool;
    pub fn workspace_root(&self) -> &Path;
    pub fn wipe_image(&self) -> Option<&ImageId>;
    pub fn slot_source(&self, slot: &str) -> Option<String>;    // <source>/<slot>
    pub fn report_source(&self, slot: &str) -> Option<String>;  // <source>/markers/reports/<slot>.json
}
#[non_exhaustive] pub enum SlotsConfigError { InvalidName(String), Duplicate(String), TooMany,
                                              SourceMissing, PathNotNormalised(&'static str) }

#[serde(deny_unknown_fields)]
pub struct SlotFacts { pub mount_point: bool, pub ext4: bool, pub root_uid: u32,
                       pub total_bytes: u64, pub avail_bytes: u64,
                       #[serde(default)] pub fsid: Option<String> }
pub struct RecordedFilesystem { pub total_bytes: u64, pub fsid: Option<String> }
impl SlotFacts { pub fn problem(&self, recorded: Option<&RecordedFilesystem>) -> Option<SlotProblem>; }
pub fn daemon_view_agrees(facts: &SlotFacts, report: &CheckReport) -> bool;

#[non_exhaustive] pub enum SlotProbeError { InvalidName, Io(std::io::Error), Malformed, NotBuilt }
pub trait SlotProbe: Send + Sync + 'static {
    fn inspect(&self, slot: &str) -> Result<SlotFacts, SlotProbeError>;
    fn daemon_view_agrees(&self, facts: &SlotFacts, report: &CheckReport) -> bool;
}
pub struct FsSlotProbe { /* a descriptor of the workspace root */ }
impl FsSlotProbe { pub fn open(workspace_root: &Path) -> std::io::Result<Self>;
                   pub fn root(&self) -> &OwnedFd; }
#[cfg(any(test, feature = "fake"))] pub struct FakeSlotProbe { /* facts dir */ }
#[cfg(any(test, feature = "fake"))]
impl FakeSlotProbe { pub fn new(facts_dir: impl Into<PathBuf>) -> Self;
                     pub fn facts_path(&self, slot: &str) -> PathBuf; }   // <facts dir>/<slot>.json
```

- Built and tested now: `SlotsConfig` (name grammar, duplicates, source required with any slot, absolute normalised paths without `:`), `SlotFacts::problem` (the fixed order, then size and identity against a marker's record), `daemon_view_agrees`, `FakeSlotProbe` (reads the facts file; always agrees with the daemon's view), `FsSlotProbe::open` (`O_PATH | O_DIRECTORY | O_NOFOLLOW`).
- **Wave 0 body of `FsSlotProbe::inspect`:** `Err(SlotProbeError::NotBuilt)` for every slot name, so no slot can be reported healthy.
- The facts file a test writes: `{"mount_point":true,"ext4":true,"root_uid":65532,"total_bytes":…,"avail_bytes":…,"fsid":"0123456789abcdef"}`; `fsid` may be left out; unknown members are refused.
- The marker (`slots/marker.rs`) is A's file and is not created here.

**`stratum_runner::cli`** (a new file; see "Plan questions", 2):

```rust
#[derive(Debug, Clone, clap::Args)]
pub struct ServeArgs { /* the nine 3b-2 flags, unchanged, now pub, and: */
    #[arg(long, default_value = "")]                      pub slots: String,
    #[arg(long, default_value = DEFAULT_WORKSPACE_ROOT)]  pub workspace_root: PathBuf,
    #[arg(long)]                                          pub workspace_source: Option<String>,
    #[arg(long)]                                          pub wipe_image: Option<ImageId>,
}
impl ServeArgs { pub fn ceilings(&self) -> anyhow::Result<Ceilings>;
                 pub fn slots_config(&self) -> anyhow::Result<SlotsConfig>; }
#[non_exhaustive] pub enum ProbeKind { Filesystem,
    #[cfg(any(test, feature = "fake"))] FakeFacts(PathBuf) }
pub fn serve_blocking(args: ServeArgs, probe: ProbeKind) -> anyhow::Result<()>;
pub fn normalise_profile() -> anyhow::Result<()>;
pub fn exit_code(result: anyhow::Result<()>) -> std::process::ExitCode;
```

Binaries:

- `stratum-runner`: subcommands `serve`, `normalise-profile`, `wipe-slot`, `check-slot`. `main` now returns `ExitCode`; a `serve` or `normalise-profile` error still prints `Error: …` with its causes and exits 1.
- `stratum-runner-fake-slots` (`[[bin]]`, `required-features = ["fake"]`, `src/bin/fake_slots.rs`): `serve` with the same flags plus the required `--fake-slot-facts <dir>`, and `wipe-slot`, `check-slot`.
- **Wave 0 behaviour of `serve`:** with no slot named it serves exactly as 3b-2. With any slot named it refuses to start: `workspace slots are not built in this runner yet; start it without --slots (asked for: …)`. It never starts while silently ignoring slots.

### 1.5 `stratum-controller`

```rust
// work/slots.rs
pub(crate) struct SlotSnapshot { pub(crate) boot: BootId, pub(crate) slots: Vec<SlotInfo> }
pub(crate) enum Evidence { Absent, Present, Unknown }
#[derive(Debug, Default)] pub(crate) struct SlotView { /* Mutex<Option<SlotSnapshot>> */ }
impl SlotView {
    pub(crate) fn update(&self, info: &Info);
    pub(crate) fn snapshot(&self) -> Option<SlotSnapshot>;
    pub(crate) fn is_known(&self) -> bool;                        // added: see "Plan questions", 4
    pub(crate) fn evidence_for(&self, key: DidNostr) -> Evidence;
    pub(crate) fn candidates(&self, min_usable: u64) -> Vec<String>;
}
#[derive(Debug, Default)] pub(crate) struct SlotShared { /* view, lock, wiping */ }
impl App {
    pub(crate) fn slots(&self) -> &SlotView;
    pub(crate) fn slot_lock(&self) -> &tokio::sync::Mutex<()>;
    pub(crate) fn wiping(&self) -> &std::sync::Mutex<HashSet<String>>;
    pub(crate) fn workspace_bytes_per_tenant(&self) -> u64;       // takes Core briefly
}
pub(crate) async fn reconcile(app: &App, runner: &RunnerHandle, info: &Info);

// api/workspace.rs
pub(super) fn router() -> Router<App>;   // merged in api/mod.rs after catalogue::router()
```

- `SlotView` is built and tested. `evidence_for` is `Present` when any listed slot's marker names the key, in any generation and whether or not `wiping`; `Unknown` only before the first `update`. `candidates` gives unmarked slots with no problem, not wiping, and `usable_bytes` at or above the minimum, sorted by name; it is empty before the first read.
- `AppInner` has one new field, `slot_state: SlotShared`; the three accessors read its parts. (Three separate fields put `server::start` over the 100-line lint by two lines.)
- **Wave 0 body of `reconcile`:** `app.slots().update(info)` and nothing else. Nothing calls it yet; the call line in `work/reconcile.rs` is B's.
- **Wave 0 routes:** `GET /api/v1/workspace/slots`, `POST /api/v1/members/{pk}/wipe-workspace`, `POST /api/v1/workspace/slots/{slot}/wipe`, `POST /api/v1/workspace/slots/{slot}/reinstate` are registered inside the loopback policy and each answers the shared 404, as an unknown route does.
- `work/slots.rs` opens with `#![expect(dead_code, reason = …)]`, and `reconcile` carries `#[expect(clippy::unused_async, …)]`. Both become "unfulfilled expectation" errors once B's code uses everything: B deletes them then.
- `work/mod.rs`'s lock order now lists the slot lock third: owner lock, writer lock, slot lock, `Core`, directory reservation.

### 1.6 Test-target files created empty (module documentation only)

`crates/stratum-controller/tests/step3b3/{main.rs, slots.rs, api.rs}` (`main.rs` includes the Step 2 `common` harness and the Step 3b-2 `support` harness by path, both under `#[expect(dead_code)]`, and declares `api` and `slots`); `crates/stratum-runner/src/tests/slots.rs` with `mod slots;` in `src/tests/mod.rs`; `crates/stratum-e2e/tests/e2e/{step3b3_workspace.rs, step3b3_restore.rs}` with both `mod` lines in `main.rs`.

---

## 2. Expectations and their tests

**E3b.32** (`crates/stratum-node-config/tests/validation.rs`):

- `e3b_32_workspace_bytes_per_tenant_has_the_contract_default_floor_and_ceiling`: the field is a `Live` integer from 64 MiB to 1 TiB; the default is 10 GiB in the seed and in a document without the key; the floor, 1 GiB and the ceiling are accepted and read back; one below the floor, 0, −1, one above the ceiling and `i64::MAX` are each one `OutOfRange` error naming both bounds; a string and a float are `WrongType`.
- `e3b_32_workspace_bytes_per_tenant_changes_the_public_hash`: writing the default out leaves the hash; another value changes it; two values give two hashes; the field is in the public view and in the canonical text, in path order after `limits.pod_bytes_per_tenant`.

The pinned tests of the same crate were updated for the new field, as Step 3b-2 wave 0 did: `tests/public_hash.rs` (the canonical text, the pinned default hash, one more entry in "changing any public field changes the hash") and `tests/schema.rs` (the field list).

**New wire types** (round trips, unknown members, the double):

| Where | Tests |
|---|---|
| `stratum-node-core`, `src/workspace.rs` (unit) | `a_slot_list_round_trips_with_the_marker_owner_in_hex_and_the_row_owner_as_a_did`, `a_marker_owner_written_as_a_did_is_refused`, `answers_ignore_members_they_do_not_name`, `the_wipe_request_denies_unknown_members_and_defaults_the_optional_ones`, `the_reinstate_request_denies_unknown_members_and_its_answer_round_trips`; plus one doctest on each of the ten new types, on the four new codes, on `JobOutcome`, `CreateInstallationResponse`, `ConsentResponse` and `WorkspaceGrant`. `tests/members.rs` gains the four codes in its list |
| `stratum-work-wire`, `tests/slots.rs` (17 tests) | Types: `e3b_28_the_slot_constants_are_the_plans`, `e3b_28_a_slot_name_is_slot_and_one_to_three_digits`, `e3b_28_slot_problems_have_fixed_names_and_read_back`, `e3b_28_slot_info_round_trips_and_reads_a_3b2_answer`, `e3b_28_the_reserve_body_round_trips_and_denies_unknown_members`, `e3b_29_the_wipe_body_round_trips_requires_expect_and_denies_unknown_members`, `e3b_29_answers_round_trip_and_ignore_members_they_do_not_name`, `e3b_29_an_error_answer_carries_blocked_only_when_there_is_any`. Client and double: `e3b_28_a_runner_without_slots_lists_none_and_refuses_a_workspace_create`, `e3b_28_reserve_writes_the_marker_and_is_idempotent_for_the_same_owner_and_generation`, `e3b_28_reserve_refuses_another_marker_a_problem_a_wipe_begun_and_a_small_slot`, `e3b_28_scripted_reserve_refusals_change_nothing`, `e3b_28_create_mounts_a_slot_only_when_its_marker_names_the_owner_and_generation`, `e3b_29_wipe_clears_the_marker_only_for_the_expected_owner_or_a_quarantined_slot`, `e3b_29_scripted_wipe_refusals_carry_the_codes_and_the_blocked_entries`, `e3b_28_the_client_sends_nothing_for_a_malformed_slot_name`, `e3b_28_malformed_slot_bodies_are_400_and_never_act` |
| `stratum-runner`, `src/wipe/mod.rs` (unit) | `e3b_29_a_check_report_round_trips_and_reads_the_plans_shape`, `e3b_29_a_wipe_report_round_trips_and_reads_the_plans_shapes`, `e3b_29_a_report_that_is_not_a_report_is_never_read_as_emptied`, `e3b_29_until_the_walk_lands_the_subcommands_write_no_report_and_touch_nothing` |
| `stratum-runner`, `src/slots/mod.rs` (unit) | `e3b_28_the_slot_flags_give_sorted_slots_and_the_bind_sources`, `e3b_28_no_slots_is_a_runner_as_before`, `e3b_28_malformed_slot_flags_are_refused`, `e3b_28_slot_problems_are_reported_in_the_fixed_order`, `e3b_28_the_daemon_view_agrees_only_for_the_same_ext4_filesystem`, `e3b_28_slot_facts_round_trip_and_deny_unknown_members`, `e3b_28_the_fake_probe_reads_a_facts_file_per_slot`, `e3b_28_until_the_probe_lands_the_real_probe_reports_no_slot_as_healthy` |
| `stratum-runner`, `src/cli.rs` (unit) | `e3b_28_serve_without_slot_flags_has_no_slots_and_the_default_root`, `e3b_28_serve_reads_the_four_slot_flags`, `e3b_28_serve_refuses_malformed_slot_flags`, `e3b_28_the_fake_facts_directory_must_exist` |
| `stratum-controller`, `src/work/slots.rs` (unit) | `e3b_29_evidence_is_unknown_until_the_runner_has_been_read`, `e3b_29_evidence_is_present_for_a_marker_in_any_generation_or_with_a_wipe_begun`, `e3b_28_candidates_are_unmarked_healthy_slots_of_at_least_the_minimum_by_name` |

The two "until … lands" tests pin the wave 0 refusals; W and A replace them with the real ones.

Not tested by a test: that the four controller routes answer 404 (the `step3b3` files must hold documentation only), and the binaries' exit codes. The binaries were run by hand (§3.3).

---

## 3. Checks run

All with a private `CARGO_TARGET_DIR`, on the shared checkout unless said.

### 3.1 The four crates

| Crate | `cargo fmt -- --check` | `cargo clippy --all-targets --locked -- -D warnings` | `cargo test --locked --no-fail-fast` | `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked` |
|---|---|---|---|---|
| `stratum-node-core` | clean | clean | 319 passed, 0 failed | no warnings |
| `stratum-node-config` | clean | clean | 167 passed, 0 failed | no warnings |
| `stratum-work-wire` | clean | clean | 65 passed, 0 failed | no warnings |
| `stratum-runner` | clean | clean; and clean with `--features fake` | 76 passed, 0 failed; the same with `--features fake` | no warnings |

`cargo build -p stratum-runner --features fake --bin stratum-runner-fake-slots --locked`: finishes. With the plain `stratum-runner` binary deleted first, that build leaves only `stratum-runner-fake-slots` in the target directory: it does not build or replace the shipped binary. The bollard boundary test (`e3b_34_bollard_is_a_normal_dependency_of_stratum_runner_alone`) passes; no dependency was added and `Cargo.lock` is unchanged.

### 3.2 `stratum-controller` and `stratum-e2e`

- **In the shared checkout:** `cargo check -p stratum-controller --all-targets --locked` fails with exactly one error: `E0063: missing field workspace_min_usable_bytes in initializer of CreateInstallationResponse` at `crates/stratum-controller/src/api/installations.rs:687`. This is caused by part 0a's change to a published type, not by 0b's store work, and the file is not 0a's to edit ("Needed from others", 1). 0b's in-flight store changes compiled at the time of this check.
- **In a scratch copy of the checkout, with that one line added** (`workspace_min_usable_bytes: None`) and nothing else changed: `cargo clippy -p stratum-controller --all-targets --locked -- -D warnings` clean (it includes the new `step3b3` target); `cargo clippy --workspace --all-targets --locked -- -D warnings` clean (exit 0; run last, on a second copy taken after every edit above, so it includes 0b's work as it stood then); `cargo test -p stratum-controller --lib --test step3b3`: 100 passed (the three `work::slots` tests among them), and the `step3b3` target runs 0 tests; `cargo test -p stratum-controller --test step3b2 api::`: 9 passed (the existing route tests still hold with the four new routes registered); `cargo clippy -p stratum-e2e --all-targets --locked -- -D warnings` clean. The copy was deleted afterwards.
- `cargo fmt -p stratum-controller -p stratum-e2e -- --check`: clean.

### 3.3 The binaries, run by hand

| Command | Result |
|---|---|
| `stratum-runner wipe-slot --workspace-dir <dir> --report <file>` | prints `stratum-runner wipe-slot: not built in this binary; no report was written`; exit 2; the file is still empty |
| `stratum-runner check-slot` | the same for `check-slot`; exit 2 |
| `stratum-runner serve --node … --lease-bridge … --slots=slot0,slot1 --workspace-source <path>` | `Error: workspace slots are not built in this runner yet; start it without --slots (asked for: slot0,slot1)`; exit 1 |
| `stratum-runner serve … --slots=slot0` | `Error: the workspace slot flags are refused` / `Caused by: --workspace-source is required when --slots names a slot`; exit 1 |
| `stratum-runner serve … --slots=` | passes the slot flags and goes on to the 3b-2 start checks |
| `stratum-runner-fake-slots serve …` without `--fake-slot-facts` | clap refuses: the argument is required |
| `stratum-runner-fake-slots wipe-slot`, `check-slot` | as the shipped binary's: exit 2 |

---

## 4. Plan questions

Each is the reading taken, with the reason.

1. **`RunnerConfig` is in `service.rs`, which is A's in wave 1 and not in 0a's row**, and three test files build it field by field. So the slot flags are parsed into a new type, `slots::SlotsConfig`, and not into `RunnerConfig`. A adds `SlotsConfig` to `RunnerConfig` (or passes it to `Runner::start`) and removes the "not built" refusal in `cli::run`.
2. **A new file, `crates/stratum-runner/src/cli.rs`, not named in the row.** The plan needs two binaries with the same `serve` flags and the same two subcommands. Holding them once in the library keeps both `main.rs` and `bin/fake_slots.rs` to a subcommand list. No other engineer owns the file; it goes with `main.rs` to A in wave 1.
3. **`ClientError::Refused` does not gain `blocked`.** A controller unit test (`work/runner.rs`, B's file) builds `Refused` field by field, so a new field would break a file 0a may not edit. The enum is `#[non_exhaustive]`, so a refusal that names blocked entries is a new variant, `Blocked`, and `code()` answers for both. Consequence for B: §1.3.
4. **`SlotView::candidates` returns `Vec<String>`, but §3.6.3 says "`Unknown` means no read since start".** A list cannot say that. The plan's signature is kept and `SlotView::is_known()` added; consent asks it first.
5. **`ClientError::InvalidSlot` and `is_slot_name` are additions.** The slot goes into a request path; the client refuses a name outside the host script's grammar before sending, and the runner's flag parsing uses the same function.
6. **`SlotRole` and `slot_container_name` are additions**, so the runner (which names the one-off containers) and the fake engine's `inject-env` (which matches on a name part) share one definition.
7. **A4 (`fsid`).** rustix 1.1.6 on its default Linux backend returns `linux_raw_sys`'s `statfs64`, whose `f_fsid.val` is a public field (`[c_int; 2]`), so the identity can be read without `unsafe` on x86-64 and aarch64. On rustix's libc backend the field is private. This was read from the vendored sources, not compiled; A makes the final call. The wire part is in: `SlotProblem::FilesystemChanged`. `SlotFacts.fsid` and `CheckReport.fsid` are `Option<String>` so the field can be left empty without another signature change. The reading taken for the comparison: a marker that recorded an identity requires the slot to show the same one (a slot showing none is `FilesystemChanged`); a marker that recorded none compares the size alone.
8. **`CheckReport.fsid` goes beyond A4's text**, which names the marker and the probe only. With it, `daemon_view_agrees` can compare the filesystem's identity between the runner's view and the daemon's, which is what §4.1 row 12 is for; without it two ext4 filesystems of one size would agree. It is compared only when both views give one.
9. **`evidence_for` does not count a slot whose marker is unreadable.** Such a slot shows `marker: None` and a problem. Treating it as `Unknown` would refuse every invitation until an administrator wiped it. It is safe as `Absent`: the reconcile quarantines the slot and nothing mounts it, so a re-admitted key cannot reach its contents.
10. **The administrator's new request bodies carry no `node` member**, unlike Step 3a's `MemberActionRequest`. Built as the plan writes them (`{operation_id, slot, quarantined}` and `{operation_id}`). If the owner wants a wipe bound to the node it is addressed to, as suspend and remove are, the member is added before the release; raising it because a wipe cannot be undone.
11. **Member order in a report file.** The plan's examples write `version` before `mode`; `Report::to_json` writes `mode` first (serde's tag). `Report::parse` reads either order, tested with the plan's text.
12. **`WipeBehaviour::Incomplete` and `Running` set `wiping: true` on the double's slot**, since the real runner records the wipe in the marker before the container starts. The plan does not say; B's tests of "nothing changes" for these two are about the store.

---

## 5. Needed from others

1. **0b or B, one line, blocks the controller's build now:** `crates/stratum-controller/src/api/installations.rs:687` builds `CreateInstallationResponse` field by field and needs `workspace_min_usable_bytes: None,` (B later sets it to `Some(config.workspace_bytes_per_tenant())` when the request asked for a workspace). 0b is already making mechanical edits in this file.
2. **C (wave 1):** `crates/stratum-node-cli/tests/lifecycle.rs`, `no_step_3a_error_code_is_unknown_to_the_client`, fails from wave 0 until exit codes 47 to 50 exist: it requires an exit code and a hint for every `ErrorCode`, and asserts a count of 11 person-facing codes (15 after C's work). The wave 0 exit criterion does not run this crate's tests, but `cargo test --workspace` will show it.
3. **A (wave 1):**
   - Put `SlotsConfig` into the runner, build `FsSlotProbe::inspect`, and remove the refusal in `cli::run` and the two "until … lands" tests.
   - The problem order with a marker is in `SlotFacts::problem`.
   - `SlotsConfig::slot_source` and `report_source` are the only bind sources.
   - Decide A4 by compiling (question 7).
4. **W (wave 1):** build `wipe_main` and `check_main` behind the fixed signatures and replace `e3b_29_until_the_walk_lands_…`. Use `WipeReport::emptied`, `WipeReport::blocked` and `Report::to_json`; the reasons are the constants in `wipe::reasons`. The e2e facts files are `SlotFacts` JSON at `FakeSlotProbe::facts_path`.
5. **B (wave 1):** delete the two `#[expect]` attributes in `work/slots.rs` once the code is used; match `ClientError::Blocked` on the wipe path; `tests/step3b3/main.rs` already includes both harnesses.
6. **The lead:**
   - Files changed outside the row, each a necessary consequence with no other owner: `crates/stratum-node-core/tests/members.rs` (the error-code list), `crates/stratum-node-config/tests/{public_hash.rs, schema.rs}` (pins), and the new `crates/stratum-work-wire/tests/slots.rs` and `crates/stratum-runner/src/cli.rs`.
   - Documents that list configuration fields or error codes and were not touched: `docs/crates/stratum-node-config.md`, `docs/diagrams/published/02-node-config.md`, and the contract.

---

## 6. Unfinished

Nothing in part 0a's own scope beyond the named wave 0 refusals: `wipe_main`, `check_main`, `FsSlotProbe::inspect`, `serve` with slots, the controller's `reconcile` body and its four routes.

Not done, and said plainly:

- The advisor consultation the workspace notes ask for before declaring done was not held: no advisor tool was available in this session.
- No test covers the controller routes' 404 or the binaries' exit codes (§2, §3.3).
- The controller was verified only in a patched scratch copy (§3.2), because of item 1 above.
- Nothing was committed, staged or stashed; no branch or worktree was made; `Cargo.lock` and every `Cargo.toml` but `crates/stratum-runner/Cargo.toml` are unchanged.
