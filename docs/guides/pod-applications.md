# Supervised pod applications

A member can install a tool once and call it from the CLI, Codex, Claude Code or another MCP client. Each installation has its own pod grant, key, worker and call queue. The operator approves an immutable image. The member reviews the grant and chooses which assistants can call the tools. This first version serves members of the local node.

For the wider design, see [how to choose a job, sidecar or broker](../design/extensions.md) and the [extension checks](../expectations/extensions.md). The example below exercises the local sidecar contract.

## Try the echo application

Use a **development node** with a runner. Build the controller and pod proxy from this checkout. The sidecar profile needs `0.1.0-alpha.29` or later: the published alpha.28 libraries and client predate it. The default [image build](../../deploy/README.md) at alpha.29 takes the libraries from crates.io. For a checkout with later library changes, pass `--build-arg STRATUM_LIBRARIES=source` for the workspace targets, including the node and proxy, and keep development tags separate from release tags; the CLI bundled inside the node image still comes from the pinned release. Install the operator and member CLI with `cargo install stratum-node-cli --version 0.1.0-alpha.29 --locked`, or from this checkout with `cargo install --locked --path crates/stratum-node-cli`.

In the tenant daemon's host shell, build the [SDK example](../../crates/stratum-node-sdk/examples/echo_sidecar.rs). Replace the sample image ID with the one the runner sees.

```sh
docker build -f deploy/Dockerfile --target echo-sidecar \
  --build-arg STRATUM_LIBRARIES=source -t stratum-echo:dev .
image=$(docker image inspect --format '{{.Id}}' stratum-echo:dev)
jq --arg id "$image" '.image_id = $id' \
  crates/stratum-node-sdk/examples/echo.manifest.json > echo.json
```

Review the image ID and manifest on the operator machine. Run `stratum application add echo.json` using the usual operator key and admin connection. The example returns its input. The pod grant model requires at least one container, so give it a dedicated empty test folder. It has read access there even though the example never reads it.

On the member machine, use the member's existing key with mode 0600 and the node's canonical origin. The application ID comes from the catalogue. The installation ID comes from the consent flow.

```sh
export STRATUM_ORIGIN=https://node.example.org
export STRATUM_KEY_FILE="$HOME/.config/stratum/member.nsec"
stratum app catalogue
stratum app install "$APPLICATION"
stratum app capabilities
printf '%s\n' '{"message":"hello"}' | stratum app invoke "$INSTALLATION" echo --yes
stratum app stop "$INSTALLATION"
stratum app start "$INSTALLATION"
```

Consent starts supervision. Wait for `ready` in `app capabilities` before invoking. The result is `{"message":"hello"}`. A stopped or unreachable service exposes no tools. `app list` and `app show` report whether supervision is enabled. The controller may still be waiting for a slot, a key or a worker.

| Action | Effect |
|---|---|
| Member runs `app stop` | Pause supervision, cancel pending launches, revoke current leases and stop the container. Keep the grant, key and pod data. |
| Member runs `app start` | Enable supervision again. The next worker gets a fresh lease. |
| Member runs `app withdraw` | End the installation and use the existing ACL cleanup and key destruction flow. |
| Operator withdraws an application | Close the catalogue entry to new installations. Existing installations continue. |
| Operator disables an application | Stop all its installations and disable their keys. This is final. |

In `stratum tui`, press **A** for Applications. Use **j/k** to select an entry, **Enter** to review withdrawal or reapproval and **y** to confirm. A changed entry cancels confirmation. New manifests, egress changes and permanent disablement use the existing `stratum application` commands. Operator approval never grants access to a member's pod.

## Connect an assistant

For a trusted local MCP client, set its stdio command to `stratum` and arguments to `["app", "mcp", "<installation-id>"]`. Supply the same origin and key file settings as above. This authorises the client to invoke **every tool in that installation**. The bridge has no install, consent, lifecycle or administrative tools. Every call goes through signed member dispatch.

For an isolated workspace, keep the key outside the workspace. Run a **member-private** [Stratum hub](../../crates/stratum-hub/README.md) under a dedicated account with a private socket directory. Only that member's workspace may reach the socket. Never put it on a node-wide sidecar volume. Replace the example ID everywhere with the member's installation ID. The hub account must be able to read the member key and execute the source-built CLI.

```toml
socket_dir = "/run/member-apps"
socket_mode = "600"

[[server]]
name = "pod-0123456789abcdef0123456789abcdef"
kind = "per_connection"
command = "/usr/local/bin/stratum"
args = ["app", "mcp", "0123456789abcdef0123456789abcdef", "--origin", "https://node.example.org", "--key-file", "/etc/member/stratum.nsec"]
max_connections = 4
```

Make the socket available at the private path in the workspace, mapping ownership to the workspace user. Use this profile, or append just the feature to an existing profile.

```toml
schema = "stratum-profile/1"

[[feature]]
name = "echo"

[feature.mcp.pod-0123456789abcdef0123456789abcdef]
command = "/usr/local/bin/stratum-ws-bridge"
args = ["stdio", "--socket", "/run/member-apps/pod-0123456789abcdef0123456789abcdef.sock"]
```

Use `stratum-skills project --profile /etc/stratum/profile.toml --member-apps /run/member-apps` with the workspace's usual store, registry and home. Pass the same `--member-apps` option to `check` and `serve`. Leave shared relays in `/run/sidecars`. A reviewed skill declares `mcp = ["pod-0123456789abcdef0123456789abcdef"]`. The reserved server name implies `requires = ["capability:0123456789abcdef0123456789abcdef"]`. Other features can use that requirement explicitly.

Projection asks the bridge for its installation ID and live tool list without executing profile commands. Run projection again after availability changes to add or remove managed server entries and Tier 0 links. Skill search and listing cache availability for up to 30 seconds. Each `skills_load` for a pod-backed skill checks the installation’s live tools again. This affects discovery through the skill server. Files already mounted in the workspace remain readable. The controller checks each invocation even on an existing connection.

### Per-member workhorse stores

Use a matching source build of the runner, workspace image, attach script and skills CLI. Keep the normal shared skill store setting for a workspace without member applications. For a mixed workspace, build a separate reviewed store for each member. This is independent of the writable member skill store.

Start with the reviewed base catalogue and source. Set BINDINGS to the private directory generated by your extension builder after checking the member’s installations. It contains catalogue.toml, profile.toml and skills/. Each entry must be a new Tier 0 sidecar skill with action keep and exactly one distinct pod MCP server. Its profile feature must have the same name as the skill and use the exact bridge command and socket layout above. The base profile supplies all other settings. Review the inputs before building. File validation cannot establish who consented.

```sh
stratum-skills build --strict --source "$SOURCE" --catalogue deploy/skills/catalogue.toml \
  --bindings "$BINDINGS" --base-profile deploy/workhorse/profile.toml --out "$NEW_STORE"
stratum-skills profile check --profile "$NEW_STORE/profile.toml" --mcp deploy/workhorse/mcp.json
```

Use a fresh destination. You can also pass [a project overlay](../crates/stratum-skills.md#reviewed-project-replacements). Discard unsuccessful builds. The combined store is private and includes the merged profile. Keep a copy of the last working store.

1. Prepare a dedicated operator-owned host directory outside all workspace, relay, project and bridge paths. Under it create one directory per member’s full lowercase public key hex. Never give a workspace access to this parent. Check actual mount paths for aliases and symlinks. Runner overlap checks are lexical.
2. Under each owner place the reviewed store at `skills/` and the private hub’s socket directory at `sockets/`. Give the tenant-mapped workspace UID 65532 read and traverse access to its store and permission to connect to its sockets. Keep keys elsewhere. The hub can bind through a short path in its own mount namespace to stay within the Unix socket path limit. For owners without applications, provide an ordinary reviewed store and an empty sockets directory. In that owner's private hub configuration, declare `scope = "member"` for every server: its `socket_dir` reaches one member's workspace only, so a server there may hold an `env_file` on a node that admits several members. A server with no `scope` is read as `"node"`, and on such a node `stratum-hub --check --max-tenants N` and `stratum-host.sh check --hub-config PATH --max-tenants N` (item 11) refuse it if it holds an `env_file` (D22, [stratum-hub](../crates/stratum-hub.md#configuration)). Declare `"member"` only for a directory mounted into one workspace: the hub cannot see the mounts, so the declaration is yours.
3. Set `STRATUM_WORKSPACE_BINDINGS_ROOT` to that host root and unset `STRATUM_WORKSPACE_SKILLS_DIR` in the tenant defaults. The runner flag is `--workspace-bindings-root`. Provision every owner before enabling it. Missing host directories prevent workspace creation. Both directories mount read-only in that owner’s workspace, at `/run/skills` and `/run/member-apps`. Jobs receive neither.
4. Recreate workspaces during an agreed maintenance window. Attach reads the combined profile. For stores containing profile.toml, project, check and serve probe private pod sockets under /run/member-apps by default. Check the projection report and test each approved application as that member. After withdrawal, stop the corresponding bridge and rebuild the affected store. Recreate the workspace after replacing a mounted directory, as an existing mount can retain the old directory.

## Worker contract and limits

- Use `"profile":"sidecar"`, `"workspace":"none"` and one to sixteen distinct names in `tools`. Each name matches `[a-z][a-z0-9_-]{0,23}`. Calendar schedules, interval schedules and manual job runs are refused. The existing pod, secret, egress and resource checks still apply.
- Poll `LeaseClient::exchange` roughly once a second. Send the last answer with its dispatch ID or send no answer when idle. Only the proxy identifies the lease. A worker needs no listening port, member key or direct controller access.
- Discovery uses signed `GET /api/v1/installations/capabilities`. Signed `POST /api/v1/installations/{id}/service` takes `operation_id` and `running`. Signed `POST /api/v1/installations/{id}/invoke` takes `operation_id`, `tool` and an `arguments` object. One call can be outstanding per lease. Arguments are limited to 16 KiB, worker frames to 32 KiB and the reply wait to eight seconds.
- An unanswered call **may have executed**. A repeated operation ID cannot redeliver the call during the node's replay retention window. A new ID is a new request. The audit log records the tool and installation. Arguments and results stay out of the operation journal. Keep durable state in granted pod folders.
- Readiness expires after 12 seconds without a poll. A full reconciliation can expire a worker after 30 seconds of silence, allowing the same grace after controller restart. Workers share ordinary job limits, lease deadlines, retries and the wait for the previous container to stop. There is a 30-second cooldown after a terminal job. Expect gaps during replacement.

## Shared tools

This source build supports an optional operator broker. Start the controller with `--provider-socket /run/provider/broker.sock` only after reviewing its operator policy and verifying exclusive access. Give the controller access to just that socket through a private mount. Only the broker and controller may access its enclosing directory. Anyone who can connect can assert member identities. Keep the directory separate from the proxy, runner, signer, tenant, hub and workspace directories. The broker must reject requests when it cannot enforce policy.

Reserve `shared_` tool names for calls which may disclose input to a provider. Review this access before approval and installation. Use the matching source-built CLI and disclose the destination, policy revision, permitted classes and cost to each member. A signed invocation opts into dispatch by including `stratum_provider` in its argument object on a shared tool. The worker can veto by returning an error. To continue, its entire successful output must equal `{"dispatch":true}`. The controller checks the live lease again and sends **the original signed arguments** to the broker. A worker cannot supply alternate input or receive the broker's answer. The answer goes to the invoking client after a further live lease check. Revocation cannot recall data already sent. Ordinary local calls use the existing exchange.

The wire protocol uses one Unix stream per dispatch. The controller writes a UTF-8 JSON object then closes its write half. The fields are `owner` (member public key in lowercase hex), `generation` (integer), `application`, `installation`, `lease`, `dispatch` (four distinct identifier fields), `tool` and `request` (signed argument object). Brokers should match one explicit grant and debit durable per-member budgets before sending data. Treat the dispatch ID as single use. Return one JSON object containing the same `dispatch` and an object-valued `output`, then close. A refusal closes without a payload. There is a four-second broker deadline and a default 16 KiB response cap. Missing sockets, timeouts, mismatched replies and oversized responses fail the call. Do not retry an ambiguous result automatically. The application audit records invocation. Provider accounting belongs to the broker.

A member may explicitly request a WAV reply by setting `stratum_provider.response_type` to `audio/wav` in the signed arguments. Only these requests allow a broker frame up to 512 KiB. The output must contain exactly `mimeType` set to `audio/wav` and `data` containing standard base64 WAV bytes. The controller checks the envelope, base64 and RIFF/WAVE signature. The trusted broker must validate the codec, payload length and duration. The CLI returns the object under `output` in JSON mode. The MCP bridge presents a single audio content block. Treat audio as untrusted input and require the user's permission before playback. Request, worker and lease limits stay the same.

## Check a local extension

The opt-in test runs a **trusted binary directly as your account**. The simulated container engine provides no sandbox. Use synthetic data and a disposable test environment. The controller, gate, signer, lease proxy, pod server, CLI and MCP bridge are real local processes.

Set `STRATUM_TEST_SIDECAR_DIR` to a directory containing these three files.

- `worker` is an executable that accepts `--lease-dir PATH`, as in the echo example.
- `manifest.json` declares a local sidecar with a dedicated writable or readable pod folder. The test sets the simulated image ID.
- `probe.json` specifies one deterministic read-only call. The CLI and MCP bridge each issue it once. An optional `steps` array exercises further calls on the same installation, checking a JSON Pointer in each returned output.

```json
{
  "tool": "echo",
  "arguments": {"message":"hello"},
  "expected": {"message":"hello"},
  "steps": [
    {"tool":"echo", "arguments":{"message":"again"}, "pointer":"/message", "expected":"again"}
  ]
}
```

Use the same `STRATUM_TEST_POD_SERVER` executable as the integration suite. Run from the Stratum checkout.

```sh
STRATUM_TEST_SIDECAR_DIR=/absolute/path/to/package \
  cargo test --locked -p stratum-e2e --test e2e external_sidecar_contract -- --ignored
```

The test installs the application for a temporary member and starts a private hub. It checks the reviewed skill store and all four harness configurations, then compares the signed CLI response with the response through the workspace stdio bridge. It checks that a second member who knows the installation ID can neither list nor invoke the tools. One owner connection stays open through stop, restart and withdrawal. It must lose access after stop, see the tools again after restart and lose access again on withdrawal. The test also checks fresh connections, verifies the audit count and checks that reprojection removes the server and skill links. Test the pinned image on the tenant daemon separately before deployment.

To test the publisher’s actual skill, set `STRATUM_TEST_SIDECAR_BINDER` to a trusted executable that supports `bind NEW_DIRECTORY PACKAGE_DIRECTORY BUILD_SHA256 INSTALLATION_ID`. The test computes the digest of the package’s build.json and supplies the temporary installation ID. The binder must produce the [private binding inputs](#per-member-workhorse-stores). Without this option the test uses a minimal skill. A digest computed inside the test cannot replace independent release approval.

To verify an installation alongside a project’s existing skills, set `STRATUM_TEST_WORKSPACE_SKILLS` to an absolute directory containing `catalogue.toml` and the skill directories. Set `STRATUM_TEST_WORKSPACE_CONTROL` to the name of a shared Tier 0 skill that works without external services. The test builds the combined store with the SDK’s workhorse profile and MCP registry. It checks each dependent workflow’s installation status and the shared skill in all four assistant configurations while the owner has access, when another member tries the same installation and after the owner stops the service. Omit both variables to use the minimal store.

A step can specify an `operation_id` to exercise the CLI with a preselected operation. A shared probe uses shared steps throughout. Supply an offline provider fixture for these steps. The test checks the authenticated identity, application, installation, tool, exact arguments and fresh dispatch on each call. Use `"expected":{"$dispatch":true}` to compare the value at the step’s JSON Pointer with the dispatch ID observed at the broker. For example, a write can check the returned `/version`. Use isolated test data for any write.

A shared probe can also supply `peer_steps` in the same format as `steps`. The second test member first tries the original installation and must be denied. After the original member withdraws, the second member consents to a separate installation of the same application. The CLI signs each peer step as that member. The test verifies the new owner and installation on every forwarded call, checks the replies and withdraws the second installation. Supply a trusted fixture that grants each identity its intended role and retains the required test data across calls. The report includes the number of verified peer steps. Use a fresh disposable store for each run.

For a concurrency check on a disposable node, the test harness can set `STRATUM_TEST_PEER_PAIR` to a JSON array of three extra steps. This input comes from the trusted test runner and requires a provider fixture and existing peer steps. Use independent read-only requests with distinct expected results, literal expected values and fresh operation IDs. After the sequential steps, a third member installs the application independently and signs the first extra step to establish access. The second and third members then sign one request each on their own installations. This keeps the single pending request limit per lease intact. The listener waits for both dispatches before answering either. It matches signed arguments in either order, verifies the installation and owner, then invokes the fixture concurrently. Each client checks its own result. The fixture must handle concurrent calls safely. Unset the variable after the test.

For a shared tool with a `stratum_provider` argument, the external test checks the authenticated identity and argument binding for the CLI and MCP calls. By default a synthetic listener returns the expected object. To exercise an actual broker, set `STRATUM_TEST_PROVIDER_FIXTURE` to a trusted, offline executable. It receives one synthetic frame on standard input and writes its broker reply on standard output. No live accounts, credentials or destinations belong in this test.

### Compose deployment of a provider

Use a controller build with `STRATUM_PROVIDER_SOCKET` in the help for `stratumd serve`. Set `STRATUM_PROVIDER_DIR` to an absolute, private host directory containing only `broker.sock`. Add `-f deploy/compose.provider.yml` to the existing node Compose files and inspect the rendered configuration before rollout. The overlay keeps the existing command and adds a read-only bind to the controller alone. Compose refuses to create the source directory. An older controller can silently ignore the environment variable.

For rootless Docker, check the controller's actual UID and GID maps before assigning socket ownership. Use mode 0700 for the directory and 0600 for the socket, with access restricted to the mapped controller identity and trusted host administration. Keep policy files, accounting and keys outside the mount. Start with an empty grant list. Verify an unauthorised call fails before enrolling any member. Stop the provider and remove the overlay to withdraw the route. Preserve the usage ledger across restarts and rollbacks.
