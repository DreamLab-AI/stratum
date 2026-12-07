# stratum-hub

The host daemon that serves stdio MCP servers to workspace containers over Unix sockets, and its binary, `stratum-hub`. Built for publication to crates.io (`cargo install stratum-hub`); the library exposes the configuration and the start-up path so the daemon can be driven from tests.

## What it is for

A workspace container runs with `network_mode: none` and reaches host services only through Unix sockets in a directory bind-mounted from the host, via the in-container bridge (`stratum-ws-bridge`). The hub puts MCP servers behind those sockets. The credentials a server needs stay in root-owned files on the host; the workspace holds none and gains no network route.

A hub is a port of the loopback MCP hub in the owner's agentbox: the same child supervision, id remapping and initialise handshake, bound to a Unix socket instead of a loopback port and with a configuration of its own.

## Two kinds of server

- **`resident`**: one long-lived stdio child per server, shared by every client, served as MCP streamable HTTP at `POST /<name>/mcp` on one listener, `<socket_dir>/stratum-hub-<port>.sock` (default port label 9720). The bridge exposes it inside the workspace as `http://stratum-hub:9720/<name>/mcp`. **Stateless servers only**: all clients share the process.
- **`per_connection`**: one socket per server, `<socket_dir>/<name>.sock`, with no `-<port>` suffix so the bridge's TCP scan ignores it. Each accepted connection starts the command and pipes the socket to the child's stdin and stdout until either side closes; then the child is stopped. For stateful servers (the first user is a governed memory server run unmodified, one process per session). `max_connections` caps sessions; a connection over the cap is closed at once.

## Command

| Command | Flags | What it does |
|---|---|---|
| `stratum-hub` | `--config <path>` (default `/etc/stratum/hub.toml`); `--check` | Loads and validates the config. With `--check` it prints the sockets it would create and exits. Otherwise it binds them and serves until SIGTERM or SIGINT, then stops every child and removes the sockets. |

The library exposes `Config` (`load`, `parse`, `socket_dir`, `servers`, `socket_paths`, `resident_socket`), `ConfigError`, `Limits`, `Server`, `ServerKind`, `Hub::start`, `HubHandle` (`socket_paths`, `resident_socket`, `shutdown`) and `StartError`.

## Configuration

One TOML file, host-only. Every table refuses unknown keys. The example is `deploy/examples/hub.example.toml`.

| Key | Meaning |
|---|---|
| `socket_dir` | Absolute path. A real directory owned by root or the hub's user, not writable by group or others. A symlink is refused. Created (0755) if absent. |
| `socket_owner` | Optional uid. Each socket is given to it, so only that user and root can connect. Needs root or `CAP_CHOWN` unless it equals the daemon's own uid. |
| `socket_mode` | Octal, default `600`, at most `777`. |
| `port` | Port label of the resident listener, default 9720. |
| `[limits]` | `max_body_bytes` (8 MiB), `max_line_bytes` (8 MiB), `request_timeout_secs` (120), `init_timeout_secs` (60), `header_timeout_secs` (10), `body_timeout_secs` (30), `max_in_flight` (16), `max_http_connections` (64), `stop_grace_secs` (2). None may be zero. |
| `[[server]]` `name` | `[a-z0-9][a-z0-9-]{0,62}`, unique across both kinds. A `per_connection` name must not end in `-<digits>`. |
| `kind` | `resident` or `per_connection`. |
| `command` | Absolute path. Children start with a cleared environment, so there is no `PATH` lookup. |
| `args` | Argument list, passed as given. |
| `env` | Table of variables, set after the allowlist. |
| `env_file` | Absolute path to a `KEY=value` file. Must be a regular file, owned by root or the hub's user, mode with no group or other bits (`0600`). Checked at load and at every start. |
| `working_dir` | Absolute path; also the child's `HOME`. |
| `max_connections` | `per_connection` only; default 8. |

## A child's environment

Built in this order, a later layer overriding an earlier one, and nothing else inherited:

1. `PATH` and `LANG` from the daemon (defaults `/usr/local/bin:/usr/bin:/bin` and `C.UTF-8` if unset), and `HOME` = `working_dir`, or `/`. The daemon's own home is never passed on.
2. The server's `env` table.
3. The server's `env_file`.

A child's stderr goes to the hub's stderr, so a server's own logging reaches the journal. The hub never logs bodies or environment values; a malformed `env_file` line is reported by number, not content.

## How a resident server is served

- The child starts when the hub does (in the background) and again on the first request after it dies. Consecutive failed starts back off from 0.5 s to 30 s; a successful start resets it. While in back-off, a request is answered `server unavailable` at once.
- The hub runs `initialize` against the child itself, once per start, and caches the result. A client's `initialize` is answered from that cache with a fresh `Mcp-Session-Id`, echoing the client's protocol version when the hub knows it. - A client's notifications are answered `202 Accepted` and **not forwarded**: the child is shared, so a client's `notifications/cancelled` would name a request id in the hub's own id space and cancel another client's call. The hub sends the child its own `notifications/initialized`. Requests are forwarded under a fresh hub id so clients that choose the same id do not collide, and the client's id is restored in the reply. A batch of up to 64 is processed in order under one deadline.
- A request a child makes of its client (sampling, roots) is answered with a JSON-RPC method-not-found error; a shared child has no single client to ask. Child notifications are dropped.
- `GET /<name>/mcp` is `405` (no server-initiated stream); `DELETE` is `200`.
- A request that never reached a child that has just died is sent once more to its replacement. A request the child had received is not repeated.
- A line from a child over `max_line_bytes` restarts the child. Three request timeouts in a row restart it too.
- Failures reach the client as JSON-RPC errors in an HTTP 200 with fixed text: `server unavailable`, `server timed out`, `server exited before replying`. Busy (`max_in_flight` reached) is HTTP 503 with `Retry-After: 1`; an oversized body is 413; a body or head that arrives too slowly is 408 or a closed connection.
- `GET /healthz` returns `{"ok": true, "servers": [...]}`. A resident entry has `name`, `kind`, `running`, `restarts` and `last_error` (a class such as `spawn_failed`, `init_timeout`, `line_too_long`, `exited`, or null); a per-connection entry has `active`, `max_connections`, `served` and `refused`. No command, argument, environment or text from a child.

## Invariants it holds

- **The path selects a name and nothing more.** The name is validated at load and again at each request; an unknown name is 404. No request field reaches a command, argument, environment, directory or target.
- **No window at socket creation.** A socket is bound inside `<socket_dir>/.hub-staging` (0700, recreated at each start), given its owner and mode there, and renamed into `socket_dir`. A socket left by a crashed run is replaced; a path that is not a socket is never touched; a socket something still answers on stops the start.
- **Every child leads its own process group**, and the group is signalled whenever the child is stopped: at session end, at restart and at shutdown. A `per_connection` stop closes stdin first (the only signal that reaches the far side of `docker exec -i`), sends `SIGTERM` to the group after `stop_grace_secs`, then `SIGKILL`; a resident child gets `SIGTERM` at once, then the same escalation. Every stop ends with `SIGKILL` to the group so a grandchild left behind does not survive.
- **One writer per child's stdin.** Resident requests are queued as whole lines to a single writer task, so a request that times out cannot leave half a message in the pipe.
- **One request per connection.** HTTP keep-alive is off, so the header deadline covers every request and an idle connection cannot be held open. The whole connection has a lifetime bound as well.

## What it deliberately does not do

- It does not authenticate callers beyond the socket's owner and mode. Anyone who can connect to a socket can use that server.
- It does not offer server-initiated streams, resumption, or sessions on a resident server. Use `per_connection` for a server with state.
- It does not apply a time limit to an idle `per_connection` session; the cap on sessions bounds it.
- It does not reach processes outside a child's group. For `docker exec -i`, the process inside the container is not in the hub's process group; it ends when its stdin does, and a server that ignores end of input there outlives the session.
- It does not read other projects' manifests; its configuration is its own file.

## Running it

`deploy/host/stratum-hub.service` runs the daemon as root, hardened like the relay unit, sharing `StateDirectory=stratum-sidecars` with `stratum-sidecar-relay.service`; run both as the same user or systemd re-owns the directory at each start. Without root the daemon works when `socket_owner` is unset or equal to its own uid. To give sockets to another uid it needs `CAP_CHOWN`.
