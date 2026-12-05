# Step 3b-2, wave 0, part 0a: types, internal wire crate, configuration, manifests

Date: 2026-12-05. Contract: `docs/expectations/step-3b.md` revision 2 (3b-2 parts). Plan: `docs/evidence/step-3/step-3b2-plan.md` §3.1–§3.3, §3.13, §3.14, §5.1, §5.6.

Status: done for every file this part owns. `cargo check --workspace` fails in exactly one file, which neither 0b nor 0c owns: `crates/stratum-controller/src/api/lifecycle.rs:292` (the `MemberView` literal; see "Needs the lead" 1). One CLI test owned by engineer G fails by design ("Needs the lead" 2).

---

## What other crates see

Everything below is compiled, documented and tested. Signatures are exact. In `stratum-node-core`, every enum is `#[non_exhaustive]`, every request type has `deny_unknown_fields`, and response types ignore unknown members.

### 1. `stratum-node-core` (published): new items, all re-exported at the crate root

**Manifest** (`manifest.rs`)

```rust
pub const MAX_CONTAINERS: usize = 8;
pub const MIN_TIMEOUT_SECS: u64 = 240;
pub const MAX_LABEL_CHARS: usize = 128;

pub struct ImageId(/* "sha256:" + 64 lower hex */);
impl ImageId { pub fn from_digest(digest: [u8; 32]) -> Self; pub fn as_str(&self) -> &str; pub fn hex(&self) -> &str; }
// FromStr<Err = ParseImageIdError>, Display, string serde.

pub struct MilliCpus(u32);              // JSON: decimal CPUs, ≤ 3 places ("1.5" ⇄ 1500); no floats after parsing
impl MilliCpus { pub const fn new(u32) -> Self; pub const fn get(self) -> u32;
                 pub fn cpu_max(self) -> String /* "<m*100> 100000" */; pub fn nano_cpus(self) -> u64 /* m*10^6 */; }

pub enum ManifestProfile { Job }                       // "job"
pub enum WorkspaceMode { None /*default*/, Read, Write } // "none"|"read"|"write"; ALL, as_str, FromStr<Err=ParseNameError>, Ord
pub enum AclMode { Read, Write }                       // "Read"|"Write"; as_str(), iri() -> "acl:Read"
pub enum PodMethod { Get, Head, Put, Delete }          // "GET"…; ALL, as_str, needs_write(), FromStr<Err=ParseNameError>
pub struct ParseNameError;

pub struct ContainerPath(/* relative, ends in '/' */);
impl ContainerPath { pub fn parse(&str) -> Result<Self, ContainerPathError>; pub fn as_str(&self) -> &str;
                     pub fn under(&self, owner: &DidNostr) -> PodPath; }
pub enum ContainerPathError { Empty, LeadingSlash, Percent, NotAContainer, Shape(ParsePodPathError), Acl, Profile }

pub struct ContainerGrant { pub path: ContainerPath, pub modes: Vec<AclMode>, pub operations: Vec<PodMethod> }
impl ContainerGrant { pub fn allows(&self, PodMethod) -> bool; pub fn writes(&self) -> bool; }

pub struct ManifestLimits { pub cpus: Option<MilliCpus>, pub memory_bytes: Option<u64>, pub pids: Option<u64>,
                            pub tmp_bytes: Option<u64>, pub timeout_secs: Option<u64> }   // absent members omitted on output
pub struct JobLimits   { pub cpus: MilliCpus, pub memory_bytes: u64, pub pids: u64, pub tmp_bytes: u64, pub timeout_secs: u64 }
impl JobLimits   { pub const DEFAULT: Self; }      // 1 CPU, 512 MiB, 128, 64 MiB, 600 s
pub struct JobCeilings { pub cpus: MilliCpus, pub memory_bytes: u64, pub pids: u64, pub tmp_bytes: u64, pub timeout_secs: u64 }
impl JobCeilings { pub const DEFAULT: Self; }      // 4 CPUs, 4 GiB, 512, 1 GiB, 3600 s

pub struct Manifest { pub name: String, pub version: String, pub image_id: ImageId, pub profile: ManifestProfile,
                      pub containers: Vec<ContainerGrant>, pub workspace: WorkspaceMode,
                      pub max_body_bytes: u64, #[serde(default)] pub limits: ManifestLimits }

pub struct ValidManifest { /* manifest + effective JobLimits */ }
impl ValidManifest {
    pub fn parse(json: &[u8], ceilings: &JobCeilings) -> Result<Self, ManifestError>;
    pub fn from_value(value: &serde_json::Value, ceilings: &JobCeilings) -> Result<Self, ManifestError>;
    pub fn check_ceilings(&self, ceilings: &JobCeilings) -> Result<(), ManifestError>; // launch re-check
    pub fn manifest(&self) -> &Manifest; pub fn limits(&self) -> JobLimits;
    pub fn into_manifest(self) -> Manifest; pub fn to_json(&self) -> String;        // the stored form
}
pub struct ManifestError;  // pub fn rule(&self) -> ManifestRule; pub fn field(&self) -> &str  e.g. "containers[1].modes", "limits.cpus"
pub enum ManifestRule { Json, UnknownMember, MissingMember, WrongType, Label, ImageId, Profile, ContainerCount,
                        Path, Mode, ModeSet, Operation, OperationSet, WriteOperationWithoutWrite, DuplicatePath,
                        Workspace, MaxBodyBytes, LimitNotPositive, LimitAboveCeiling, TmpNotBelowMemory, TimeoutTooShort }
// ManifestRule::as_str() gives a stable snake_case name. The error message never echoes a value.
```

The controller builds `JobCeilings` from configuration: `cpus: MilliCpus::new(config.job_max_cpus() * 1000)`, and the other four limits from their getters.

**Offered grant** (`grant.rs`)

```rust
pub struct OfferedContainer { pub path: ContainerPath, pub turtle: String, pub sha256: Sha256Digest }
pub struct OfferedGrant     { pub turtle: String, pub sha256: Sha256Digest, pub containers: Vec<OfferedContainer> }
impl OfferedGrant { pub fn from_containers(containers: Vec<OfferedContainer>) -> Self; } // consent recomputes from stored rows
pub fn render_container(app: &DidNostr, owner: &DidNostr, grant: &ContainerGrant) -> OfferedContainer;
pub fn render_offered(app: &DidNostr, owner: &DidNostr, containers: &[ContainerGrant]) -> OfferedGrant;
```

Each container's text is exactly the following, ending in a newline. The combined text is the containers' texts in manifest order, joined by `"\n"`, which leaves one blank line between them.

```
@prefix acl: <http://www.w3.org/ns/auth/acl#> .

<#app-<app hex>> a acl:Authorization ;
    acl:agent <did:nostr:<app hex>> ;
    acl:default </pods/<owner hex>/<path>> ;
    acl:mode acl:Read, acl:Write .
```

Withdrawal cleanup (client) can find the installation's authorisation by the fragment `#app-<app hex>` and the agent.

**Schedule** (`schedule.rs`)

```rust
pub const MIN_SCHEDULE_SECS: u64 = 300; pub const MAX_SCHEDULE_SECS: u64 = 604_800;
pub fn check_schedule_secs(schedule_secs: u64) -> Result<(), ScheduleError>;
pub struct Schedule;
impl Schedule {
    pub fn new(schedule_secs: u64, activated_at: UnixTime) -> Result<Self, ScheduleError>; // 0 = manual
    pub fn is_manual(&self) -> bool; pub fn interval_secs(&self) -> Option<u64>; pub fn anchor(&self) -> Option<UnixTime>;
    pub fn period_bounds(&self, n: u64) -> Option<(UnixTime, UnixTime)>;  // [start, end)
    pub fn latest_ended(&self, now: UnixTime) -> Option<u64>;
    pub fn ended_periods(&self, last_seen: Option<u64>, now: UnixTime) -> Option<EndedPeriods>;
}
pub struct EndedPeriods { pub run: u64, pub skip: std::ops::Range<u64> }   // create `run`, record `skip` as skipped
pub struct ScheduleError;
```

**Installations and jobs** (`installations.rs`)

- **IDs.** `ApplicationId`, `InstallationId`, `JobId`: `from_bytes([u8;16])`, `as_bytes`, `to_hex`, `FromStr<Err = ParseIdError>` (32 lower-case hex), `Display`, string serde. Callers draw the 16 bytes themselves; node-core does no I/O.
- **Name enums.** Each has `ALL: &[Self]`, `as_str()`, `Display`, `FromStr<Err = ParseNameError>`, and string serde using exactly these names:
  - `ApplicationState`: `approved`, `withdrawn`, `disabled`; `is_terminal()`.
  - `InstallationState`: `pending_consent`, `active`, `withdrawn`, `removed`; `is_terminal()`.
  - `GrantState`: `offered`, `consented`, `withdrawn`, `cleanup_reported`.
  - `JobState`: `pending`, `running`, `succeeded`, `failed`, `cancelled`, `conflict`, `skipped`; `is_terminal()`.
  - `LeaseState`: `claimed`, `started`, `ended`, `revoked`, `expired`; `is_current()`.
  - `KeyReason`: `suspension`, `application`, `withdrawal`, `restore`.
  - `KeyStatus`: `enabled`, `disabled`, `destroyed`.
  - `KeysPart`: `disabling`, `disabled`.
  - `WorkPart`: `stopping`, `stopped`.
  - `JobOutcome`: `created`, `existing`, `conflict`, `insufficient_storage`, `not_granted`, `limits_not_applied`; `is_reportable()`.
  - `WorkspaceSlotState`: `free`, `reserved`, `assigned`, `wipe_pending`, `quarantined`.
- **Structs.**
  - `EnforcementParts { pub authorisation: Enforcement, pub keys: KeysPart, pub work: WorkPart }`, with `is_complete()`. `authorisation` reuses the existing `Enforcement` (`enforcing`/`enforced`).
  - `WorkspaceView { pub slot: String, pub state: WorkspaceSlotState, pub usable_bytes: Option<u64> }`.
  - `WorkspaceGrant { pub slot: String, pub usable_bytes: u64 }`.
  - `JobCounts { pending, running, succeeded, failed, cancelled, conflict, skipped: u64 }`, with `add(JobState, u64)`, `get(JobState)` and `total()`.

Route bodies. A request whose fields are listed in order serialises in that order.

| Route | Request | Answer |
|---|---|---|
| `POST /api/v1/applications` | `ApproveApplicationRequest { operation_id: OperationId, manifest: serde_json::Value }` | `ApproveApplicationResponse { application: ApplicationId, state: ApplicationState, image_id: ImageId }` |
| `POST /api/v1/applications/{id}/withdraw\|approve\|disable` | `ApplicationActionRequest { operation_id }` | `ApplicationStateResponse { state }` |
| `GET /api/v1/applications` | — | `ApplicationList { applications: Vec<ApplicationView { application, state, manifest: Manifest, image_id, approved_at: UnixTime, installations: u64 }> }` |
| `GET /api/v1/installations` (admin and tenant) | — | `InstallationList { installations: Vec<InstallationView> }` |
| `GET /api/v1/catalogue` | — | `Catalogue { applications: Vec<CatalogueEntry { application, manifest }> }` |
| `POST /api/v1/installations` | `CreateInstallationRequest { operation_id, application: ApplicationId, schedule_secs: u64, #[serde(default)] workspace: WorkspaceMode }` | `CreateInstallationResponse { installation, app_did: DidNostr /* did text */, grant: OfferedGrant, state }` |
| `…/{id}/consent` | `ConsentRequest { operation_id, grant_sha256: Sha256Digest, read_back: bool }` | `ConsentResponse { state, workspace: Option<WorkspaceGrant> }` |
| `…/{id}/run` | `RunRequest { operation_id, period: u64 }` | `RunResponse { job: JobId, state: JobState }` |
| `…/{id}/withdraw` | `InstallationActionRequest { operation_id }` | `WithdrawResponse { state, authorisation: Enforcement, cleanup_pending: Vec<ContainerPath> }` |
| `…/{id}/cleanup` | `CleanupRequest { operation_id, containers: Vec<ContainerPath>, read_back: bool }` | `CleanupResponse { grant: GrantState, cleanup_pending: Vec<ContainerPath> }` |
| `…/{id}/resume` | `InstallationActionRequest { operation_id }` | `ResumeInstallationResponse { keys: KeyStatus }` |
| `GET …/{id}` | — | `InstallationView` |
| `GET …/{id}/jobs` | — | `JobList { installation, jobs: Vec<JobView> }` |

```rust
pub struct InstallationView { pub installation: InstallationId, pub application: ApplicationId, pub owner: DidNostr /* did text */,
    pub state: InstallationState, pub generation: u64, pub schedule_secs: u64, pub workspace: WorkspaceMode,
    pub app_did: Option<DidNostr>, pub created_at: UnixTime, pub activated_at: Option<UnixTime>, pub withdrawn_at: Option<UnixTime>,
    pub key_reasons: Vec<KeyReason>, pub grant: GrantState, pub cleanup_pending: Vec<ContainerPath>,
    pub enforcement: Option<EnforcementParts>, pub jobs: JobCounts }
pub struct JobView { pub job: JobId, pub period: u64, pub state: JobState, pub attempts: u32, pub created_at: UnixTime,
    pub next_eligible_at: Option<UnixTime>, pub outcome: Option<JobOutcome>, pub resource: Option<String>,
    pub sha256: Option<Sha256Digest>, pub length: Option<u64>, pub exit_code: Option<i64> }
```

**Members** (`members.rs`, changed). `MemberView` gains `pub authorisation: Option<Enforcement>`, `pub keys: Option<KeysPart>`, `pub work: Option<WorkPart>` and `pub workspace: Option<WorkspaceView>`; each is `null` unless the member is suspended, and `workspace` is always `null` in 3b-2. **`MemberView` is no longer `Copy`** (`WorkspaceView` holds a `String`); it is still `Clone`. A client reading an older node sees the new fields as `null`.

**Directory** (`directory.rs`). `DirectoryAppKey { pub pk: DidNostr, pub owner: DidNostr }` serialises as bare hex, `{"pk":"<64 hex>","owner":"<64 hex>"}`, the same as the controller's `api/gate.rs` emits today.

**Error codes** (`error_code.rs`). `ErrorCode::ALL` now has 21 entries. New: `LEASE_REVOKED` 403, `OUTSIDE_GRANT` 403, `LEASE_STARTING` 503, `LEASE_EXPIRED` 503, `BUSY` 503, `POD_AUTH_REFUSED` 503, `KEY_DISABLED` 403, `NO_WINDOW` 403, `OUTSIDE_POD` 403, `PAYLOAD_RULE` 400, `APPLICATION_UNAVAILABLE` 409, `IMAGE_HAS_VOLUMES` 409, `IMAGE_ABSENT` 409, `WORKSPACE_UNAVAILABLE` 409, `CONTAINER_IDENTITY_CONFLICT` 409, `CREATE_EXPIRED` 409. The signer strings match `stratum_signer::wire::codes`. **Exception:** the runner's `GET /v1/images/{id}` answers `image_absent` with **404**, not the code's 409.

### 2. `stratum-node-config` (published)

New schema fields; each changes the public configuration hash:

| Field | Type, range | Default | Apply |
|---|---|---|---|
| `limits.job_max_cpus` | integer 1–64 (whole CPUs) | 4 | live |
| `limits.job_max_memory_bytes` | integer 1 MiB–1 TiB | 4294967296 | live |
| `limits.job_max_pids` | integer 1–65536 | 512 | live |
| `limits.job_max_tmp_bytes` | integer 1 MiB–1 TiB | 1073741824 | live |
| `limits.job_max_timeout_secs` | integer 240–43200 | 3600 | live |
| `runner.max_concurrent_jobs` | integer 1–256 | 4 | live |

The getters on `Config` are `job_max_cpus() -> u32`, `job_max_memory_bytes() -> u64`, `job_max_pids() -> u64`, `job_max_tmp_bytes() -> u64`, `job_max_timeout_secs() -> u64` and `max_concurrent_jobs() -> u32`. `limits.max_pod_body_bytes` stays capped at 52428800 (tested). The new default public hash is `8a7d1871694d8b2d96a0e114b0816302340400b1b4d98dbeb06f009b34be0018`, recomputed outside the crate by the method the test documents; the same method reproduces the old pinned value.

### 3. `stratum-work-wire` (new, `publish = false`)

Dependencies: `stratum-node-core`, `serde`, `serde_json`, `hex`, `sha2`, `subtle`, `getrandom`, `zeroize`, `rustix` (the workspace entry gained `time`) and `thiserror`. No tokio, gate, signer, store, `age` or bollard. Feature `testing` adds the test doubles.

**Root**: `BootId` and `Epoch` (16 bytes, 32 hex; `from_bytes`, `as_bytes`, `to_hex`, `generate() -> Result<Self, RandomUnavailable>`, `FromStr<Err = ParseHexIdError>`, serde), `ParseHexIdError { pub what: &'static str }` and `RandomUnavailable`.

**`lease`**

```rust
pub struct LeaseId([u8; 16]);   // same API as BootId (without generate); bytes equal stratum_signer::wire::LeaseId:
                                // stratum_signer::wire::LeaseId::from_bytes(*lease.as_bytes())
pub const LEASE_SECRET_ENV: &str = "STRATUM_LEASE_SECRET";
pub struct LeaseSecret(/* 32 bytes, zeroised on drop; Debug/Display = "LeaseSecret(<redacted>)"; no serde impl */);
impl LeaseSecret {
    pub fn generate() -> Result<Self, RandomUnavailable>;
    pub fn from_hex(text: &str) -> Result<Self, MalformedSecret>;     // for the SDK reading its environment
    pub fn expose_hex(&self) -> zeroize::Zeroizing<String>;           // the only way to read it
    pub fn sha256(&self) -> [u8; 32];                                 // SHA-256 of the 32 BYTES (not the hex text)
    pub fn verify_presented(presented: &str, stored: &[u8; 32]) -> bool; // 64 lower hex or false before hashing; subtle::ConstantTimeEq
}
pub struct MalformedSecret;
pub const NOT_AFTER_MARGIN: Duration = 30 s;
pub struct MonoNanos(u64);      // CLOCK_MONOTONIC ns; JSON integer
impl MonoNanos { pub const fn new(u64) -> Self; pub const fn get(self) -> u64; pub fn now() -> Self;
                 pub fn saturating_add(self, Duration) -> Self; pub fn has_passed(self, now: MonoNanos) -> bool; }
pub fn not_after() -> MonoNanos;   // MonoNanos::now() + 30 s
```

The job presents the secret as `Authorization: Bearer <64 hex>` (contract). The proxy calls `LeaseSecret::verify_presented(token, view_lease.secret_sha256.as_bytes())`.

**`runner`** (`runner.sock`)

- Constants:
  - `RUNNER_SOCKET_PATH`, `"/run/runner/runner.sock"`.
  - `DEFAULT_TIMEOUT`, 10 s.
  - The labels `LABEL_NODE`, `LABEL_OWNER`, `LABEL_GENERATION`, `LABEL_INSTALLATION`, `LABEL_LEASE` and `LABEL_PROFILE` (`org.stratum.*`), and `PROFILE_VERSION`, `"job/1"`.
  - `codes::{BAD_REQUEST, NOT_FOUND, CONFLICT}`.
- `pub fn container_name(node: &DidNostr, lease: &LeaseId) -> String` returns `stratum-<first 16 hex of node>-<lease>`.
- Types. Each bullet is one route's request and answer:
  - `GET /v1/info`: `Info { boot: BootId, node: DidNostr /* did text */, daemon: DaemonInfo { version: String, cgroup_version: u32, cgroup_driver: String, live_restore: bool, security_options: Vec<String> }, images: Vec<ImageId>, slots: Vec<SlotInfo> }`. `SlotInfo { slot, total_bytes: u64, usable_bytes: Option<u64>, marker: Option<SlotMarker { owner /* hex */, generation }> }`.
  - `GET /v1/images/{image_id}`: `ImageFacts { image_id: ImageId, volumes: Vec<String> }`.
  - `POST /v1/containers`: `CreateRequest { lease: LeaseId, owner: DidNostr /* hex */, generation: u64, installation: InstallationId, image_id: ImageId, limits: RunLimits, env: JobEnv, workspace: Option<WorkspaceMount>, not_after: MonoNanos }`, `deny_unknown_fields`. Its parts:
    - `RunLimits { cpus_milli: u32, memory_bytes: u64, pids: u64, tmp_bytes: u64 }`, with `From<JobLimits>`.
    - `JobEnv` has the Rust members `lease_secret: LeaseSecret`, `lease_deadline: UnixTime`, `pod: PodPath`, `installation: InstallationId`, `period: u64`, `period_start: Option<UnixTime>` and `period_end: Option<UnixTime>`. On the wire they are the upper-case names `STRATUM_LEASE_SECRET` … `STRATUM_PERIOD_END`. Another name is refused by `deny_unknown_fields` and a repeated one by serde, and a bad secret's error never echoes it. `JobEnv::to_env(&self) -> Vec<Zeroizing<String>>` gives `NAME=value` in member order.
    - `WorkspaceMount { slot: String, mode: WorkspaceMode }`.

    The answer is `Created { name: String, id: String, state: ContainerState, limits_verified: bool }`.
  - `POST /v1/containers/{lease}/stop`: `Stopped { state, exit_code: Option<i64> }`.
  - `POST /v1/owners/{pk}/stop`: `OwnerStopped { remaining: Vec<RemainingContainer { lease, state }> }`.
  - `GET /v1/containers[?owner=<hex>]`: `ContainerList { containers: Vec<ContainerEntry { lease, owner /* hex */, generation, installation, state, started_at: Option<UnixTime>, exit_code: Option<i64>, slot: Option<String> }> }`.
  - `DELETE /v1/containers/{lease}`: `Removed {}`.
  - `ContainerState`: `created`, `running`, `exited`, `absent`, with `may_run()`.
  - Errors are `WireError { error: WireErrorBody { code, message, field: Option<String> } }`, built with `WireError::new(code, message, field)`.
- The client:

```rust
pub struct RunnerClient;    // blocking std UnixStream; call from spawn_blocking
impl RunnerClient {
    pub fn new(socket: impl AsRef<Path>) -> Self; pub fn with_timeout(self, Duration) -> Self; pub fn socket(&self) -> &Path;
    pub fn info(&self) -> Result<Info, ClientError>;
    pub fn image(&self, &ImageId) -> Result<Option<ImageFacts>, ClientError>;   // 404 image_absent => Ok(None)
    pub fn create(&self, &CreateRequest) -> Result<Created, ClientError>;       // body zeroised after sending
    pub fn stop(&self, &LeaseId) -> Result<Stopped, ClientError>;
    pub fn stop_owner(&self, &DidNostr) -> Result<OwnerStopped, ClientError>;
    pub fn containers(&self, owner: Option<&DidNostr>) -> Result<ContainerList, ClientError>;
    pub fn remove(&self, &LeaseId) -> Result<(), ClientError>;
}
pub enum ClientError { Io(std::io::Error), Refused { status: u16, code: String, message: String, field: Option<String> }, Protocol }
impl ClientError { pub fn code(&self) -> Option<&str>; }
```

**`proxy`** (`proxy.sock` and the lease socket's result route)

- Constants:
  - Paths: `PROXY_SOCKET_PATH` `"/run/proxy/proxy.sock"`, `LEASES_PATH` `"/internal/v1/leases"`, `RESULTS_PATH` `"/internal/v1/results"`, `LEASE_RESULT_PATH` `"/_lease/v1/result"`, `LEASE_SOCKET_NAME` `"pod.sock"`, `JOB_LEASE_SOCKET_PATH` `"/run/stratum/pod.sock"`.
  - Numbers: `LEASE_SECS` 300, `MAX_WAIT_SECS` 30, `FALLBACK_SECS` 310, `ENDED_RETENTION_SECS` 300, `MAX_RESULT_BYTES` 65536.
- `LeaseViewQuery { proxy: BootId, applied: Option<AppliedRevision { epoch: Epoch, rev: u64 }>, wait: u64, pod_auth_refused: u64 }`.
  - `to_query(&self) -> String` writes `proxy=…[&epoch=…&after=…]&wait=…&pod_auth_refused=…`.
  - `parse(raw: &str) -> Result<Self, QueryError>` refuses unknown, repeated or malformed parameters and `epoch` without `after`; it defaults the two counts to 0 and clamps `wait` to 30.
- `LeaseView { epoch: Epoch, rev: u64, lease_secs: u64, canonical_origin: String, leases: Vec<ViewLease> }`.
- `ViewLease { lease, state: ViewLeaseState, secret_sha256: Sha256Digest, installation, app_pk: DidNostr /* hex */, owner: DidNostr /* hex */, generation, deadline: UnixTime, max_body_bytes: u64, containers: Vec<ContainerGrant> }`.
  - `ViewLeaseState`: `claimed`, `started`, `ended`.
  - **`max_body_bytes` is already `min(manifest.max_body_bytes, limits.max_pod_body_bytes)`**: the controller computes it, because the proxy has no configuration.
- Results:
  - `Outcome`: `created`, `existing`, `conflict`, `insufficient_storage`, `not_granted`; `From<Outcome> for JobOutcome`.
  - `ResultReport { length: Option<u64>, lease: LeaseId, outcome: Outcome, resource: Option<String>, sha256: Option<Sha256Digest> }`. Members are alphabetical, `null` is written for an absent value, and unknown members are refused.
  - `JobResult` is the same without `lease`, with `for_lease(self, LeaseId) -> ResultReport`.
  - `ResultAck { job: JobId, state: JobState }`.
- `pub fn canonical_body_sha256(report: &ResultReport) -> Sha256Digest` hashes `serde_json::to_vec(report)` (compact, alphabetical, nulls written). It does not go through `serde_json::Value`, so a `preserve_order` feature elsewhere cannot change it.

**`testing`** (feature `testing`; the controller has it as a dev-dependency; std threads only, so it works under any runtime)

```rust
pub struct ScriptedRunner;
impl ScriptedRunner {
    pub fn start(socket: impl AsRef<Path>, node: DidNostr) -> io::Result<Self>;  // daemon facts pass the runner's start checks; no images
    pub fn socket(&self) -> &Path; pub fn client(&self) -> RunnerClient;
    pub fn add_image(&self, image: ImageId, volumes: Vec<String>);
    pub fn set_daemon(&self, DaemonInfo); pub fn set_node(&self, DidNostr);
    pub fn restart(&self);            // new boot id, containers kept
    pub fn restart_daemon(&self);     // new boot id, every running container exited 137
    pub fn set_create(&self, CreateBehaviour); pub fn set_delay(&self, Duration);
    pub fn go_down(&self); pub fn come_up(&self);        // unreachable: connections closed unanswered → ClientError::Io
    pub fn refuse_next(&self, status: u16, code: &str);
    pub fn exit(&self, lease: &LeaseId, code: i64) -> bool;
    pub fn insert_container(&self, entry: ContainerEntry, image: ImageId); pub fn forget(&self, lease: &LeaseId);
    pub fn containers(&self) -> Vec<ContainerEntry>; pub fn calls(&self) -> Vec<RunnerCall>; pub fn take_calls(&self) -> Vec<RunnerCall>;
}
pub enum CreateBehaviour { Run, LimitsNotVerified, Refuse { status: u16, code: String }, Hang(Duration) }
pub enum RunnerCall { Info, Image(String), Create(RecordedCreate), BadCreate, Stop(LeaseId), StopOwner(DidNostr),
                      List(Option<DidNostr>), Remove(LeaseId), Other { method: String, target: String } }
pub struct RecordedCreate { pub lease, pub owner, pub generation, pub installation, pub image_id, pub limits: RunLimits,
                            pub secret_sha256: [u8; 32] /* never the secret */, pub env_names: Vec<String>,
                            pub lease_deadline: UnixTime, pub period: u64, pub workspace: bool, pub not_after: MonoNanos }

pub struct ScriptedProxy;
impl ScriptedProxy {
    pub fn new(socket: impl AsRef<Path>, boot: BootId) -> Self; pub fn boot(&self) -> BootId;
    pub fn restart(&mut self, boot: BootId);                    // forgets the applied revision
    pub fn set_applied(&mut self, Option<AppliedRevision>); pub fn set_pod_auth_refused(&mut self, u64);
    pub fn query(&self, wait: u64) -> LeaseViewQuery;
    pub fn poll(&mut self, wait: u64) -> Result<LeaseView, ClientError>;   // remembers epoch/rev → next poll carries epoch & after
    pub fn last_view(&self) -> Option<&LeaseView>;
    pub fn report(&self, &ResultReport) -> Result<ResultAck, ClientError>;
    pub fn spawn(self, wait: u64) -> ProxyLoop;                 // background poller
}
pub struct ProxyLoop;   // latest() -> Option<LeaseView>; last_error() -> Option<String>; polls() -> u64; stop(self); stops on drop
```

How the scripted runner behaves:
- A create with the same lease and identity returns the existing container. A different owner, generation, installation or image gives 409 `container_identity_conflict`.
- A passed `not_after` gives 409 `create_expired`, and `workspace: Some` gives 400.
- A stop gives exit 143, and `DELETE` while running gives 409 `conflict`.

### 4. New crate skeletons (each `publish = false`, documented `lib.rs`, no binary yet)

Cargo discovers binaries automatically, so **wave 1 needs no manifest edit for them**: `src/main.rs` becomes the package's binary, and `stratum-report` adds `src/bin/stratum-probe.rs` for `stratum-probe`.

| Crate | Normal dependencies declared | Dev | Features |
|---|---|---|---|
| `stratum-pod-proxy` | anyhow, clap, getrandom, hex, rustix, serde, serde_json, sha2, stratum-gate, stratum-node-core, stratum-signer, stratum-work-wire, subtle, thiserror, tokio (+io-util), tracing, tracing-subscriber, zeroize | base64, stratum-work-wire[testing], tempfile | — |
| `stratum-runner` | anyhow, axum (+query), **bollard**, clap, getrandom, hex, rustix, serde, serde_json, sha2, stratum-node-core, stratum-work-wire, thiserror, tokio (+io-util), tracing, tracing-subscriber, zeroize | tempfile | `fake` (for `#[cfg(any(test, feature = "fake"))]`) |
| `stratum-node-sdk` | hex, serde, serde_json, sha2, stratum-node-core, stratum-work-wire, thiserror, zeroize | tempfile | — |
| `stratum-report` | anyhow, clap, hex, rustix, serde, serde_json, sha2, stratum-node-sdk | tempfile | — |
| `stratum-fake-docker` | anyhow, axum (+query), clap, getrandom, hex, rustix, serde, serde_json, time, tokio (+io-util, process, fs) | tempfile | — |

bollard is declared once in the workspace as `{ version = "0.22", default-features = false, features = ["pipe", "time"] }`.
- `pipe` is the Unix-socket transport (hyperlocal; its named-pipe half is Windows-only).
- `time` makes `State.StartedAt` a typed `time::OffsetDateTime` in bollard-stubs.
- The default `http` TCP transport is off, and so is every TLS feature: `cargo tree -p stratum-runner -e normal` shows no `rustls`, `ring`, `openssl` or `native-tls`.

The workspace also gains a `time` entry (`std`, `formatting`, `parsing`), used by `stratum-fake-docker` only.

### 5. Other manifest lines

- **Workspace.**
  - `[workspace.dependencies]` gains `stratum-gate`, `stratum-work-wire` and `stratum-node-sdk`, each `=0.1.0-alpha.3` plus a path.
  - `rustix` gains `time`.
- **Controller.** `stratum-controller` gains `stratum-work-wire`, and `stratum-work-wire[testing]` as a dev-dependency.
- **e2e.** `stratum-e2e` (dev) gains `stratum-work-wire` and `serde`, and its `stratum-gate` line became `stratum-gate.workspace = true`.
- **Store.** `stratum-store` gains `stratum-work-wire`, because §3.7 has `record_result(lease, &ResultReport, …)`. 0b may use it or leave it unused.
- **node-core README** lists the new groups and codes (it is the crates.io page and a doctest).
- **CLI.** `oxttl` moved from dev to normal dependency of `stratum-node-cli`, the only line changed in that crate. Q10: rust-version 1.87.
- **`.cargo/config.toml`** (new, Q22) has `[resolver] incompatible-rust-versions = "fallback"`.
- **Lock.** `Cargo.lock` gained new packages only (551 lines added, none removed or changed), so `--locked` works. `deploy/` is untouched; plan §3.10 gives `internal=` to wave-1 engineer H.

---

## Decisions I took

1. **Name of the parts struct.** `Enforcement` is already a published enum (`enforcing`/`enforced`). The `{authorisation, keys, work}` struct is therefore `EnforcementParts`, and its `authorisation` member reuses `Enforcement` instead of a new identical `Authorisation` enum.
2. **Manifest errors** are a struct `ManifestError { rule: ManifestRule, field }`, not one enum, with one `ManifestRule` variant per validation row plus shape rules (JSON, unknown, missing, wrong type, label, operation set). Validation walks the JSON member by member so every refusal names its field, such as `containers[1].modes`.
3. **Label rule.** `name` and `version` must be non-empty, at most 128 characters, with no control characters. The contract is silent; this keeps labels displayable.
4. **Modes and operations.** Modes must be exactly `["Read"]` or `["Read","Write"]`, in that order (the contract's shape). Operations must be non-empty and unrepeated.
5. **Grant fragment.** The authorisation subject is `<#app-<app hex>>` with no `acl:accessTo`, and per-container blocks include the `@prefix` line, so each block parses alone.
6. **No `node` member in the new POST bodies.** The contract lists only the body members plus `operation_id`, and the NIP-98 URL already binds the origin.
7. **`ResumeInstallationResponse.keys`** is a `KeyStatus` (`enabled`/`disabled`/`destroyed`); the contract only says `str`.
8. **`InstallationView`** is one type for the admin list and the tenant list and get. `grant` is `withdrawn` while any container's cleanup is pending.
9. **Job ceilings are integers.** `limits.job_max_cpus` is whole CPUs, multiplied by 1000 for millicpus. `job_max_timeout_secs` is capped at 43200 because the signing window `until` equals the deadline and the signer refuses more than a day ahead. Every new field applies live; `runner.max_concurrent_jobs` is capped at 256.
10. **`create_expired`** is in `ErrorCode` (409), because plan §3.3 lists it as a runner refusal code.
11. **`GET /v1/images/{id}`** answers 404 `image_absent` (plan table), and `RunnerClient::image` maps that to `Ok(None)`.
12. **Lease-view `max_body_bytes`** is the controller-computed minimum of the manifest's value and configuration; the proxy has no configuration.
13. **`LeaseSecret` details.**
    - `LeaseSecret::sha256` hashes the 32 bytes, not the hex text, and a test pins this.
    - `LeaseSecret::from_hex` is public, for the SDK.
    - The secret's only serde is a private `with` module used by `JobEnv`.
14. **Monotonic clock.** `MonoNanos::now` uses `rustix::time::clock_gettime(Monotonic)`, through the new `time` feature on the workspace rustix.
15. **`RandomUnavailable`** is the error type of every `generate()`, because getrandom 0.3's error does not implement `std::error::Error` without its `std` feature, which would otherwise break `?` into `Box<dyn Error>`.
16. **bollard is 0.22.0** with `pipe` and `time` (§3.14), with no runner rust-version override.
17. **Self dev-dependency.** `stratum-work-wire` lists itself as a dev-dependency with `testing`, so `cargo test -p stratum-work-wire` runs the double tests without a feature flag.

---

## Expectations

| ID | Tests | Mutation that fails them (tried and reverted where marked ✔) |
|---|---|---|
| E3b.5 (validation) | node-core `tests/manifest.rs`: `e3b_5_*` (18 tests, one per row: mode, mode set, path rule and its parts, operation, PUT/DELETE without Write, duplicate path, container count, limit ≤ 0, limit above ceiling, a default above a lowered ceiling at launch, tmp ≥ memory, timeout < 240, unknown members, shape, no echo, cpus decimals) | ✔ dropping the Write check fails `e3b_5_refuses_put_or_delete_without_write`; ✔ dropping the `profile/` check fails `e3b_5_refuses_paths_that_fail_the_path_rule` and `…_name_the_broken_part_of_the_rule` |
| E3b.20 (period maths) | node-core `tests/grant_schedule.rs`: `e3b_20_*` (6) | `latest_ended` without the `- 1` fails `e3b_20_a_period_becomes_eligible_when_it_ends` |
| E3b.30 (secret redaction unit) | work-wire `tests/lease.rs`: `e3b_30_debug_and_display_redact_the_secret_through_containing_structs`, `…_a_presented_secret_is_checked_by_its_hash`, `…_not_64_lower_case_hex_is_refused_before_hashing`, `…_never_echoes_a_bad_secret` | ✔ `Debug` printing the hex fails the redaction test; ✔ lower-casing and trimming the presented text before decoding fails `…refused_before_hashing` |
| E3b.32 (job limits) | node-config `tests/validation.rs`: `e3b_32_job_limit_ceilings_and_concurrency_have_the_contract_defaults_and_ranges`, `e3b_32_max_pod_body_bytes_stays_capped_at_50_mib`; `tests/schema.rs` field set; `tests/public_hash.rs` pinned text and hash, and every field changes the hash | changing a default (for example 4 → 8 CPUs) fails the defaults test and the pinned hash |
| E3b.34 (bollard alone) | work-wire `tests/boundary.rs`: `e3b_34_bollard_is_a_normal_dependency_of_stratum_runner_alone` (runs `cargo tree --locked -e normal -i bollard --workspace`; not `--offline`, so a fresh CI cache does not fail it for the wrong reason) | ✔ in a scratch copy of the workspace (the shared lock untouched), adding `bollard.workspace = true` to `stratum-store` made the same query list `stratum-store` and `stratum-controller` beside `stratum-runner`; in the real tree `--locked` would also fail first |
| E3b.35 (published types) | node-core `tests/installations.rs` (5), `tests/grant_schedule.rs` `e3b_35_*` (2: pinned grant bytes and hash `8e09552742f1101896ff6e4fdf8e8fd3f5b2467fba73e96d4513988687d233c8`, recomputation from rows), `tests/members.rs` (21 codes with statuses) | rendering `acl:accessTo` or changing the blank-line join fails the pinned-bytes test; serialising `DirectoryAppKey` as did text fails `e3b_35_directory_app_keys_are_bare_hex_as_the_controller_emits` |
| Supports E3b.12–E3b.25 | work-wire `tests/proxy.rs` (4), `tests/runner.rs` (5), `tests/scripted_proxy.rs` (1), `tests/lease.rs` `e3b_14_*`, `e3b_23_*` | serialising `ResultReport` through `Value` with a reordered struct, or dropping a member from the hash, fails `e3b_18_the_result_key_ignores_layout_and_changes_with_every_member` |

---

## Check results

Every check ran with this part's own target directory.

| Check | Result |
|---|---|
| `cargo fmt -p` (all 8 crates I created or own) `-- --check` | clean |
| `cargo clippy -p stratum-node-core -p stratum-node-config -p stratum-work-wire --all-targets --locked -- -D warnings` | clean; work-wire also clean with `--features testing` |
| `cargo clippy -p` (5 skeleton crates) `--all-targets --locked -- -D warnings` | clean |
| `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked` (node-core, node-config, work-wire with and without `testing`, 5 skeletons) | clean |
| `cargo test -p stratum-node-core --locked` | 294 passed, 0 failed (18 suites, doctests included) |
| `cargo test -p stratum-node-config --locked` | 164 passed, 0 failed (11 suites) |
| `cargo test -p stratum-work-wire --locked` | 37 passed, 0 failed (7 suites) |
| `cargo check --workspace --all-targets --locked` | **fails in one file only**: `stratum-controller/src/api/lifecycle.rs:292`, `MemberView` missing its four new fields (not a 0b or 0c file; see "Needs the lead" 1) |
| `cargo check --workspace --all-targets --locked --exclude stratum-controller` | passes (store, gate, CLI, e2e and the skeletons compile against the new types) |
| `cargo metadata` | the six new crates all have `publish = []` |
| `cargo +1.89 build -p stratum-runner --locked` | **not run: no 1.89 toolchain is installed** (only 1.99.1 and a nightly; no rustup) |
| MSRV reading instead | `cargo metadata` over the runner's whole normal closure (155 packages): **none declares a rust-version above 1.89**. 18 declare none, so are unverified: bollard 0.22.0, bollard-stubs 1.57.0-rc.29.10.0, hyperlocal 0.9.1, tower-service 0.3.3, tower-layer, hex, httparse, lazy_static, matchit, mime, serde_urlencoded, smallvec, stable_deref_trait, subtle, sync_wrapper, try-lock, utf8parse, want. bollard, bollard-stubs and hyperlocal are edition 2021 and use `Option::is_none_or` (stable since 1.82) and no let-chains. `cargo check -p stratum-runner` passes on 1.99. |
| `cargo test -p stratum-node-cli --locked` (with the pod server) | 230 passed, 1 failed (16 suites): only `no_step_3a_error_code_is_unknown_to_the_client` ("Needs the lead" 2) |
| `oxttl` closure (Q10) | `cargo metadata` over `stratum-node-cli`'s normal closure (101 packages): none declares a rust-version above 1.89; `oxttl` 0.2.4 and `oxrdf` 0.3.4 declare 1.87, `oxiri` 1.60, `oxilangtag` 1.63 |
| `cargo deny check`, `cargo audit` | **not run: neither tool is installed.** Q10's `cargo deny` condition for `oxttl` is therefore unchecked; its rust-version (1.87) half is met. When `cargo deny` runs, `hyper-named-pipe` (Windows-only, pulled by bollard's `pipe`) will be in the lock. |

The CI checks the plan names, as commands: `cargo +1.89 build -p stratum-runner --locked`, and `cargo tree -e normal -i bollard --workspace` (also the test above).

---

## Not done

- The 1.89 build, `cargo deny` and `cargo audit` could not run here (the tools are absent; see above). This is the evidence the wave-0 exit criterion asks to be logged, and it must still be run where a 1.89 toolchain exists.
- Nothing else in my file list is unfinished.

## Needs the lead

1. **Blocking: `crates/stratum-controller/src/api/lifecycle.rs:292`** (the controller-wiring step or engineer F) must add the four new `MemberView` fields, or the controller does not compile. **Verified** in a scratch copy of the workspace: these four lines, and nothing else, restore it, and `cargo clippy -p stratum-controller --all-targets --locked -- -D warnings` then passes (so the controller's tests compile too). The gate and store test suites do not build the controller, so no sibling's wave-0 tests are blocked.
   ```rust
   authorisation: None, // 3b-2: Some(parts.authorisation) while suspended
   keys: None,
   work: None,
   workspace: None,
   ```
   A literal `None` for all four compiles today, and F fills them in. `MemberView` is no longer `Copy`; the scratch build shows that no current use needed it.
2. **`crates/stratum-node-cli/tests/lifecycle.rs:767`** (`no_step_3a_error_code_is_unknown_to_the_client`, engineer G's file) now fails. It requires every `ErrorCode::ALL` entry to have a known exit code and a hint, but plan §3.11 sends job-only codes (`lease_*`, `outside_grant`, `busy`, `pod_auth_refused`) and the signer and runner codes to 21 on purpose. G should limit the loop to the codes a client can receive, or give the new client-facing codes their exit codes (39–44) and hints.
3. **The store defines parallel types.** 0b's store has its own `ApplicationState`, `InstallationState`, `GrantState`, `WorkspaceMode`, `JobState`, `LeaseState`, `JobCounts`, `OfferedContainer`, `JobResult` and `ResultKind`, with `String` identifiers, and it does not use `stratum-work-wire`. Their wire names are identical to node-core's, as I checked against the store's `as_str` tables, so the controller converts with `value.as_str().parse::<stratum_node_core::JobState>()` and IDs with `id.parse::<InstallationId>()`. `OfferedContainer` in the store holds `path: String, sha256: [u8; 32]`, and node-core's holds `ContainerPath` and `Sha256Digest`. D, E and F will meet two types with each of these names, so they should import the store's under an alias. The lead may prefer the store to use the node-core types; that is 0b's file. The store's `stratum-work-wire` dependency line is now unused and can be removed at the next lock change.
4. Run `cargo +1.89 build -p stratum-runner --locked`, `cargo deny check` and `cargo audit` on a machine that has them (CI), before wave 5.
5. `deploy/registry-workspace.sh` copies a fixed `internal=` list. The controller (and the store) now depend on `stratum-work-wire`, so an image build fails until engineer H adds `stratum-work-wire` (and the other new crates, never `stratum-fake-docker`) to `internal=`, as plan §3.10 says. I did not edit `deploy/`.
