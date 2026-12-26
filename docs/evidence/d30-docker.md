# D30 private window views · 20 December 2026

PR #181, after the initial implementation at `2dd7e17`. Tested on Linux with Docker Engine 29.9.2, tmux 3.3a, Rust 1.89 and a disposable workhorse container. The runner test used its production frame pumps, Docker backend and view commands. The container ran as 65532 with a read-only root, dropped capabilities, no network and temporary filesystems for the workspace, tmux and test sinks. The fixture removed its own container. No member credentials or live sessions were involved.

The first run failed after switching. Docker reported three attached clients where two should remain. Dropping the old PTY left the client running. The per-exec stop channel fixed this case. A separate two-client review reproduced focus drift after creating another window in the private view. The final test exercised these observations.

| Case | Result |
| --- | --- |
| Two clients starting on the first window | Source stayed on the first window when the other selected the second. Only fresh, acknowledged input reached the second sink. |
| Switch back, disconnect, overlapping requests, disconnect during switch | The original observer was the only remaining client. Neither sink contained queued input. |
| Native window creation in the private view | Resume failed closed and the added sink stayed empty. |
| Concurrent private views | Distinct nonces. The wrong client's resume failed. The other client could resize to 100 by 30 and submit fresh input. |
| Active target exited | The private stream closed. No fallback to the neighbour. |
| Rename or exit between listing and confirmation | Both requests failed closed. |
| Source session removed while linked | The new input did not reach the surviving linked application. Final client count was zero and no supervisor FIFOs remained. |

Reproduction commands are in [D30](../design/window-views.md). Separate controller session tests exercised authenticated upgrades and revocation with a scripted runner. This Docker test starts at the runner frame boundary. It does not establish public-origin browser acceptance, recovery after a daemon crash, or deployment of a release.

## Second run · 23 December 2026

At `f2db122c`, from a fresh clone on another Linux host: Docker Engine 29.9.2, Rust 1.89, host tmux 3.8. The disposable container came from a workhorse image of 17 December 2026 (`sha256:5e9612be29df`, tmux 3.3a), which is not the image deployed on 23 December 2026. No member credentials or live sessions were involved, and the test left no container behind.

| Test | Result |
| --- | --- |
| `live_views` (the Docker cases above) | Passed |
| Library tests of the controller, runner and work wire | 519 passed, 0 failed |
| `real_private_view`, workspace with tmux 3.3a | Passed |
| `real_private_view`, host with tmux 3.8 | **Failed.** The source client's window did not change, but the private client did not report `active-pane` |

A separate check with two throwaway clients gave the same answer: 3.3a lists `ignore-size` and `active-pane`, 3.8 lists only `ignore-size`. Whether 3.8 dropped the behaviour or only the report was not established. The first section's limits still hold.
