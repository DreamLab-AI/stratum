# Steps 3a and 3b-1 trial on the target host

Run on 5 December 2026 on the target host, under rootless Docker 29.9, from
the tag `v0.1.0-alpha.3`. The four images (`node`, `signer`, `gate`, `pod`)
were built on the host from the crates on crates.io and this repository.
Every trial ran as its own Compose project on its own ports and volumes, with
throwaway keys, beside the operator's own Step 2 node. The trial projects and
their files were removed afterwards; the images were kept. The operator's
node answered `ready` on its own version before, during and after.

Three projects were used: a fresh install, a restore target, and a Step 2
deployment that was then upgraded.

## Fresh install

| Check | Result |
|---|---|
| Build the four images from the tag | Built |
| Start; claim; set the canonical origin; restart the node | `/readyz` `ready`, signer reachable with a boot identifier, pod server reachable at the pinned version |
| Set the signer's export recipients (offline service) and the backup recipients | `set 1 recipient(s)`; configuration applied live |
| Two members invited and joined | Both `active`; each join wrote the profile card and its public-read ACL |
| Each member writes and reads their own pod | Bytes match |
| Public profile read without a key | Card printed |
| Suspend B with `--wait` | `enforced` at once; B's own request refused `suspended` (exit 34); A unaffected |
| B's profile while B is suspended | Still readable without a key |
| Resume B | B reads their pod again |
| Backup with all four services up | Format 3: `stratum.db.age`, `stratum.toml.age`, `node-key.age`, `pods.tar.zst.age`, `manifest.json`; "keystore sealed to 1 signer recipient(s)" |
| Suspend B, archive, remove | Archive reference recorded; removal names it and prints the purge time; the slot is freed (1 of 8 used) |
| Removed member's requests and profile | 403 "not an active member"; no public profile |
| Invite the removed key before purge | Refused `pod_data_present` (exit 36) with the hint to purge first |
| Purge while the node runs | Refused: the state directory is locked |
| Purge before the grace has passed (grace set to 0, so 120 s) | Refused, naming the time |
| Purge after the grace, node stopped | Prints the archive it rests on, then each name deleted |
| Purge again | Succeeds and deletes nothing |
| Invite the purged key again | Joins as generation 2 with an empty pod; the old file is 404 |
| Pod size limit set to 1 MiB, 3 MiB written | Over quota seen after 54 s; `PUT` refused 507 (exit 30); `GET` and `DELETE` still work |
| A 2 GB pod (40 files of 50 MB) | Written in 6.7 s; measured as 2,000,007,029 bytes; backup 4.2 s; member archive 5.1 s |

### Timed and scale checks

| Expectation | Measured |
|---|---|
| E3a.6: time from the suspension call to the first 403 `suspended`, with a control stream of successful requests running, five rounds | By the member: 15 to 126 ms. To the member's pod: 17 to 141 ms. The sampling interval was about 130 ms. The bound is 2 s. The control stream saw no failure. |
| E3a.22: a pod of 1,000,000 small files | Measured in about 1.2 s on each pass. 340 suspensions made across a pass, six of them overlapping the walk, each completed in at most 13 ms. A file among the million reads back through the gate. |
| E3a.18: purge does not cross a nested mount | `e3a_18_a_nested_mount_is_not_crossed`, which needs an unprivileged mount namespace, built from the tag and passed on the host. |

The million files were written straight into the pod volume, not through the
gate: at the member write limit of 10 a second that would take more than a day.

## Signer and networks

| Check | Result |
|---|---|
| Pod server from the host | No published port; not reachable on either of its addresses |
| Published ports | The node's and the gate's, on loopback only; refused on the host's other addresses |
| Listeners inside the gate | Member listener on every interface; proxy listener (7462) on the `proxy-gate` address only |
| Signer's mounts | `keys`, `signer-admin`, `signer-app` and nothing else: no anonymous volume |
| `docker compose stop signer` | Only the signer stops. The node stays up and reports `degraded` with the signer unreachable; a member's pod read still succeeds |
| Restart the node with the signer down | The node starts and serves `degraded` |
| Start the signer | `ready` within a second, with the signer's new boot identifier |

## Restore

Into a separate project, from the format 3 backup taken above.

| Check | Result |
|---|---|
| Restore without the signer's identity file | Refused; nothing written |
| Restore with both identity files | `restored`; two members listed as the backup held them |
| Signer alone, then `verify-restore` | `verified`, extends the backup's audit checkpoint |
| Node and pod server, then the gate | `/readyz` `ready` with `"restored": true`; a member reads the data written before the backup |

## Upgrade from Step 2

A Step 2 deployment was started from the Step 2 Compose file and the
`0.1.0-alpha.2` images already on the host, claimed, given one member with
data, and backed up. It was then upgraded in the order `deploy/README.md`
gives.

| Step | Result |
|---|---|
| Upgrade the gate first | The Step 3b-1 gate serves the member's read against the Step 2 node |
| Stop the node; `keymove` | "moved node key"; a second run reports nothing to do |
| Set the signer's recipients | `set 1 recipient(s)` |
| Start the signer, the node and the pod server | All four on `0.1.0-alpha.3`; `/readyz` `ready`; the public configuration hash changes, as documented |
| State volume afterwards | The database and the configuration only: no node key |
| The member's data | Reads back unchanged |
| Suspend, refuse, resume, profile | Work on the upgraded node |
| Backup after the upgrade | Format 3, beside the Step 2 backup |
| A Step 2 client against the upgraded node | `status` and a pod read still work |

The node started a moment before the signer answered, logged that it was
serving degraded, and settled once the signer was up. That is the designed
behaviour without `depends_on`.

## Found and changed

| Finding | Change |
|---|---|
| `limits.max_pod_body_bytes` accepted values up to 1 GiB, but the pod server has its own fixed limit of 50 MiB. A setting above that was honoured by the gate and then refused with 413 by the pod server. | The setting's maximum is now 50 MiB (Step 2 contract change). |
| A body over the limit is refused from `Content-Length` without being read. With a large file the client was still writing when the gate closed, and reported "cannot reach the node: broken pipe". The gate's lingering close covers the first 1 MiB only. | The client now says the file is probably over `limits.max_pod_body_bytes`. The help text for `pod put` names the limit. |
| `stratumd purge` printed its refusal twice over ("purge refused: purge refused: … : …"). | Printed once. |
| A missing identity file was reported as "identity file: file does not exist: file does not exist", without saying which of the two. | Printed once, naming "identity file" or "signer identity file". |

## Observed, not changed

- **The gate's member listener cannot be bound by name.** `--proxy-listen`
  resolves a Compose alias, but `--listen` takes a literal address, so the
  member listener stays on every interface of the gate, including
  `proxy-gate`. An application key that reaches it is refused 403
  `app_forbidden`. Binding it to the `gate-edge` address alone is left for
  Step 3b-2, when a second container joins `proxy-gate`.
- **The join command an invitation prints names the default gate port.** The
  node cannot know which host port a second project publishes; the operator
  passes `--connect` with the right one, as `deploy/README.md` says.
- **A backup in the first minute after a gate starts is refused**
  `gate_unavailable` ("the gate reported itself tainted"). It succeeds after
  the minute. This is the Step 2 rule, seen again here.
- **Scripted use needs `--yes`** on every command that changes something, and
  `docker compose run` needs its standard input closed when a script is piped
  to the shell.
- **An unknown member is answered 404 "no such route".** The message is the
  uniform one for every 404 on the administrator API.

## Not run on the host

- The 200 s rate-limit run (E3b.11a at the contract's length) ran on the
  build machine only, where it passed.
- Tenant isolation between two members (E2.9) and export (E2.21) were shown
  on the host in the Step 2 trial and not repeated.
