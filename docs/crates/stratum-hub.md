# stratum-hub

The host daemon that serves stdio MCP servers to workspace containers over Unix sockets, and its binary, `stratum-hub`. Built for publication to crates.io (`cargo install stratum-hub --version <version> --locked`; every release is a pre-release, so cargo needs the version). The crate is on crates.io at `0.1.0-alpha.23`; the library exposes the configuration and the start-up path so the daemon can be driven from tests.

## What it is for

A workspace container runs with `network_mode: none` and reaches host services only through Unix sockets in a directory bind-mounted from the host, via the in-container bridge (`stratum-ws-bridge`). The hub puts MCP servers behind those sockets. The credentials a server needs stay in root-owned files on the host; the workspace holds none and gains no network route.

A hub is a port of the loopback MCP hub in the owner's agentbox: the same child supervision, id remapping and initialise handshake, bound to a Unix socket instead of a loopback port and with a configuration of its own.

## Two kinds of server

- **`resident`**: one long-lived stdio child per server, shared by every client, served as MCP streamable HTTP at `POST /<name>/mcp` on one listener, `<socket_dir>/stratum-hub-<port>.sock` (default port label 9720). The bridge exposes it inside the workspace as `http://stratum-hub:9720/<name>/mcp`. **Stateless servers only**: all clients share the process.
- **`per_connection`**: one socket per server, `<socket_dir>/<name>.sock`, with no `-<port>` suffix so the bridge's TCP scan ignores it. Each accepted connection starts the command and pipes the socket to the child's stdin and stdout until either side closes; then the child is stopped. For stateful servers (the first user is a governed memory server run unmodified, one process per session). `max_connections` caps sessions; a connection over the cap is closed at once.

## Command

| Command | Flags | What it does |
|---|---|---|
| `stratum-hub` | `--config <path>` (default `/etc/stratum/hub.toml`), `--check`, `--list-servers`, `--expect-servers SET`, `--max-tenants N` | Loads and validates the config. With `--check` it prints the sockets it would create and exits; a server that holds an `env_file` and declares no `scope` is named on standard error. With `--list-servers` it prints the configured server set and exits. Otherwise it binds the sockets and serves until SIGTERM or SIGINT, then stops every child and removes the sockets. |

`--max-tenants N` takes the node's `membership.max_tenants` from `stratum.toml` (1 to 10000; the hub does not read that file). When N is above 1, any server of scope `node` (declared, or read so because it declares none) that holds credentials (an `env_file`, any `env` value, or a credential-shaped argument: the hub cannot know which variables are secret, so every `env` value counts; arguments count only when they look like credentials, see `args`) is refused with a message naming D22, the server and `membership.max_tenants`, and the hub exits non-zero before it binds anything (`Config::check_tenancy` in `src/config.rs`). `stratum-host.sh check --hub-config PATH --max-tenants N` runs this as item 11 ([host README](../../deploy/host/README.md)).

The optional `--expect-servers` check runs before either inspection mode or normal startup. Use a comma-separated list such as `resident:search,per_connection:editor` or `none`. See [reviewing the server set](../../crates/stratum-hub/README.md#review-the-server-set) for its scope and limits.

The library exposes `Config` (`load`, `parse`, `socket_dir`, `servers`, `socket_paths`, `resident_socket`, `check_tenancy`, `scope_warnings`), `ConfigError` (including `SharedCredentials`), `Limits`, `Scope`, `Server` (`name`, `kind`, `scope`, `scope_declared`, `holds_credential_file`, `holds_credentials`), `ServerKind`, `Hub::start`, `HubHandle` (`socket_paths`, `resident_socket`, `shutdown`) and `StartError`.

## Configuration

One TOML file, host-only. Every table refuses unknown keys. The example is `deploy/examples/hub.example.toml`. Each workspace mounting this directory can reach all its sockets. A separate process per connection isolates sessions but grants the same service access to each caller. Keep the [single-owner memory configuration](../../deploy/README.md#governed-memory-on-a-single-owner-host) out of multi-member installations.

| Key | Meaning |
|---|---|
| `socket_dir` | Absolute path. A real directory owned by root or the hub's user, not writable by group or others. A symlink is refused. Created (0755) if absent. |
| `socket_owner` | Optional uid. Each socket is given to it, so only that user and root can connect. Needs root or `CAP_CHOWN` unless it equals the daemon's own uid. |
| `socket_mode` | Octal, default `600`, at most `777`. |
| `port` | Port label of the resident listener, default 9720. |
| `[limits]` | `max_body_bytes` (1 MiB), `max_line_bytes` (8 MiB), `request_timeout_secs` (120), `init_timeout_secs` (60), `header_timeout_secs` (10), `body_timeout_secs` (30), `max_in_flight` (16), `max_http_connections` (64), `stop_grace_secs` (2), `restart_stable_secs` (30). None may be zero. |
| `[[server]]` `name` | `[a-z0-9][a-z0-9-]{0,62}`, unique across both kinds. A `per_connection` name must not end in `-<digits>`. |
| `kind` | `resident` or `per_connection`. |
| `command` | Absolute path. Children start with a cleared environment, so there is no `PATH` lookup. |
| `args` | Argument list, passed as given. Never printed by the hub (`Debug` shows only a count). Under D22 an argument counts as a credential only if it is credential-shaped (matched case-insensitively, camelCase split into words): an option whose name ends in `token` or `auth` or has a word such as `secret`, `password`, `passwd`, `passphrase`, `apikey`, `api-key`, `authorization`, `credential`, `bearer`, `private-key` or `access-key` (`--api-key=x`, `--authToken x`; `--author`, `--tokenizer`, `--max-tokens`, `--token-limit`, `--auth-mode` and anything starting `no-`, `without-`, `disable-` or `skip-` do not match); `NAME=value` with such a name (`-e API_KEY=abc`; `-e NAME` alone carries no value and is plain); a header value containing `Authorization:` or `Bearer `, or a header line with such a name (`X-API-Key: abc`); a URL with user information (on `http`, `https`, `ws` and `wss` any user information counts, as in `https://TOKEN@github.com/…`; on other schemes only a password counts, `://user:pass@`, so `git@github.com` and `postgres://user@host/db` do not); a URL query parameter named like a credential or `key`, `sig`, `signature`, `pwd` or `jwt`; a value starting `Bearer ` or `sk-`, `ghp_`, `gho_`, `ghs_`, `github_pat_`, `xoxb-`, `xoxp-`, `glpat-`, `AKIA`; or `-u`, `-U`, `--user` or `--proxy-user` followed by `user:secret` (not two numbers). Other single-letter options such as `-p` and `-k` are not read by name, since they are as often a port or a flag. This is a heuristic that reduces accidents, not a guarantee; `scope = "member"` is the real control. Any other argument on a node-scoped server is accepted, with a warning from `--check --max-tenants N` above 1 that args are visible to every member. |
| `env` | Table of variables, set after the allowlist. Under D22 any `env` value counts as a credential (see `scope`). |
| `env_file` | Absolute path to a `KEY=value` file. Must be a regular file, owned by root or the hub's user, mode with no group or other bits (`0600`). Checked at load and at every start. |
| `working_dir` | Absolute path; also the child's `HOME`. Without it, `HOME` is described under "A child's environment". |
| `user` | Optional. A numeric uid, or a name from `/etc/passwd`, that the child runs as. The hub resolves it when it starts and refuses to start at all if it cannot, or if it is not root and the user is not its own. With no `group` the child gets the user's primary group from `/etc/passwd`, never the hub's. See "Running a server as another user". |
| `group` | Optional, needs `user`. A numeric gid, or a name from `/etc/group`, used as the child's one group. There is no `groups` list: see below. |
| `stderr` | `"count"` (default) or `"journal"`. See "A child's standard error". |
| `idle_timeout_secs` | `per_connection` only, at least 1, default 3600. A session with no traffic in either direction for this long is closed and its child stopped. |
| `max_connections` | `per_connection` only; default 8. |
| `scope` | `"node"` or `"member"`; any other value is refused. `"node"`: every workspace that mounts this hub's `socket_dir` reaches the server. `"member"`: the `socket_dir` is mounted into one member's workspace only (a private hub, as in [pod applications](../guides/pod-applications.md)). The hub cannot see the mounts, so this is the operator's declaration. **No `scope` is read as `"node"`**, the reading that refuses more, and `--check` tells the operator to declare it when the server holds an `env_file` or `env`. Under D22 a `"node"` server with an `env_file`, any `env` value or a credential-shaped argument is allowed only while `membership.max_tenants` is 1 (`--max-tenants`). |

## A child's environment

Built in this order, a later layer overriding an earlier one, and nothing else inherited:

1. `PATH` and `LANG` from the daemon (defaults `/usr/local/bin:/usr/bin:/bin` and `C.UTF-8` if unset), and `HOME`. The daemon's own home is never passed on. `HOME` is the server's `working_dir`; if that is unset and the hub has a `STATE_DIRECTORY` (systemd sets it from `StateDirectory=`), a directory named for the server under the entry called `stratum-hub`, created mode 0700 and given to the server's `user`; otherwise `/`. The socket directory that the unit also lists in `STATE_DIRECTORY` is never used, since the workspace can see it. With `ProtectSystem=strict` a `HOME` of `/` is read-only, and tools that cache in `HOME` (npx, uv, node) fail, so give such a server a `working_dir` or run the hub under systemd.
2. The server's `env` table.
3. The server's `env_file`.

## A child's standard error

Servers often write tool arguments, results or credentials to stderr, and the hub's log must not hold request or response content (H6). So by default the hub reads each child's stderr through a bounded reader (8 KiB at a time, so a child that never stops writing cannot grow the hub and never blocks on a full pipe) and **throws the content away**. It logs, per server, only the running count of lines and bytes (`child stderr discarded server=… lines=… bytes=…`), at most once a minute when there is news and once when the child ends. `stderr = "journal"` on a server opts in to copying each of its lines (cut at 8 KiB) into the hub's log, at info level, for a server whose stderr is known to be safe; that is the one place the hub's log can hold what a child wrote. The hub never logs bodies, a client's method names or environment values; a malformed `env_file` line is reported by number, not content.

## Running a server as another user

A child inherits the hub's user. The shipped unit runs the hub as root, so a child with no `user` is root: it can read every root-readable file, including the other servers' `env_file`s, and it can use `/var/run/docker.sock`. **A server left as root, with the Docker socket reachable, is host root**: a bug or a prompt-injected tool call in that server owns the host, and the workspace can send it tool arguments. `ProtectSystem=strict` does not help, because connecting to a socket is not a write. Give every server an unprivileged `user`.

With `user` set, the hub applies the uid and gid with the standard library's `Command::uid` and `gid` after it forks, so the command starts without privilege and without any capability. This path is covered by unit tests of the name resolution and the capability check and by a test of the refusal; it has not been run end to end as a different uid, because the tests run unprivileged. The standard library clears the child's supplementary groups when the user changes, but ignores a refusal of that for want of `CAP_SETGID`, which would leave the child in the hub's own groups; so the hub refuses to start a server whose user differs from its own unless it holds both `CAP_SETUID` and `CAP_SETGID` (read from `/proc/self/status`). Setting a list of groups needs an unstable standard-library call (`CommandExt::groups`) or `unsafe`, which this workspace forbids, so **there is no `groups` key** (a `groups` key is refused as unknown). Where one extra group is needed, such as `docker` for a `docker exec` server, name it as `group`: it becomes the child's only group. Names are looked up in `/etc/passwd` and `/etc/group` only; a user known only to NSS or `userdb` needs its numeric id. The hub refuses to start if a name does not resolve, or if the target is not the hub's own user and group and the hub lacks `CAP_SETUID` or `CAP_SETGID`. Docker socket access is host root whatever the user, so a `docker exec` server is only as safe as that socket; prefer a socket proxy that allows `exec` into one container.

`env_file`s are read by the hub (root) before it changes user and are never readable by the child's user unless the file's own mode allows it, which it must not. `working_dir` must be writable by `user` already; the hub gives only its own per-server home under `STATE_DIRECTORY` to the user.

## How a resident server is served

- The child starts when the hub does (in the background) and again on the first request after it dies. A start runs in a task of its own, so a client that disconnects while a slow child initialises cannot orphan it: later requests join the same start, and shutdown stops a child that is still starting. Consecutive failed starts, and deaths less than `restart_stable_secs` after a start, back off from 0.5 s doubling to 30 s; only a child that has stayed up for `restart_stable_secs` resets it. While in back-off, a request is answered `server unavailable` at once.
- The hub runs `initialize` against the child itself, once per start, and caches the result. A client's `initialize` is answered from that cache with a fresh `Mcp-Session-Id`. The protocol version is the client's own when the hub knows it and it is **not newer than the version the child negotiated**; otherwise it is the child's, so a client is never promised a revision the child does not speak. The cached capabilities lose `logging`, `listChanged` and `subscribe`, since the hub offers no stream to deliver them and forwards no `logging/setLevel`.
- A client's notifications (a message with a method and no id) are answered `202 Accepted` and **not forwarded**: the child is shared, so a client's `notifications/cancelled` would name a request id in the hub's own id space and cancel another client's call. The hub sends the child its own `notifications/initialized`.
- Only these client requests reach a child: `tools/list`, `tools/call`, `resources/list`, `resources/read`, `resources/templates/list`, `prompts/list`, `prompts/get`, `completion/complete` and `ping`, plus `initialize`, which the hub answers itself. **Any other method that carries an id gets `-32601` from the hub and never reaches the child**, including `logging/setLevel`, `resources/subscribe` and any `notifications/*` method with an id, which would otherwise change a shared child's state or cancel another caller's request. Allowed requests are forwarded under a fresh hub id so clients that choose the same id do not collide, and the client's id is restored in the reply. A batch of up to 64 is processed in order under one deadline, and once that deadline has passed the rest of the batch is answered `server timed out` without being sent, so items reported as timed out are not executed; a longer one is refused while it is read.
- When the hub abandons a request (the deadline passes, or the client disconnects) it sends the child `notifications/cancelled` with **its own** hub id as `requestId`, so a child that honours cancellation stops the work, and the request keeps its in-flight place until that is sent. The pending entry is removed either way.
- A request a child makes of its client (sampling, roots) is answered with a JSON-RPC method-not-found error; a shared child has no single client to ask. The exception is `ping`, which is answered with an empty result. Other child notifications are dropped.
- `GET /<name>/mcp` is `405` (no server-initiated stream); `DELETE` is `200`.
- A request that never reached a child that has just died is sent once more to its replacement. A request the child had received is not repeated.
- A line from a child over `max_line_bytes` restarts the child. Three request timeouts in a row make the hub send the child a `ping` of its own with a deadline of at most 5 s; only a child that does not answer it is restarted. A slow tool call, or an unlucky caller, never restarts a shared child that is alive.
- Failures reach the client as JSON-RPC errors in an HTTP 200 with fixed text: `server unavailable`, `server timed out`, `server exited before replying`. Busy (`max_in_flight` reached) is HTTP 503 with `Retry-After: 1`, and a place is taken only once the whole body has arrived, so slow bodies cannot hold the places; an oversized body is 413; a body or head that arrives too slowly is 408 or a closed connection.
- `GET /healthz` returns `{"ok": true, "servers": [...]}`. A resident entry has `name`, `kind`, `running`, `restarts` and `last_error` (a class such as `spawn_failed`, `init_timeout`, `line_too_long`, `exited`, or null); a per-connection entry has `active`, `max_connections`, `served` and `refused`. No command, argument, environment or text from a child.

## Invariants it holds

- **The path selects a name and nothing more.** The name is validated at load and again at each request; an unknown name is 404. No request field reaches a command, argument, environment, directory or target.
- **No window at socket creation.** A socket is bound inside `<socket_dir>/.hub-staging` (0700, recreated at each start), given its owner and mode there, and renamed into `socket_dir`. A socket left by a crashed run is replaced; a path that is not a socket is never touched; a socket something still answers on stops the start.
- **Every child leads its own process group**, and the group is signalled whenever the child is stopped: at session end, at restart and at shutdown. Every stop, resident or per-connection, closes the child's stdin first (the only signal that reaches the far side of `docker exec -i`), sends `SIGTERM` to the group after `stop_grace_secs`, then `SIGKILL`. Every stop ends with `SIGKILL` to the group so a grandchild left behind does not survive.
- **One writer per child's stdin.** Resident requests are queued as whole lines to a single writer task, so a request that times out cannot leave half a message in the pipe.
- **One request per connection.** HTTP keep-alive is off, so the header deadline covers every request and an idle connection cannot be held open. The whole connection has a lifetime bound as well.

## What it deliberately does not do

- It does not authenticate callers beyond the socket's owner and mode. Anyone who can connect to a socket can use that server.
- It does not offer server-initiated streams, resumption, or sessions on a resident server. Use `per_connection` for a server with state.
- It closes an idle `per_connection` session after `idle_timeout_secs` (3600 s unless set); there is no way to turn the limit off. When a client half-closes its end (`socat`, `nc -N`) the hub keeps delivering what the child writes, for at most 10 s or until the child exits.
- It does not reach processes outside a child's group. For `docker exec -i`, the process inside the container is not in the hub's process group; it ends when its stdin does, and a server that ignores end of input there outlives the session.
- It does not read other projects' manifests; its configuration is its own file.

## Known limits

Left as they are, on purpose:

- **Socket ownership depends on separate namespaces.** The [sidecar relay](stratum-egress.md) takes its own directory lock and reserves `stratum-hub`. The hub rejects per-connection names ending in a hyphen and digits. Keep unrelated listeners out of this directory.
- **The hub's lock is `flock`,** local to a host; on a network filesystem it may be lost or per-client. The shipped layout does not use one.

- **The socket is owned by the workspace user** (`socket_owner`). The runner mounts `/run/sidecars` read-only. The socket owner can still change permissions through a separate writable path on the host or through an older writable mount. The hub does not check the peer's credentials at accept time. Keep the socket directory out of reach of other accounts.
- **`env_file` is opened with `File::open`**, which follows a symlink and blocks on a FIFO before the type check. The path is operator-controlled, so this is a hardening note only. The read is also blocking, inside async code; the file is bounded to 1 MiB.
- **Parent directories of `socket_dir` are not checked.** `socket_dir` itself must be a real directory owned by root or the hub and not writable by others; if a parent is writable by a less trusted user, the directory could be swapped between the check and the bind. The shipped `/var/lib/stratum-sidecars` layout is not exposed to this.
- **A tool call longer than `request_timeout_secs` (default 120 s) fails** with `server timed out`, and the hub cancels it in the child. Progress notifications (`notifications/progress`) from a child are **not delivered**: the hub answers every request as one `application/json` reply and offers no stream, so a client that extends its timeout on progress gets none. Raise `request_timeout_secs` for a server with long calls.
- **No caller identity.** Every client of a socket is equal; fairness between callers on one node is by the in-flight and connection caps only.

## Running it

`deploy/host/stratum-hub.service` runs the daemon as root, hardened like the relay unit (and with `MemoryMax=2G`, `TasksMax=512`, `PrivateDevices`, `ProtectKernelLogs`, `ProtectClock`, `RestrictNamespaces`, `RestrictRealtime` and `SystemCallArchitectures=native`), sharing `StateDirectory=stratum-sidecars` with `stratum-sidecar-relay.service`; run both as the same user or systemd re-owns the directory at each start. The capability bounding set is `CAP_CHOWN CAP_SETUID CAP_SETGID CAP_KILL`: the first gives sockets and server homes to their owners, the next two let the hub drop to a server's `user` and `group`, and `CAP_KILL` lets it signal the process group of a server run as another user (to stop a hung server and sweep what a session leaves behind); the child has none of them. The unit at the `0.1.0-alpha.22` tag lacks `CAP_KILL`; it is added on main after the tag. Without root the daemon works when `socket_owner` is unset or equal to its own uid and no server names another `user`. To give sockets to another uid it needs `CAP_CHOWN`.

## Host evidence

A run as root on a real node, covering socket ownership (H7), the child's user and environment, and the credentials-file refusal: [docs/evidence/step-4b/hub-host-run.md](../evidence/step-4b/hub-host-run.md). The systemd unit and the per-server home are not yet exercised.
