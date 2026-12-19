# stratum-egress

The host-side network daemons of a Stratum node: the job egress service, the workspace egress proxy, the sidecar relay and the in-container bridge. Internal to the node: it is not published to crates.io (`publish = false`). Operator guides: [scheduled jobs](../guides/scheduled-jobs.md) (job egress), [workspace defaults](../guides/workspace-defaults.md#4-allowlist-egress-proxy-over-unix-socket-stratum-egress-proxy) (the proxy) and [deploy/README.md](../../deploy/README.md). The contract for job egress is [Step 4f](../expectations/step-4f.md).

## Four binaries

| Binary | Where it runs | What it does |
|---|---|---|
| `stratum-egress-jobs` | Host or the node's egress container | The one process with a route out for jobs. It polls the controller's `egress.sock` once a second, makes a socket for each lease the controller lists, and tunnels `CONNECT` through it to the destinations listed for that lease and nowhere else. It holds no key, no lease secret and no policy of its own. |
| `stratum-egress-proxy` | Host | An allowlisting HTTP `CONNECT` proxy on a Unix socket for members' workspaces, which have no network of their own. |
| `stratum-sidecar-relay` | Host, as root | Binds one Unix socket per configured sidecar port and forwards each connection to one fixed target. |
| `stratum-ws-bridge` | Inside a workspace | Turns those sockets into the loopback TCP ports, standard input and output, or `<name>:<port>` listeners that tools expect. |

## Commands

**`stratum-egress-jobs`**

| Flag | Default | Meaning |
|---|---|---|
| `--controller-socket` | the shared egress socket path (`/run/egress/egress.sock` in Compose) | The controller's egress socket. |
| `--bridge DIR` | required | Where `<lease>/egress.sock` is made. It must not be the lease bridge. |
| `--host-address CIDR` | none | An address the node host holds; repeat for each. Also read, comma-separated, from the variable `STRATUM_EGRESS_HOST_ADDRESSES`; the two are joined. An address in the list is never dialled as a LAN address, and with none the LAN class reaches nothing (`host_addresses_unset`). |

**`stratum-egress-proxy`**

| Flag | Default | Meaning |
|---|---|---|
| `--socket PATH` | required | The Unix socket to bind. |
| `--mode` | `666` | Octal mode of that socket; reach is gated by directory permissions and bind mounts. |
| `--allow PATTERN` | none | An extra allowed domain, exact or `*.suffix`; repeatable. |
| `--allowlist-file PATH` | none | A newline-delimited list added on top; repeatable. Text from a `#` onwards is a comment, at the start of a line or after an entry. A missing or unreadable file stops the proxy at start. |
| `--no-defaults` | off | Start from an empty list instead of the built-in harness and registry domains. |
| `--allow-port PORT` | `443` | Allowed destination ports; repeatable. Naming any port replaces the default, so name 443 again if it should stay. |
| `--allow-any-public-host` | off | Skip host-name matching: any host name passes. IP literals are still refused, `--allow-port` still applies and only public addresses are dialled. Refused together with `--allow`, `--allowlist-file` and `--no-defaults`. For a single-operator node only (ADR amendment of 19 December 2026). At start the proxy logs `egress mode: any public host` at warn level; in allowlist mode it logs the pattern count at info. |

The proxy answers only `CONNECT`. A plain `http://` request sent through it as an absolute-URI `GET` is answered `405`, in either mode, so open egress reaches HTTPS sites only. The allowlist is read once at start: restart the unit after changing a file.

One proxy per socket: before it touches the socket path it takes an exclusive lock on `<socket>.lock` (mode 0600, left in place). A second `stratum-egress-proxy` on a served socket prints `refusing to start` and exits **75**, having removed nothing; the first keeps its socket and keeps answering. The socket is removed only on the owner's clean stop, with the lock still held. See [stratum-instance-lock](stratum-instance-lock.md).

The proxy resolves a listed name once and **drops** every answer that is not public (loopback, private, link-local, the cloud metadata addresses, and the other non-public ranges); it refuses the request (403) only when no public answer remains, and otherwise tries the public answers in order. It connects to an address it resolved, so there is no second lookup to race. A name with one public and one private answer is therefore reachable, through the public one. This differs from the job egress service (`stratum-egress-jobs`), which classifies **every** address of the answer and refuses the **whole** answer if any one is outside the destination's class (for an external destination, any non-public address; for a LAN destination, any address outside `egress.lan_cidrs`); see [Scheduled jobs](../guides/scheduled-jobs.md).

**`stratum-sidecar-relay`** reads `/etc/stratum/sidecars.toml`. Each `[[sidecar]]` has a `name` (a single DNS label), a `port`, and exactly one target: `connect = "host:port"`, or `container = "<name>"` with `container_port = <port>`, a port on that container's own loopback reached from inside its network namespace (needs root; the container's process is looked up through the Docker API and checked again on every connection). The top-level settings are `socket_dir`, `docker_socket`, `socket_owner`, `socket_mode` and `idle_timeout_secs`. The example in `deploy/examples/sidecars.example.toml` has no active routes. Use the relay only for services shared by all workers with this mount. Use [private pod applications](../guides/pod-applications.md#per-member-workhorse-stores) for individual grants.

The relay rejects unknown keys, duplicate name and port pairs regardless of case, and the reserved name `stratum-hub`. Use a real directory owned by root or the relay user without group or other write access. Ensure the worker can traverse it. Existing directory permissions are preserved. One relay per `socket_dir`: before any socket is touched it takes an exclusive lock on `<socket_dir>/.sidecar-relay.lock` (mode 0600, left in place), for every socket in the directory at once. A second relay exits **75** with nothing removed; the first keeps every socket. Startup refuses non-socket entries at the configured paths. Clean shutdown and startup error handling remove only the sockets this instance bound, with the lock held. `--check` validates configuration without taking a lock, inspecting socket paths or contacting destinations.

**`stratum-ws-bridge`** has four subcommands: `egress` (`--listen`, default `127.0.0.1:8118`, to `--socket`, default `/run/egress/egress.sock`), `gateway` (`--listen` `127.0.0.1:8119`, `--socket` `/run/gateway/gateway.sock`), `stdio` (`--socket`, default `/run/memory/memory.sock`) and `sidecars` (`--dir` `/run/sidecars`, `--rescan` seconds, default 10).

## What the job service enforces

The order of a tunnel, from `jobs/mod.rs`: the method must be `CONNECT` and the target `host:port`; the lease must be in a fresh view (answered within 300 seconds) and before its deadline; the lease's rate limit (30 `CONNECT` in any 60 seconds, refused ones counted) is charged; the destination must equal an entry of the lease's list exactly, before anything is resolved; then the resolved addresses are checked against the class, and for an external destination the opening `ClientHello` must name that destination. The byte limits per lease and per member per day are counted here and reported to the controller. The full order and its test names are in [Step 4f](../expectations/step-4f.md) (SJ100 onwards).

## What it deliberately does not do

- It never terminates TLS and holds no certificate; for an external tunnel it reads the opening `ClientHello` far enough to read the server name, and counts every byte after it.
- It holds no secret value, no key and no policy: what a lease may reach comes from the controller's view.
- The workspace proxy is a different trust decision from the job service: it serves a member's own workspace from an allowlist the operator writes, and it does not know about leases.
