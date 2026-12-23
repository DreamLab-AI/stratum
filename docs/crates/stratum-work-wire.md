# stratum-work-wire

The wire types and blocking clients for the node's two internal Step 3b-2 sockets, `runner.sock` and `proxy.sock`, and the lease secret. Unpublished (`publish = false`): a library shared by the controller, the proxy, the runner, the egress service (`stratum-egress`) and the job library, and used by the end-to-end tests; never installed from crates.io.

Step 3b-2 shipped in alpha.4. The [two-daemon trial](../evidence/step-3/step-3b2-host-trial.md) records the host checks.

Diagrams: [NODE-06, the runner](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/node-06-runner.md) · [NODE-07, the pod proxy](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/node-07-pod-proxy.md) · [NODE-09, the work engine](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/node-09-work-engine.md)

## What it is for

The runner links `bollard`; the controller must not. The proxy and the job library need the lease-view and result shapes; they must not depend on the controller. And an internal protocol must not be published in `stratum-node-core`. So the types both ends of each socket speak live here, with a small blocking HTTP client for the controller's side of `runner.sock` and test doubles for both sockets.

## Public surface

- **Identifiers.** `BootId` and `Epoch` (16 random bytes written as 32 lower-case hex), `LeaseId` (the same form), `ParseHexIdError`, `RandomUnavailable`. Owner keys are written as 64 lower-case hex, never as `did:nostr:` text.
- **`lease`.** `LeaseSecret` (32 bytes from the operating system's generator; `sha256`, `from_hex`, `expose_hex`, `verify_presented`, which refuses anything but 64 lower-case hex and compares hashes in constant time; redacted in `Debug` and `Display`), `MalformedSecret`, `LEASE_SECRET_ENV` (`STRATUM_LEASE_SECRET`), `MonoNanos` (`CLOCK_MONOTONIC`), `NOT_AFTER_MARGIN` (30 s).
- **`runner`.** `RUNNER_SOCKET_PATH`, the `org.stratum.*` label names, the profile versions `job/1` (`PROFILE_VERSION`), `job/2` (`PROFILE_VERSION_EGRESS`), `wipe/1` and `workspace/1`, `container_name`, `CreateRequest` (unknown members refused), `RunLimits` (millicpus as `u32`), `JobEnv` (the fixed `STRATUM_*` names, two of them optional), `Created`, `Stopped`, `OwnerStopped`, `ContainerEntry`, `ContainerList`, `ContainerState` (`created`, `running`, `exited`, `absent`), `ImageFacts`, `Info`, `WireError` and the runner-only codes (`bad_request`, `not_found`, `conflict`, `daemon_unavailable`, `daemon_error`, `mount_source_missing`, `slot_too_small`, `wipe_running`, `wipe_failed`), and `RunnerClient`: one connection per call, 10 s default timeout, the create body zeroised after sending.
- **`proxy`.** `PROXY_SOCKET_PATH`, `LEASES_PATH`, `RESULTS_PATH`, `LEASE_RESULT_PATH`, `LEASE_SOCKET_NAME`, `JOB_LEASE_SOCKET_PATH`; `LEASE_SECS` (300), `MAX_WAIT_SECS` (30), `FALLBACK_SECS` (310), `ENDED_RETENTION_SECS` (300), `MAX_RESULT_BYTES` (64 KiB); `LeaseViewQuery` (`proxy` required; `epoch` and `after` together or neither; `wait`, `pod_auth_refused`; unknown or repeated parameters refused), `AppliedRevision`, `LeaseView`, `ViewLease`, `ViewLeaseState` (`claimed`, `started`, `ended`), `Outcome`, `JobResult`, `ResultReport`, `ResultAck`, `canonical_body_sha256`; and the sidecar exchange: `LEASE_EXCHANGE_PATH` (`/_lease/v1/exchange`), `EXCHANGE_PATH` (`/internal/v1/exchange`), `MAX_EXCHANGE_BYTES` (32 KiB), `Invocation`, `ToolReply`, `Exchange` and `WorkerExchange` (the lease, which only the proxy supplies, and the job's exchange).
- **`egress`** (Step 4f, slice 3). The egress service's side of `egress.sock`: `EGRESS_POLL_PATH` (`POST /internal/v1/egress`, polled every `POLL_SECS`, 1 s), the socket paths and names (`EGRESS_SOCKET_PATH`, `JOB_EGRESS_SOCKET_PATH`, `JOB_EGRESS_DIR`), `EgressPoll`, `UsageReport`, `EgressLeaseView`, `EgressView`, and the bounds the service enforces (`MAX_TUNNELS_PER_LEASE` 4, `MAX_CONNECTS_PER_MINUTE` 30, `IDLE_SECS` 60, `MAX_TUNNELS_PER_NODE` 32, `VIEW_FRESH_SECS` 300, `HOLD_FRESH_SECS` 10) and the poll accepts (`MAX_USAGE_ROWS` 512, `MAX_HELD` 4,096, `MAX_POLL_BYTES` 1 MiB). The view carries no lease secret and nothing a job could sign with.
- **`attest`.** The controller's attestation of a provider dispatch, which a service behind the operator broker (the team memory store) checks instead of believing the broker: `KIND` (27240, node-internal, never sent to a relay), `CONTENT`, `MAX_AGE_SECS` (60), `MAX_SKEW_SECS` (5), `Dispatch` (actor, generation, dispatch, tool, optional op, optional call), `sign` (a NIP-01 event through `stratum-node-core`, BIP-340 by `k256`) and `verify` (signer, kind, content, freshness, each tag exactly once and no others), `Attested`, `AttestError`; and what the call does: `call_digest`, the SHA-256 of the canonical encoding of `{"input","op","space"}`, carried in the `call` tag, and `canonical_json`, that encoding: RFC 8785 (JSON Canonicalization Scheme) restricted to integers of magnitude at most 2^53 - 1 (`MAX_CANONICAL_INTEGER`), any other number refused. The module documentation defines the form exactly and the tests pin RFC 8785's member-order vector and three digests computed with `sha256sum`. **Wire format changed on 21 December 2026** (the `call` tag): attestation was not yet turned on anywhere, since the dreamlab-stratum broker does not forward the field, so no deployed verifier was broken; a verifier built before the change refuses the new tag as malformed.
- **`testing`** (feature-gated). `ScriptedRunner` serves `runner.sock` from an in-memory model (its `POST /v1/workspaces/ensure` answers `reused: false` the first time for an owner, generation and slot and `reused: true` after, until `replace_workspace_workers` makes the next one `false` again, as the real runner does when a worker's configuration has changed); `ScriptedProxy` polls `proxy.sock` and posts results as the proxy does; `ProxyLoop` keeps polling in the background. All on plain threads, no Tokio.

## Invariants it holds

- **One definition per shape.** Every request and answer on the two sockets is one type here, with unknown members refused where the contract fixes the shape.
- **Secrets stay out of logs.** `LeaseSecret` never prints its value; `RunnerClient` zeroises the serialised create body.
- **The view carries hashes.** `ViewLease` holds `secret_sha256`, never the secret.

## What it deliberately does not do

- It does not serve either socket: the runner and the controller do.
- It is not published, and nothing in it is a stable public protocol.

## Known limits

- The test proxy applies a revision as soon as it is answered, unlike the real proxy, which reports it only after binding every listed socket; a test of that ordering needs the real proxy.

## Step 4f additions (slice 1)

Test support only: the scripted runner's `RecordedCreate` also keeps `period_start` and `period_end`, so a test can check what a container is told about its period; and `ScriptedRunner::fail_stops` / `allow_stops` make a stop of one container fail and leave it running, so a test can hold a container past the end of its lease. The wire types are unchanged in this slice.

## Step 4f additions: secrets (slice 2)

`ViewLease` gains `secrets`: the names the manifest declares, the only ones the proxy will ask for (absent when there are none). New in `proxy`: `SECRET_RELEASE_PATH` (`POST /internal/v1/secrets/release` on `proxy.sock`), `SecretReleaseRequest { lease, name }` and `LEASE_SECRETS_PREFIX` (`/_lease/v1/secrets/`).

## Start gate additions (issue 129)

Not run on a host; off by default. In `runner`: the profile versions `job/3` (`PROFILE_VERSION_GATED`) and `job/4` (`PROFILE_VERSION_GATED_EGRESS`), `GATE_TARGET` (`/.stratum/gate`), `RELEASE_DIR_TARGET` (`/.stratum/release`) and `RELEASE_MARKER` (`go`). `Created` gains `held` (the runner has verified the limits and not released the container) and `released` (the gate had already released it); each is absent from the answer when false, and from a runner without the gate. `ContainerEntry` gains `held` on the same terms, for a running, gated, unreleased container. `Released { state }` answers `POST /v1/containers/{lease}/release`, which `RunnerClient::release` calls. The runner's refusals gain `image_has_no_command` and `not_gated`. The scripted runner's behaviour for these is test support only. See [the runner page](stratum-runner.md#the-start-gate-issue-129).
