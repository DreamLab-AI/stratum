# Step 4b: `stratum-hub` host run (8 December 2026)

A run of the released `stratum-hub 0.1.0-alpha.9` on a real mesh node, as root, built there from the tagged source in the pinned `rust:1.99-slim-bookworm` image. The daemon was started by hand from a temporary directory, not from its systemd unit, with two test servers: a resident one (`user = "nobody"`, a group, a root-only `env_file`) and a per-connection one (`user` by numeric id). The child was a 30-line stdio MCP server that reports its own identity and the names of its environment variables. Nothing was installed on the node and the directory was removed afterwards.

## What it shows

| Case | Observed |
|---|---|
| **H7**: only the configured uid can connect | Both sockets were created `srw-------`, owned by the configured uid. That uid listed tools. A different uid got `Permission denied` on the HTTP socket and on the per-connection socket. |
| **H2**: cleared environment, strict credentials file | The resident child saw exactly `HOME`, `LANG`, `PATH` and the one name from its `env_file`; the per-connection child, with no `env_file`, saw exactly `HOME`, `LANG`, `PATH`. With the credentials file at mode 640 the daemon refused to start and named the file. |
| A child runs as the configured user (not covered by `cargo test`, which runs unprivileged) | Both children reported uid 65534, gid 65534 and an empty supplementary group list; `ps` showed the resident child owned by `nobody` under a root parent. |
| A hub that is not root refuses the configuration | Started unprivileged, the same configuration was refused before anything ran. |
| **H5**, **H6** | The per-connection child ended with its connection. On `SIGTERM` both sockets were removed and no child remained. The log held names, pids and durations only; the test credential did not appear in it. |

## What it does not show

- The systemd unit and its hardening were not used.
- `HOME` was `/` because no `STATE_DIRECTORY` was set; the per-server home the unit provides was not exercised.
- **H8** (every profile server answers from inside a workspace) needs a node with a workspace and is not run.
- One node, one run.

## Second run: under the systemd unit (8 December 2026, `0.1.0-alpha.10`)

The hub was installed on a mesh node with the shipped `deploy/host/stratum-hub.service` and a configuration of eight resident servers and one per-connection server, each child started as an unprivileged system user with one supplementary group.

**The released `0.1.0-alpha.10` hub did not start under the unit.** It gave each socket to the configured owner and then tried to set its mode, which needs `CAP_FOWNER` once the file belongs to someone else; the unit grants `CAP_CHOWN`, `CAP_SETUID` and `CAP_SETGID` only. The service restarted 209 times with `Operation not permitted` on the socket path. The first run above, as root with every capability, could not have shown this.

The fix sets the mode before the owner (the socket is still inside the hub's private staging directory between the two steps). Built from that commit, under the same unit:

| Observed | |
|---|---|
| Service state | `active`; both sockets present, `srw-------`, owned by the configured uid |
| Resident servers | All eight answered `tools/list` over the hub's HTTP socket (2 to 25 tools each); a name that is not configured got `no such server` |
| Per-connection server | Initialised, listed 56 tools and completed a `tools/call` in 0.6 s |
| Children | Nine processes, all owned by the configured unprivileged user |
| Log | Names, pids and timings only |

Still not shown: **H8** from inside a workspace, and the per-server home directory.

A released `0.1.0-alpha.10` hub therefore needs either the fix (on `main`) or `CAP_FOWNER` added to the unit.
