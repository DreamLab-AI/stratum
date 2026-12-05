# Step 3b-2, wave 1: the Docker API calls `DockerBackend` makes

Date: 2026-12-05. Author: engineer A (runner). Reader: engineer B (`stratum-fake-docker`).
Source of truth: the module documentation of `crates/stratum-runner/src/docker.rs`. This file copies it, with the notes a fake needs. If the two differ, the module documentation wins, and I will update this file.

`DockerBackend` is bollard 0.22.0 (`pipe` feature: hyper over a Unix socket, HTTP/1.1, no TLS). Each request goes to the socket given by `--docker-socket`. The API version is pinned to **1.47**, so every path starts with `/v1.47`. bollard sends `Content-Type: application/json` on every request, bodiless ones included. The `Host` header holds the hex-encoded socket path (hyperlocal); ignore it.

## The calls

| # | Backend method | Method and path | Request body | What the runner reads from the answer |
|---|---|---|---|---|
| 1 | `info` | `GET /v1.47/info` | — | `ServerVersion` (string), `CgroupVersion` (string `"1"` or `"2"`), `CgroupDriver` (`"cgroupfs"`, `"systemd"` or `"none"`), `LiveRestoreEnabled` (bool), `SecurityOptions` (array of strings, for example `["name=seccomp,profile=builtin","name=rootless","name=cgroupns"]`) |
| 2 | `images` | `GET /v1.47/images/json` (no query string) | — | Array; each entry's `Id` (`sha256:<64 hex>`). **bollard's model requires every entry to carry** `Id`, `ParentId` (string), `RepoTags` (array), `RepoDigests` (array), `Created` (int), `Size` (int), `SharedSize` (int), `Labels` (object) and `Containers` (int). |
| 3 | `image` | `GET /v1.47/images/sha256:<64 hex>/json` | — | `Id` (must equal the ID asked for, or the runner treats the image as absent), `Config.Volumes` (object mapping path to `{}`; its keys are the volumes; absent or `null` means none). **404** means absent. |
| 4 | `create` | `POST /v1.47/containers/create?name=<name>&platform=` (`platform` is always present and empty) | the create body below | `Id` (64 lower-case hex digits) and `Warnings` (**must be present**, an array, may be empty). The status is 201. |
| 5 | `start` | `POST /v1.47/containers/<full id>/start` | none (empty) | Status only: 204, or 304 if already started. |
| 6 | `inspect` | `GET /v1.47/containers/<name or full id>/json` | — | See "The inspect answer". **404** means absent. |
| 7 | `list` | `GET /v1.47/containers/json?all=true&size=false&filters=<url-encoded JSON>` where the JSON is `{"label":["org.stratum.node=did:nostr:<64 hex>"]}` | — | Array; each entry's `Id`. The runner then makes call 6 by that ID for each entry, and skips an entry that answers 404 by then. The runner also checks the node label itself, so a fake that ignored the filter would be caught by the runner, not trusted. |
| 8 | `stop` | `POST /v1.47/containers/<full id>/stop?signal=SIGTERM&t=10` (the signal is named, so an image's `STOPSIGNAL` cannot replace SIGTERM) | none | Status only: 204; 304 (not running) and 404 (gone) are treated as success. |
| 9 | `kill` | `POST /v1.47/containers/<full id>/kill` (no query string, so SIGKILL) | none | Status only: 204; 409 (not running) and 404 (gone) are treated as success. |
| 10 | `remove` | `DELETE /v1.47/containers/<full id>` (no query string, so no force and no volume removal) | none | Status only: 204; 404 (gone) is success; **409 while running** is a refusal the runner passes on. |

Nothing else is ever called: no pull, logs, attach, exec, wait, events, stats, networks, volumes, version negotiation or `/_ping`. A 501 from the fake for anything else is right.

Errors: on any status that is not success (or 304), bollard reads the body as `{"message": "<text>"}` (a body that is not JSON is used as raw text). The runner keeps the status only and throws the message away.

## The create body

bollard omits a member whose value is `None`, so exactly these members are sent, with these values for every create:

```json
{
  "User": "65532:65532",
  "Env": [
    "STRATUM_LEASE_SECRET=<64 lower hex>",
    "STRATUM_LEASE_DEADLINE=<unix secs>",
    "STRATUM_POD=/pods/<owner 64 hex>/",
    "STRATUM_INSTALLATION=<32 hex>",
    "STRATUM_PERIOD=<n>"
  ],
  "Image": "sha256:<64 hex>",
  "Labels": {
    "org.stratum.node": "did:nostr:<64 hex>",
    "org.stratum.owner": "<64 hex>",
    "org.stratum.generation": "<n>",
    "org.stratum.installation": "<32 hex>",
    "org.stratum.lease": "<32 hex>",
    "org.stratum.profile": "job/1"
  },
  "HostConfig": {
    "Memory": 536870912,
    "MemorySwap": 536870912,
    "NanoCpus": 1000000000,
    "PidsLimit": 128,
    "LogConfig": { "Type": "none" },
    "NetworkMode": "none",
    "RestartPolicy": { "Name": "no" },
    "Mounts": [
      { "Target": "/run/stratum", "Source": "<lease bridge>/<lease 32 hex>", "Type": "bind", "ReadOnly": true }
    ],
    "CapDrop": ["ALL"],
    "CgroupnsMode": "private",
    "IpcMode": "private",
    "PidMode": "",
    "Privileged": false,
    "ReadonlyRootfs": true,
    "SecurityOpt": ["no-new-privileges"],
    "Tmpfs": { "/tmp": "size=67108864,noexec,nosuid,nodev" }
  }
}
```

- `Env` gains `STRATUM_PERIOD_START=<secs>` and `STRATUM_PERIOD_END=<secs>` for a scheduled installation. It never holds any other name. **Never write `Env` (or the request body) to a log, a state file or an error answer: it holds the lease secret.** The fake has to give `Env` to the job process, and that is all it may do with it.
- **`HostConfig.Binds` and `HostConfig.StorageOpt` are never sent.** Plan risk 2 asks the fake to refuse `Binds` and a `Mounts` bind whose `Source` does not exist, as the rootless daemon does (400; the daemon's text is "invalid mount config for type "bind": bind source path does not exist").
- `Cmd` and `Entrypoint` are not sent: the image's own apply. The fake appends `--lease-dir` itself (plan §3.9).
- The numbers above are the defaults. The runner sends the request's own values: `Memory` = `MemorySwap` = `memory_bytes`, `NanoCpus` = millicpus × 10⁶, `PidsLimit` = `pids`, the tmpfs `size=` = `tmp_bytes`.

## The cgroup files the runner reads after start

The runner reads these, by the full ID from the create answer, under its `--cgroup-root`:

```
<cgroup-root>/docker-<full id>.scope/cpu.max          "<millicpus × 100> 100000"   (for example "100000 100000")
<cgroup-root>/docker-<full id>.scope/memory.max       "<Memory>"
<cgroup-root>/docker-<full id>.scope/memory.swap.max  "0"   (MemorySwap equal to Memory gives 0)
<cgroup-root>/docker-<full id>.scope/pids.max         "<PidsLimit>"
```

Each file is read and trimmed. A missing file, or any other content, makes the runner kill the container (call 9) and answer `limits_verified: false`. So in ignore-limits mode the fake should withhold the files, or write `max`. The runner reads them right after `start` answers, so the files must exist by the time the start answer is sent.

## The inspect answer

The runner parses it with bollard's typed model, then reads:

- `Id` (64 lower hex), `Name` (a leading `/` is dropped), and `Image` (the image ID; if absent, `Config.Image` is used).
- `State.Status`: one of `created`, `running`, `paused`, `restarting`, `stopping` (reported as running), or `exited`, `stopped`, `dead`, `removing` (reported as exited). A missing or empty status is a malformed answer. Also `State.ExitCode` (int) and `State.StartedAt` (RFC 3339; `0001-01-01T00:00:00Z` means never started).
- `Config.User`, `Config.Labels`, `Config.Image`. **`Config.Env` is dropped as soon as the answer is parsed**, so a fake may include it, as Docker does.
- `ResolvConfPath`, `HostnamePath`, `HostsPath` (only whether each is a non-empty string).
- The top-level `Mounts`: `[{ "Type", "Source", "Destination", "RW" }]`. Docker lists the bind here as `{"Type":"bind","Source":"<lease bridge>/<lease>","Destination":"/run/stratum","RW":false}`. A `tmpfs` entry at `/tmp` is tolerated. Any other entry fails the profile comparison.
- `HostConfig`: echo back what the create sent. The runner compares `ReadonlyRootfs`, `CapAdd`, `CapDrop`, `SecurityOpt`, `Privileged`, `Devices`, `NetworkMode`, `PidMode`, `IpcMode`, `CgroupnsMode`, `Mounts`, `Binds`, `StorageOpt`, `Tmpfs`, `Memory`, `MemorySwap`, `PidsLimit`, `NanoCpus`, `LogConfig.Type` and `RestartPolicy.Name` with the profile it expects, so an inspect that drops or changes any of them gives `container_identity_conflict` on a repeated create.

bollard's model treats every inspect member as optional, but typed members must hold the right JSON type (for example `Config.Volumes` an object, `State.ExitCode` an integer).
