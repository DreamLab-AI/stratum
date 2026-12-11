# Multi-repo workspaces: host run on `0.1.0-alpha.19`, meta 0.4.1 (11 December 2026)

One host (rootless Docker with a node daemon and a tenant daemon, as in [the alpha.19 run](../step-4f/alpha19-host-run.md)), one test member, one run of each case below except where the table says otherwise. This file is the record that the claims in [multi-repo workspaces](../../multi-repo-workspaces.md), [its contract](../../expectations/multi-repo-workspaces.md) (cases MR11 to MR19), [the deployment guide](../../../deploy/README.md) and the [roadmap](../../design/roadmap.md) point to. The host cases are **run in part**: see [what was not run](#what-was-not-run).

**The image was not the release image.** The host has no Nix store, so the workhorse image could not be built there. The image used is a **labelled overlay**: the `meta` stage of `deploy/Dockerfile.workspace.workhorse` (meta 0.4.1, commit `40b48fcd5086cd7e0a51403132539cca0aa6f8b7`, built with `--locked`), built on the tenant daemon, laid over the workspace image members were already using on that host (a slim image that has `python3`, `tmux`, `stratum-skills` and the floor recorder, and no harness). It carries a label saying so. Every row below is about that overlay. A build of the workhorse image itself, with `WITH_META=1`, has not been made.

The record leaves out host names, user names, addresses, host paths, container, member and installation identifiers and any hash of a value. The test member is called "a test member". Image ids are the 12-hex short form.

## Setup

- **Image stage.** `docker build --target meta-1 --build-arg WITH_META=1` of the unmodified `0.1.0-alpha.19` Dockerfile with an empty context, in the pinned Rust image, on the tenant daemon. Then the overlay `FROM` the image members used (`1b1c77630502`), tagged `stratum-workspace:0.1.0-alpha.19-meta` (`0c61876748ae`). Nothing in the Dockerfile was patched.
- **The swap.** `STRATUM_WORKSPACE_IMAGE` is one setting of the runner, not one per member. For the stage it was pointed at the overlay with one test member, the runner was recreated, and only that member's worker was replaced (its `/workspace` slot was untouched). The stage refused to start while any other container but the runner and that worker was running. A trap then put the previous image back. The check afterwards read the setting, the runner and the worker: `MR-restore-env` and `MR-restore-worker` both passed. **Members' image is unchanged** (`1b1c77630502`).
- **Egress was off.** The stage that clones over HTTPS was not switched on, so no case reached the network.
- **No harness is in the image.** `claude`, `codex`, `agy` and `opencode` are absent. For each of the five harness config files the projected entry was read and the server was started exactly as the entry says (command, arguments, environment names), listed, and called.
- **Three stages and a follow-up**, each printing a table of `PASS`, `FAIL`, `NOT RUN` and `INFO`: the image stage (8 rows), the binary stage in throwaway containers with no network (the tool filter and the command forms, 27 rows), the stage in the test member's real workspace (84 rows, the table below), and a diagnosis of one failing row in throwaway containers of the same image.

## How the run was corrected

- **Run 1 of the workspace stage** stopped at its first check: another container, a worker, was running on the tenant daemon, and the stage refuses to recreate the runner while one is. Nothing was tested and nothing was changed. The stage was run again with the setting that accepts idle workers.
- The workspace table below is the complete run. Its three failing rows are explained in [probe faults](#probe-faults).

## Cases

The workspace stage's table has 84 lines, with two case names that appear twice (`MR14-dir-made` for the two directories, `MR13-harness-real` once early and once in the closing group). As printed it reads **57 PASS, 3 FAIL, 10 NOT RUN, 14 INFO.** Two of the three FAILs are re-judged below as `PASS` from output already printed, **re-read and not re-run**; the third stays a FAIL as run, with its cause given. On that reading: 59 PASS, 1 FAIL as run, 10 NOT RUN lines (9 different cases), 14 INFO.

### Image stage (a throwaway container, then the overlay)

Printed: 7 PASS, 1 INFO, no FAIL or NOT RUN.

| Case | Result | Observed |
|---|---|---|
| MR0-build | passed | The `meta` stage built with `--locked` in the pinned Rust image on the tenant daemon. |
| MR0-commit | passed | Built from the full commit id `40b48fcd5086cd7e0a51403132539cca0aa6f8b7` (version 0.4.1), the one the Dockerfile pins. |
| MR0-bins | passed | `meta`, `meta-cargo`, `meta-git` and `meta-mcp` were built, and nothing else named `meta*` or `loop*`. |
| **MR11** version, final image | passed | `meta --version`: `meta 0.4.1 (git 40b48fc 2026-12-07)`. All four binaries are on `PATH` in the overlay as user 65532. |
| **MR11** image without meta | passed | The image members use (`1b1c77630502`) carries none of the four. |
| MR0-prev-unchanged | passed | The tenant environment file still named the previous image after the image stage. |
| MR0-labels | info | The overlay is labelled as an overlay on the previous image, not the release image. |

### Binary stage (throwaway containers: no network, read-only root, no capabilities)

Printed: 24 PASS, 3 INFO, no FAIL or NOT RUN. The rows below group them.

| Case | Result | Observed |
|---|---|---|
| MR1 binaries, version, environment, skills | passed | The four binaries on `PATH`; version as above; `META_DATA_DIR=/workspace/.stratum-auth/meta` and `META_WORKTREES=/workspace/meta-sets`, as the Dockerfile sets them, and two different directories; the six skill directories and the licence were kept. No `loop` binary is on `PATH`, as the documentation says (info). |
| MR16-hook-probe | passed | A `worktree.hooks.post-create` string in a `.meta.yaml` ran on the first worktree create in a throwaway workspace. **The mount mode of `/workspace` in that container is not recorded**, so this row shows only that the hook runs; the `noexec` and `exec` comparison is the follow-up below. |
| MR1-forms | passed | The command forms the workspace stage uses are accepted by the built binary and make what they should. |
| **MR12** audit | passed | `stratum-skills tool-filter --tools /etc/stratum/meta-tools.toml --audit -- meta-mcp` exited 0: the server offers 26 tools, all 26 distinct, the groups file names the same 26, none in two groups. Groups: `read` 14, `sync` 2, `commit` 4, `push` 1, `build` 3, `exec` 2. |
| MR12 annotations | info | **The server sets no `readOnlyHint` on any of its 26 tools**, including the 14 of `read`. The filter's grouping is therefore not backed by a hint from the server. |
| MR2, MR4, MR6, MR7 through the real server | passed | With `--grant read` the listing is exactly the 14 tools; all 12 others are refused with the filter's own text and nothing runs (the workspace is byte-identical afterwards); `meta_list_projects` passes (positive control). With `sync` added `meta_git_fetch` passes against local origins and `meta_git_push` is still refused. With no group granted the listing is empty. With `META_DATA_DIR` unset the filter refuses to start, naming the variable. Calling each of the 14 `read` tools twice changes no repository. |

### Workspace stage (a test member's real workspace, on the overlay)

| Case | Result | Observed |
|---|---|---|
| MR-before-image, MR-swap | passed | The member's worker ran the previous image before the swap and the overlay (`0c61876748ae`) after it. |
| **MR11**, image without meta | passed | A workspace on the image members use has none of the four binaries on `PATH`. |
| **MR11**, feature reported omitted | passed on re-reading (FAIL as printed) | See [probe faults](#probe-faults). |
| MR11, image with meta | passed | The workspace carries all four; `meta --version` is `meta 0.4.1 (git 40b48fc 2026-12-07)`. |
| **MR12** audit in the member's workspace | passed | Exit 0: the tool groups match the server. |
| **MR13**, entries, five config files | passed | The attach projected the server `meta` into the Claude Code settings file, the Claude Code project MCP file, the Codex file, the Antigravity file and the OpenCode file. Each entry is `stratum-skills tool-filter`, grants `read` and names the environment `META_DATA_DIR` and `META_WORKTREES`. |
| **MR13**, started as the entry says | passed | For each of the five entries the server lists the 14 tools of `read` and no other; `meta_git_push` is refused naming its group; `meta_list_projects` through the same entry reaches the server and names a repository (positive control). |
| **MR13** working directory | passed | The server answers for the meta workspace of the directory it was started in. |
| **MR14** plugin command | passed | `meta plugin list` works with `META_DATA_DIR` set (2 plugins). |
| MR14 control | info | The same command with an **unwritable** data directory also exited 0 and listed the same two plugins. **That control did not reproduce the first trial's failure**, so this run does not show that a writable directory is what the command needs. |
| MR14 persistence | passed | A marker written to `META_DATA_DIR` was still there, mode 700, after the worker was restarted and the member attached again; `META_WORKTREES` still existed. |
| MR14 home | passed | With an empty home of its own, `meta plugin list` wrote nothing under it (no `~/.meta` fallback). The positive control (a file written there is found by the same search) passed. |
| MR14 directories, Codex | passed | The attach made `/workspace/.stratum-auth/meta` and `/workspace/meta-sets`, both mode 700. The Codex entry names both variables in its environment table, **decided from the projected file only**. |
| **MR15** layout | passed | `meta git worktree create` made `/workspace/meta-sets/<set>/repo-a` and `/repo-b`; each is a git worktree. `meta` lists the set and none of the member's own task directories as sets. |
| MR15 writes | passed | After a mark, a search over every writable non-pseudo mount found nothing changed outside the meta workspace, the set root and `META_DATA_DIR`; a file written deliberately outside was found by the same search (positive control). |
| MR15 shared set names | info | **Set names are shared across a member's meta workspaces.** A second meta workspace asking for the same set name was refused (exit 1: the worktree already exists at that path and must be removed first). |
| **MR16** control | passed | In a clean workspace of the same shape the same commands made no marker. |
| **MR16** hook, in the member's workspace | **FAIL as run**; cause found | No marker. See [probe faults](#probe-faults) and [the hooks and plugins follow-up](#hooks-and-plugins-throwaway-containers-of-the-same-image). |
| MR16 no switch | info | No word in `meta --help` names a way to refuse hooks or plugins. |
| **MR17** no new plumbing | passed | Against the same member's worker on the previous image: the same 12 mount destinations, the same extra hosts, the same network mode, and the egress proxy's allowlist file unchanged. The overlay adds no socket, mount, host name or allowlist entry. |
| MR17 `ssh` and local | passed | An `ssh` repository URL failed (exit 1, nothing cloned); plain `git` over `ssh` fails too (`ssh` is not in the image); `meta git update` cloned a missing project from a local path (positive control). |
| MR17 proxy log | info | One journal line in the window, none naming the example hosts. The proxy's log format was not known when the probe was written. |
| **MR18** sync | passed | With the shipped profile plus `--grant sync`, projected under a scratch home, the entry lists 16 tools (the 14 and `meta_git_fetch`, `meta_git_pull`); `meta_git_fetch` worked against local bare origins; `meta_git_push` was still refused. The entry passes `META_DATA_DIR` and `META_WORKTREES` and no proxy variable. |
| **MR19** build, load | passed | `stratum-skills build` with the reviewed catalogue plus the fragment, source the six directories kept in the image, exited 0; `skills_load` returned the text of all six. |
| **MR19** search | passed on re-reading (FAIL as printed) | See [probe faults](#probe-faults). |
| MR19 `meta init skills` | passed | Not run; no `meta-*` skill directory appeared under the credential directory. |
| MR-restore-env, MR-restore-worker | passed | The setting named the previous image again, the runner was reachable, and the member's worker was on the previous image. |

## Hooks and plugins: throwaway containers of the same image

A follow-up on the failing hook row, run in **throwaway containers** of the overlay: no network, a read-only root, a tmpfs `/workspace`, once mounted `noexec` and once `exec`. **These are not results from the member's workspace.** Each container held two cloned workspaces: one whose `.meta.yaml` carries a `worktree.hooks.post-create` command and nothing else, and one with the same hook and a `.meta/plugins/` directory holding an extra-command plugin (`meta-mrprobe`) and a replacement `meta-git`. The hook and each plugin touch a marker file.

| Workspace | Command | `noexec` | `exec` |
|---|---|---|---|
| Hook only | `meta git worktree create <set> --repo repo-a --repo repo-b` | exit 0; **the hook ran** (marker made) | exit 0; **the hook ran** |
| Hook only | `meta git status` | exit 0, no marker | exit 0, no marker |
| Hook and `.meta/plugins/` | `meta mrprobe` (the extra command) | exit 1, `Plugin …/meta-mrprobe did not answer --meta-plugin-info … Permission denied (os error 13)`; no marker | exit 1 (meta rejected the plugin's reply as not its info format), **but the plugin ran** (marker made) |
| Hook and `.meta/plugins/` | `meta git status` | **exit 1, `Plugin …/meta-git did not answer --meta-plugin-info … Permission denied (os error 13)`**; no marker | exit 0; **the replacement `meta-git` ran** (marker made) |
| Hook and `.meta/plugins/` | `meta git worktree create …` | **exit 1, the same plugin error; the hook did not run** | exit 0; **the hook ran** |
| Hook and `.meta/plugins/` | `meta git worktree remove …` | exit 1, the same plugin error | exit 0 |

What this shows, for these containers:

- **A hook runs on `noexec`.** A hook is a shell string that meta hands to the image's shell, so the mount option does not stop it.
- **A plugin executable under `/workspace` cannot start on `noexec`.** `Permission denied` from the kernel.
- **A cloned `.meta/plugins/meta-git` breaks every `meta git …` command in that workspace on `noexec`**, because meta finds the workspace's own `meta-git` before the image's and starts it, to ask it for its info, before it runs the command; the replacement cannot be started. (In the same containers `meta mrprobe` started only `meta-mrprobe`, not the other plugin, so meta does not start every plugin it finds for every command.) A cloned repository can therefore make `meta git` unusable in the workspace that holds it. It also stopped the hook from running in the second workspace: the command failed before the hook was reached.
- On an `exec` mount the extra-command plugin and the replacement `meta-git` both ran, and the hook ran too.

This is why the member's-workspace row `MR16-hook` failed: the test repository there carried **both** the hook and a `.meta/plugins/meta-git`, so on the member's `noexec` `/workspace` the worktree command stopped at the plugin error and the hook never ran. That is the same sequence as the second line of the third row above, and was **not itself observed in the member's workspace**: that row records only that no marker appeared.

## Probe faults

None of the three FAILs is a product failure.

1. **`MR11-neg-feature`, FAIL as printed: a probe fault. Re-judged PASS by re-reading, not re-run.** The probe looked for the word "omitted" in a window of text that missed the status field. The projection report of the image members use now says, for the feature `meta`: status `omitted`, reasons `command:meta: not on PATH` and `command:meta-mcp: not on PATH`, and the missing environment `META_DATA_DIR` and `META_WORKTREES` (printed from the member's worker on the previous image by the follow-up stage).
2. **`MR19-search`, FAIL as printed: a probe fault. Re-judged PASS from the printed replies, not re-run.** The helper cut each reply at 1,500 characters, so the JSON did not parse and the probe counted 0 of 6. Each of the six replies is printed in full in the stage's output, and each names its own skill with `"available": true`: `meta-workspace`, `meta-git`, `meta-exec`, `meta-plugins`, `meta-worktree` and `meta-safety`. `MR19-load` passed for all six.
3. **`MR16-hook`, FAIL as run: the probe's repository carried a hook and `.meta/plugins/meta-git`** (see the section above). It stays a FAIL as run in the member's workspace; the hook's behaviour is established only in throwaway containers.

The stage's own table is recorded above as printed; the two re-judged rows are corrected readings of it.

## What was not run

| Case | Why |
|---|---|
| `MR13-harness-real` (printed twice), `MR14-codex-real`, `MR18-harness-real`, `MR18-harnesses` | No harness is in the image. What each harness itself lists and calls, the directory and environment it starts the server with, and whether Codex's server has the variables, were **not observed**. The projected entries of the five config files were started as written instead. |
| `MR14-other-member` | There was no running worker for the second test member to compare with. Whether another member's workspace can read `META_DATA_DIR` was not tested here. |
| `MR16-plugin`, `MR16-shadow`, `MR16-via-mcp` | `/workspace` in a member's worker is mounted `noexec`, so a plugin cannot start. The plugin behaviour is only from throwaway containers, above. Whether a granted read tool such as `meta_git_status` starts a cloned plugin through MCP was not run in either place. |
| `MR17-https` | Egress was off. A clone and pull over HTTPS through the egress bridge, and the proxy's refusal of a host that is not allowlisted, were not tried. |

## Findings

| Finding | State |
|---|---|
| **A hook in a cloned `.meta.yaml` runs, mount options or not.** Shown in throwaway containers of the image, on `noexec` and on `exec`. `noexec` on `/workspace` is not a defence against a hook, and is not claimed to be a security boundary. | Documented as it is: a cloned configuration is untrusted until read. Not in the member's workspace. |
| **A cloned `.meta/plugins/` cannot run in a Stratum workspace, and a cloned `.meta/plugins/meta-git` breaks `meta git` there.** The plugin starts only on an `exec` mount, which a member's `/workspace` is not; the same file therefore makes every `meta git` command fail with `Permission denied` in that workspace. A member whose cloned repository does that has to remove the directory or work outside it. Shown in throwaway containers, not in the member's workspace. | Documented in [multi-repo workspaces](../../multi-repo-workspaces.md). Not changed in the product. |
| **The server sets no `readOnlyHint`.** The `read` group is Stratum's own judgement, enforced by the filter. | Documented. The filter does not depend on the hint. |
| **Set names are shared across a member's meta workspaces.** A second workspace asking for an existing set name is refused. | Documented. |
| **The writable-directory control did not reproduce the trial's failure.** `meta plugin list` worked with an unwritable `META_DATA_DIR`. The directory stays where it is (outside the home, in persistent storage, mode 700), but this run does not show that it is needed. | Open. |
| **`meta --help` has no setting to refuse hooks or plugins.** | As expected by the contract. |

## What the cases above do not show

- The release image. The overlay was built from the pinned stage on a host with no Nix store, over an older workspace image, and `WITH_META=1` of the workhorse image has not been built.
- Any real harness. Five projected entries were run as written; none of the four harnesses was started.
- Any network case: no HTTPS clone or pull, no refusal of a host off the allowlist, and `sync` was only run against local bare origins.
- Whether another member can read `META_DATA_DIR`.
- A plugin in a member's workspace, and the hook in a member's workspace.
- A rootful host, or any host beyond this one. One test member, one run of each case.
