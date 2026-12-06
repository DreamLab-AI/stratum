# Step 4b Slice 1 trial on the target host (local interactive workspace)

Run on 6 December 2026 on the target host: the multi-tenant node project
(`node`, `signer`, `gate`, `pod`, `proxy`) on the rootless node daemon and the
tenant project (`runner` with `deploy/tenant-compose.workspace.yml` and 8 × 10 GiB
ext4 workspace slots `slot0`..`slot7`) on the separate rootless tenant daemon
(Docker 29.9.2 each, btrfs storage).

Admin API remained on loopback (`127.0.0.1:7460`), member gate remained on
loopback (`127.0.0.1:7461`), and public ingress remained disabled throughout.
Hosts, users, UIDs, keys, DIDs, origins and paths are replaced by placeholders.

## Build and configuration

- Built the Step 4b Slice 1 workspace binaries (`stratumd`, `stratum-gate`,
  `stratum-runner`, `stratum`) from the workspace tree on the host and updated
  the `node`, `gate`, and `runner` images.
- Built `deploy/Dockerfile.workspace` (digest-pinned `debian:bookworm-slim` with
  `tmux`, `bash`, `coreutils`, `procps`, `less`, `ca-certificates`,
  `USER 65532:65532`, `WORKDIR /workspace`, zero declared `VOLUME`s) and loaded
  it into the tenant daemon.
- Configured `STRATUM_WORKSPACE_IMAGE=<workspace image id>` in the tenant env
  file and deployed `deploy/tenant-compose.workspace.yml` with
  `--workspace-image=${STRATUM_WORKSPACE_IMAGE:-}`.
- Verified `stratum status` reported `status: ready` and `ss -tln` showed only
  `127.0.0.1:7460` and `127.0.0.1:7461` listening.

## Host-side invocation

```bash
# Operator admits two throwaway members A and B:
stratum --key-file <operator.nsec> invite create <member-a-did>
stratum --key-file <member-a.nsec> join --invitation <inv-a> \
  --origin https://<canonical-origin> --connect 127.0.0.1:7461 \
  --node <node-did> --yes

stratum --key-file <operator.nsec> invite create <member-b-did>
stratum --key-file <member-b.nsec> join --invitation <inv-b> \
  --origin https://<canonical-origin> --connect 127.0.0.1:7461 \
  --node <node-did> --yes

# Member A attaches from a host PTY:
stratum --key-file <member-a.nsec> attach main \
  --origin https://<canonical-origin> --connect 127.0.0.1:7461

# Operator suspends and later resumes Member A:
stratum --key-file <operator.nsec> member suspend <member-a-did> --yes --wait
stratum --key-file <operator.nsec> member resume <member-a-did> --yes
```

## Observed results

| Acceptance check | Observed result |
|---|---|
| 1. Attach & private `tmux` in `/workspace` | Member A's first `stratum attach` reserved and assigned `slot0` on demand, started `stratum-<node16>-ws-<memberA16>-g1` on the tenant daemon, and opened a `bash` shell inside a private `tmux` server (`TMUX` set, `pwd=/workspace`, `id -u=65532`). |
| 1b. Hardened `workspace/1` container (`docker inspect`) | `ReadonlyRootfs: true`, `NetworkMode: none`, `CapDrop: ["ALL"]`, `SecurityOpt: ["no-new-privileges"]`, `User: 65532:65532`, `org.stratum.role: workspace`, `org.stratum.profile: workspace/1`, `org.stratum.slot: slot0`. |
| 2. Persistence across panes, detach, and fresh reconnect | In pane 1, wrote `step4b-slice1-ok` to `/workspace/hello.txt`, started `nohup sleep 300 >/dev/null 2>&1 &` (PID `30`), split into pane 2 (`tmux split-window -h`, `tmux list-panes \| wc -l` = `2`), and detached via `Ctrl-b d` (`stratum attach` exited `0`). Reconnecting from a fresh PTY returned the same 2 panes, `/workspace/hello.txt` (`step4b-slice1-ok`), and live PID `30` (`kill -0 30` succeeded). |
| 3a. Cross-member ticket isolation & single-use | Member A minted an attach ticket (`HTTP 200`, `slot0`). Member B presenting Member A's ticket to `GET /api/v1/sessions/stream` received `HTTP 403 {"error":{"code":"forbidden","message":"attach ticket belongs to another member"}}` without consuming Member A's ticket. Member A then consumed their own ticket (`HTTP 101 Switching Protocols`). Replaying the consumed ticket returned `HTTP 401 {"error":{"code":"unauthorized","message":"attach ticket is missing, expired, or already used"}}`. |
| 3b. Cross-member workspace & container isolation | Member B's `stratum attach` received `slot1` and its own worker `stratum-<node16>-ws-<memberB16>-g1`; `/workspace/hello.txt` was absent and `tmux list-panes \| wc -l` was `1`. |
| 3c. Live suspension cut-off & container removal | While Member A held a live `stratum attach` PTY, `stratum member suspend <member-a-did> --yes --wait` closed Member A's live session stream in **0.04 ms** (`stratum attach` exited cleanly), stopped and removed `stratum-<node16>-ws-<memberA16>-g1` on the tenant daemon in **108 ms** (`docker ps -a` showed 0 containers for Member A), and left Member B's workspace container running untouched. Post-warmup `suspend --wait` reached `enforced` in **2.06 s**. |
| 3d. Suspended reattach refusal | Member A running `stratum attach` while suspended exited with code **34** (`error: suspended: requester is suspended`). |
| 3e. Resume opens fresh session with `/workspace` intact | After `stratum member resume <member-a-did> --yes`, `stratum attach` started a fresh workspace worker and 1-pane `tmux` server (`tmux list-panes \| wc -l` = `1`, old `sleep 300` PID gone) where `/workspace/hello.txt` remained readable (`step4b-slice1-ok`). |
