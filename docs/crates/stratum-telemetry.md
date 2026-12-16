# stratum-telemetry

The host daemon that carries federated hardware telemetry between Stratum nodes, and only while someone is watching. Internal to the node: it is not published to crates.io (`publish = false`). The operator's install steps and protocol notes are in [deploy/README.md](../../deploy/README.md#federated-telemetry); this page is the reference for the binary.

## What it is for

`systemscape --federation /run/telemetry` shows the hardware of every federated node. The runner mounts the host's telemetry directory at `/run/telemetry` read-only (`STRATUM_WORKSPACE_TELEMETRY_DIR`). This daemon fills that directory with the local host's frame and with the frames of its peers, which it asks for over Stratum federation messages. Reading a frame file is the only signal that someone is watching; with nobody watching on either side the only traffic is one read of the local node's message list a minute.

The [Stratum TUI hardware panels](../../crates/stratum-node-cli/README.md#hardware-panels) also read this directory. Opening System or Activity signals demand in the same way as opening Systemscape.

## Command

| Flag | Variable | Default | Meaning |
|---|---|---|---|
| `--stratum-bin` | `STRATUM_BIN` | required | The `stratum` client. Every request to the node is made through it, so request signing stays in the one place that does it. |
| `--key-file` | `OPERATOR_KEY` | required | The operator's key file, passed to that client. The file is never read here. |
| `--systemscape-bin` | `SYSTEMSCAPE_BIN` | required | The `systemscape` binary that probes this host. |
| `--name` | `LOCAL_NAME` | required | This host's name in peers' views: 1 to 16 of `A-Z a-z 0-9 . _ -`, not starting with a dot. |
| `--dir` | `TELEMETRY_DIR` | `/var/lib/stratum-telemetry` | The frame and history files, mounted into workspaces. Made `0755`. |
| `--state-dir` | `TELEMETRY_STATE_DIR` | `/var/lib/stratum-telemetry-state` | Private state: the probe's own slot recording. Made `0700`. |
| `--peer NAME=DID` | `TELEMETRY_PEERS` | at least one | A peer, by the name it has in the directory and its node DID. Repeat the flag or comma-separate the variable. A repeated name or DID, the local name, or a bad DID refuses the start. |
| `--no-record` | none | off | Do not record this host's slots; peers then get no catch-up history. |

The unit is `deploy/host/stratum-telemetry.service`; the example environment file, `deploy/examples/telemetry.example.env`, lists the variables with no values.

## Messages

Three message kinds, each `<PREFIX><sender name>:<JSON>`, at most the federation content limit (4,096 bytes as the content sits in the rumor, escaped):

| Prefix | Body | Meaning |
|---|---|---|
| `STRATUM_TELEMETRY:` | a `systemscape --probe` frame, `{"v":1,…}` | A live frame, unchanged from the timer script that this daemon replaced, so an older peer still reads it. |
| `STRATUM_TELEMETRY_WANT:` | `{"v":1,"since":T}` | Someone on the sender is watching: send frames, and every recorded slot that opened after `T`. |
| `STRATUM_TELEMETRY_HISTORY:` | `{"v":1,"rows":[…]}` | Recorded 150-second slots in `systemscape --record` row format, merged by slot time on arrival. |

The sender name inside a message is informational. The receiver names files after the peer it configured for the verified sender DID, never after the content.

## Timing

| Rule | Value |
|---|---|
| A viewer read of a frame file keeps the host "watched" for | 60 seconds |
| A watched host sends each peer a want every | 120 seconds |
| A peer whose newest want is under this old is served | 330 seconds |
| A served peer gets a frame every | 150 seconds |
| A want not seen before is also answered with recorded slots, at most | 2 hours |
| Idle: the message list is read once every | 60 seconds |
| The loop's tick | 1 second |

## Files

In `--dir`, each written by renaming a dot-named temporary into place so a reader never sees half a file, and the daemon never opens a target file itself (an open of a target is always a viewer): `<name>.json`, a host's latest frame, whose modification time is when the frame was taken; and `<name>.history.jsonl`, the recorded 150-second slots, one JSON row per line.

## What it deliberately does not do

- It holds no key and signs nothing. It runs the `stratum` client with the operator's key file.
- It does not probe or record unless it has to: the probe runs while frames are needed, and recording runs all the time unless `--no-record` is given.
- It does not trust a message's own claim of who sent it.
