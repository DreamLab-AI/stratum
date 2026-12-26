# D30 · Private tmux window views on an attached stream

Proposed 20 December 2026. Extends [D09](ADR.md) and the [D28 attach handshake](browser-client.md). Implementation for review after alpha.30.

**Accepted by the owner, 23 December 2026.** Built on `main` after `0.1.0-alpha.30` (`2dd7e17`, `a1c106e`; `crates/stratum-runner/src/workspaces/windows.rs`; [Docker evidence](../evidence/d30-docker.md)) and unreleased. The check through the gate with the deployed image, under Verification, is still to run.

**Limit: tmux version.** The workspace image has tmux 3.3a. The Docker and local tmux tests pass with that version. tmux 3.8 did not report the `active-pane` client flag this design asks for, so two clients in one split window may share the active pane there; each still keeps its own window. Settle this before the workspace image moves to a newer tmux: `real_private_view` fails on 3.8 as a reminder.

## Decision

Use opt-in WebSocket text controls on the existing authenticated stream. Keep the gate, signed request, origin binding, single-use ticket, owner and slot checks, revocation and shutdown paths unchanged. There is no new HTTP route. The client cannot supply a session, worker, index, pane, tmux format or command.

The runner advertises `x-stratum-windows: 1` on its internal 101 response. Only then may the controller forward these controls as frame tag 4. The same tag carries replies to the controller. Ordinary binary PTY frames and resize controls are unchanged. Older controllers ignore the probe. Older runners receive no unknown tags. Clients should hide the picker on timeout or an empty list and keep the ordinary terminal available. The panel and alpha.30 can ship independently. Enabling views needs a matching runner and controller and a workspace tmux supporting the client flags below.

## Client contract

Send each JSON object as one text frame, at most 256 bytes. Read replies only from text frames on this connection. Terminal output has no control authority.

1. Request `{"type":"window_list"}` on demand, at most once per second. Faster requests can be dropped. A reply looks like `{"type":"window_list","windows":[{"id":"@7","name":"Review","active":true,"activity":1797770843}]}`. Activity is tmux window activity in Unix seconds, with no inference about running jobs. Names are untrusted display text limited to 96 characters. Render as text. Use the opaque ID only on this attachment. The active flag follows this view after switching.
2. Show the name and ID for explicit confirmation. Freeze input, stop list requests and clear unsent keystrokes, paste, composition and drafts. Send `{"type":"window_switch","id":"@7","confirm":true}`. Cancellation before submission sends nothing. A client assertion cannot prove a human gesture, so the UI must actually ask.
3. The old view may still produce output until `{"type":"window_switched","id":"@7","nonce":"…"}`. Verify the pending ID, reset the terminal and decoder, and invalidate callbacks and queued input from the previous view. Reply with `{"type":"window_resume","nonce":"…"}` echoing that one-use value. Only then accept fresh input. Request a new list before another switch. On switch timeout, unexpected acknowledgement or disconnect, close the connection and require a fresh attach. Never automatically retry input.

## Isolation and tradeoffs

The runner keeps the verified container ID and ticket session. A separate fixed tmux metadata query uses that exact session. Limit the result to 128 windows and 64 KiB. Bind the snapshot to the tmux process and session IDs. Recheck the selected stable ID and name immediately before linking. A renumber can change the locator. It cannot substitute another window.

A shared `select-window` moves every attached client. A grouped session can fall through to a different window on closure. Instead, a fresh PTY creates a random, private, single-window session with `link-window`, `destroy-unattached` and the client flags `ignore-size,active-pane`. Check the linked window ID and attachment before handing over the PTY. A mismatch, stale target or invalid resume fails closed. The output pump completes in-flight frames, drops the old output stream and serializes the switch marker before new output. The input pump discards binary data until the matching resume. Input already delivered to the old PTY stays there.

Processes and their screen contents are still shared with anyone viewing that same window. Private selection does not grant exclusive editing. The original attach retains its existing tmux semantics until a private view opens. The runner never parses terminal content or synthesizes keystrokes. There is no extra workspace daemon. Each refresh costs a short metadata exec and each switch opens a new PTY. Stop requesting controls to roll back.

## Verification

Run `cargo test --locked -p stratum-controller -p stratum-runner -p stratum-work-wire --lib`. With Python 3 and tmux, run `cargo test --locked -p stratum-runner --lib real_private_view -- --ignored`. The latter uses two disposable local PTYs and a temporary socket. Before rollout exercise the deployed worker image through the gate, including a second attached client, target closure, resize, account revocation and disconnect cleanup.

### Docker lifecycle and review

Docker can retain a tmux client after both halves of its PTY socket close. Each attached exec therefore runs under a small Bash supervisor with a random, mode-0600 FIFO in the worker's private `/run/tmux`. The runner signals that channel through a separate bounded exec on retirement, failed upgrade, failed switch and normal stream teardown. Only the child of that supervisor receives the hangup. There is no lookup by mutable tty number. The workspace needs Bash 5.1 or newer and `mkfifo`. A daemon outage or a killed runner can still prevent cleanup. Do not treat loss of a transport as proof that a process exited.

A review found that a native tmux command could change the private session while the source still listed the original window. The runner now checks both session identities, source membership, attachment and the sole linked window on resume, refresh, switch and before forwarding each private-view input frame. This costs two concurrent metadata execs per private input frame. Prefer framed submissions and measure latency before enabling high-rate input. As with an ordinary terminal, external actions can race the interval between the last snapshot and a PTY write. This is not an exclusive lock on an application.

Run the [disposable Docker test](../../crates/stratum-runner/src/workspaces/windows/live.rs) on a test machine with a trusted local workspace image, using `D30_IMAGE=<local-tag> cargo test --locked -p stratum-runner --lib live_views -- --ignored --nocapture`. The fixture creates its own container with no network, host bind mounts or member keys. It uses tmux metadata and synthetic tee sinks. See the [December host evidence](../evidence/d30-docker.md).
