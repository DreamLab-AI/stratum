# stratum-hub

A host daemon that serves stdio [MCP](https://modelcontextprotocol.io) servers to
workspace containers over Unix sockets, so the workspace holds no credentials
and needs no network route.

A [Stratum](https://github.com/DreamLab-AI/stratum) workspace is a container
with `network_mode: none`. It reaches host services only through sockets in a
directory bind-mounted into it. The hub runs on the host, keeps each MCP
server's credentials in a root-owned file, and exposes the servers on those
sockets. Nothing the workspace sends can choose a command, an argument, an
environment value, a working directory or a target.

> [!WARNING]
> **Pre-release (`0.1.0-alpha`).** The configuration schema and the library API
> may change before 0.1.0.

## Two kinds of server

| Kind | Process | Socket | Use for |
|---|---|---|---|
| `resident` | one long-lived child shared by all clients | `<socket_dir>/stratum-hub-<port>.sock`, MCP streamable HTTP at `POST /<name>/mcp` | **stateless** servers |
| `per_connection` | one child per connection, stopped when it closes | `<socket_dir>/<name>.sock`, raw stdio | **stateful** servers, one process per session |

The workspace's socket bridge turns a socket named `<name>-<port>.sock` into
`<name>:<port>`, so a resident server is `http://stratum-hub:9720/<name>/mcp`
inside the workspace. A per-connection socket has no `-<port>` suffix, so the
bridge's TCP scan ignores it; reach it with the bridge's `stdio --socket`
mode. The exact name `pod-<32 lowercase hex digits>` is reserved for a private
installation, including IDs made entirely of digits. Use a separate socket
directory for each member and keep it out of the shared TCP relay directory.

## Install and run

```sh
cargo install stratum-hub --version <version> --locked   # a pre-release needs --version
stratum-hub --check --config /etc/stratum/hub.toml   # validate, print the sockets
stratum-hub --config /etc/stratum/hub.toml
```

A systemd unit is in the repository at `deploy/host/stratum-hub.service`.

## Review the server set

Several resident services can share the same socket. Use `--list-servers` to see the configured names and connection kinds without launching any children. It prints a sorted comma-separated list, or `none` for an empty configuration. Treat the inventory as private.

```sh
stratum-hub --config /etc/stratum/hub.toml --list-servers
stratum-hub --config /etc/stratum/hub.toml --check --expect-servers resident:web-researcher
```

The second example assumes the operator approved exactly one resident. Replace the example with the independently reviewed set. Use the same `--expect-servers` argument on the daemon command to reject drift before binding any sockets. Added, missing, repeated or changed entries fail the comparison. Order is immaterial. Without the flag the daemon accepts any valid configuration.

Also verify the actual executable, arguments, account, environment file and permitted clients. The list checks names and kinds only. A command can change behind the same name. Anyone with access to the resident listener can address its other routes even if their assistant profile omits them.

## Configuration

```toml
socket_dir = "/var/lib/stratum-sidecars"
socket_owner = 327675      # uid allowed to connect; unset keeps the daemon's own
socket_mode = "600"
port = 9720

[[server]]
name = "web-researcher"
kind = "resident"
command = "/usr/local/bin/web-researcher-mcp"
env_file = "/etc/stratum/hub/web-researcher.env"   # root-owned, 0600, KEY=value
env = { LOG_LEVEL = "warn" }
user = "stratum-mcp"          # an unprivileged user; a server left as root can read the host
working_dir = "/var/lib/stratum-hub/web-researcher"
scope = "node"                # or "member" for a hub mounted into one member's workspace; unset reads as "node".
                              # D22: a "node" server with env_file, env or a credential-shaped arg is refused by --check --max-tenants N above 1

[[server]]
name = "catalogue-session"
kind = "per_connection"
command = "/usr/local/bin/catalogue-mcp"
max_connections = 16
user = "stratum-mcp"
```

Every table refuses unknown keys. Names match `[a-z0-9][a-z0-9-]{0,62}`;
`command` and `working_dir` are absolute paths. A `[limits]` table bounds body
size, request time, line length, requests in flight and connections; the
example in the repository (`deploy/examples/hub.example.toml`) lists each with
its default.

## Credential-shaped arguments

With `--max-tenants N` above 1, `--check` refuses a node-scoped server that
holds an `env_file`, any `env` value or a credential-shaped argument
(`--token`, `--authToken`, `-e API_KEY=abc`, `--header "Authorization: Bearer
..."`, `://user:pass@`, `?token=`, a known prefix such as `ghp_`, `-u
user:secret`). Plain options such as `--token-limit`, `--auth-mode=none`,
`--no-auth` and, on non-web schemes, user information without a password
(`git@github.com`, `postgres://user@host/db`) are accepted; on `http(s)` and
`ws(s)` URLs any user information (`https://TOKEN@host`) is refused. This is a heuristic that reduces accidents, not a guarantee: a
secret passed as a bare argument, as `-p hunter2` or as an unlabelled base64
or hex string is not seen. `scope = "member"` (a hub mounted into one
member's workspace only) is the real control.

## What the hub guarantees

- **Names select, nothing else.** An unknown name is `404`.
- **A cleared environment.** A child gets `PATH`, `LANG` and a `HOME` of its
  `working_dir` (else a private directory under the hub's `STATE_DIRECTORY`,
  else `/`), then the `env` table, then the `env_file`, and nothing of the
  daemon's. An `env_file` that is not a regular file, or is
  readable by group or others, stops the server from starting.
- **Bounded.** Request body, request time, line length from a child, requests
  in flight, HTTP connections and sessions all have limits.
- **Shared children are protected from their callers.** A resident server
  receives only `tools/*`, `resources/list|read|templates/list`, `prompts/*`,
  `completion/complete` and `ping`; any other method, including a
  `notifications/*` method carrying an id, is `-32601` and never reaches the
  child. A client that leaves cannot orphan a starting child, and timeouts
  alone do not restart one.
- **Servers can run unprivileged.** `user` and `group` (a name or a number)
  drop each child to an unprivileged user. A server left as root with the
  Docker socket reachable is host root; give every server a `user`. There is
  no supplementary-group list: the toolchain offers none without `unsafe`.
- **No orphans.** Each child runs in its own process group; the group is killed
  when the child is stopped. A process the child starts *outside* its group,
  such as the far end of `docker exec -i`, ends only when its input does, which
  the hub always closes first.
- **No window at socket creation.** A socket is created in a private staging
  directory, given its owner and mode, then renamed into place.
- **Nothing sensitive in logs.** Names, sizes, durations and error classes only;
  never bodies, method names or environment values. A child's standard error is
  read and discarded, and only its line and byte counts are logged, unless the
  server sets `stderr = "journal"`.

`GET /healthz` on the resident socket reports each server's name, state,
restart count and last error class, and nothing else.

## Licence

AGPL-3.0-only. See `LICENSE`.
