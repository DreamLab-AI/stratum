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
