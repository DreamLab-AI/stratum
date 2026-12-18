# Multi-repo workspaces expectations: meta as an opt-in profile feature

Roadmap: [Multi-repo workspaces](../design/roadmap.md). Needs the workspace profile of [Step 4b slice 2](step-4b-profile.md) (D15). What the feature is and how to turn it on: [multi-repo workspaces](../guides/multi-repo-workspaces.md).

## Status of this contract

Revision 1 (8 December 2026), written with the build. Cases marked **tests** are checked by `cargo test` in the named crate. Cases marked **host** need a node with a real workspace image. They were **run in part** on one host on 11 December 2026, on a labelled overlay image and not the release image, with one test member and no network ([record](../evidence/multi-repo-workspaces/alpha19-host-run.md)). Passed: MR11, MR12, MR13 (the five projected entries started as written, not the harnesses), MR14 (not the other-member and Codex-itself halves), MR15, MR16's hook half, MR17's offline half, MR18's filter and fetch half, and MR19. Not run: each harness itself (MR13, MR14, MR18), clone and pull over HTTPS and a host off the allowlist (MR17), and the plugin cases of MR16 and MR16 through MCP (the member's `/workspace` is `noexec`; a cloned `.meta/plugins/meta-git` there was seen to stop `meta git`). The roadmap item is ticked only after the host cases pass.

## Where the facts about meta come from

Three sources, kept apart because they are not equally strong:

- **The first trial** (7 December 2026, recorded on the roadmap): meta 0.4.1 at commit `40b48fc`, built with `--locked`; listing, status, the JSON envelope, `project dependents` and the MCP server with 26 tools worked; plugin commands need a writable `META_DATA_DIR`; a worktree set is `<root>/<set>/<repository>`.
- **Meta's source and documentation at that commit**, read, and in the cases the host run reached (see the status above) since run: the full commit id, the names of the binaries and of the 26 tools, `META_WORKTREES`, how `worktree.hooks` and `.meta/plugins/` are run, and where its skills live. Every case that rests on this alone has a host case that checks it against the built binary.
- **Nothing**: how each harness starts an MCP server (its working directory, the environment it passes). Those are host cases only.

## Terms

- **Meta workspace**: a directory with a `.meta.yaml` that lists repositories.
- **Worktree set**: one directory per repository under `<root>/<set>/`, made by `meta git worktree create`.
- **Group**: a named list of a server's tools in a tool groups file. A profile grants groups.
- **Tool filter**: `stratum-skills tool-filter`, the process the harness starts in place of the server.

## Tool filter (`stratum-skills`)

| # | Expectation | Checked by |
|---|---|---|
| MR1 | An answer to `tools/list` reaches the client with only the tools of the granted groups. Every other field of the answer is unchanged, and an entry without a name is removed. | tests |
| MR2 | A `tools/call` for a tool that is not granted is answered by the filter with `isError: true`, naming the tool, its group and the groups granted, and never reaches the server. A granted call reaches the server. | tests |
| MR3 | The server receives what the filter parsed, written out again, never the client's own bytes: where a key is repeated, the value the filter judged is the value the server gets. A line that is not JSON is answered with `-32700` and a batch with `-32600`, and neither is passed on. | tests |
| MR4 | The filter refuses to start, before the server is started, on a groups file with an unknown key, another schema string, a malformed group or tool name, or a tool in two groups; on a `--grant` that names no group in the file; and on a `--need-env` variable that is unset or empty. | tests |
| MR5 | A tool the server offers that no group names is hidden and named on standard error, and so is a listed tool the server does not offer. `--audit` starts the server, lists its tools and exits 1 on either. | tests |
| MR6 | The filter ends with the server's exit status, and the end of its own input ends the server's. With no group granted every tool is hidden and every call refused. | tests |

What the filter does not do, stated so that nobody relies on it:

- **It is not a sandbox.** An agent with a shell can run `meta`, `git` and anything else on `PATH` directly. The filter decides which tools a harness is offered through MCP; what the workspace can reach is decided by its container, its credentials and the egress proxy.
- **It does not judge arguments.** A granted tool is passed whatever its arguments are.
- **It does not vouch for a tool's group.** The groups file says which group a tool is in. A tool put in the wrong group is granted with that group.

## The shipped feature

| # | Expectation | Checked by |
|---|---|---|
| MR7 | The shipped groups file (`deploy/workhorse/meta-tools.toml`) names 26 tools, each in one group. The group `read` holds no tool that commits, stages, checks out, fetches, pulls, pushes, builds, tests, cleans or runs a command the caller gives. | tests (`stratum-skills`) |
| MR8 | The shipped profile passes `profile check`. With `meta` and `meta-mcp` on `PATH`, the feature `meta` adds one server named `meta` to each harness, in that harness's own form, started through the filter with `--grant read` and nothing else granted, and the ledger records it under the feature. With either command absent the feature is omitted whole with the reason in the report, and every harness file is what it would be had the feature never been declared. | tests (`stratum-skills`) |
| MR9 | In the workhorse image definition every `FROM` names a digest or an earlier stage; meta is built only when `WITH_META=1`, from a 40-character commit id that the build compares with what it checked out, with `--locked`; the image runs as `65532:65532` and declares no `VOLUME`; `META_DATA_DIR` and `META_WORKTREES` are two different directories under `/workspace`, and `META_DATA_DIR` lies in the member's credential directory. | tests (`stratum-e2e`) |
| MR10 | The catalogue fragment for meta's six skills parses, and none of its names is in the reviewed catalogue. | tests (`stratum-skills`) |
| MR11 | An image built with `WITH_META=1` carries `meta`, `meta-mcp`, `meta-git` and `meta-cargo`, and `meta --version` says 0.4.1. An image built without it carries none of them, and a workspace on it reports the feature as omitted. | host |
| MR12 | `stratum-skills tool-filter --tools /etc/stratum/meta-tools.toml --audit -- meta-mcp` in a meta workspace on that image exits 0: the 26 names in the file are the 26 the pinned build offers. | host |
| MR13 | In a meta workspace, each of the four harnesses lists the server `meta` with the 14 tools of `read` and no other, and a call to `meta_git_push` from each is refused by the filter. The server acts on the meta workspace the harness was started in. | host |
| MR14 | `META_DATA_DIR` is `/workspace/.stratum-auth/meta`: a plugin command that failed in the trial for want of a writable directory works, what it wrote is still there after the workspace container is restarted, and nothing was written under the home directory. Under Codex the server has the variable too. Another member's workspace cannot read the directory. | host |
| MR15 | `meta git worktree create` makes its set at `/workspace/meta-sets/<set>/<repository>`. Directories a member keeps elsewhere under `/workspace` are not listed as sets, and no command of meta's writes outside the meta workspace, the set root and `META_DATA_DIR`. | host |
| MR16 | At the pinned commit meta has no setting that stops `worktree.hooks`: a hook in a cloned `.meta.yaml` runs on `meta git worktree create`, and an executable in a cloned `.meta/plugins/` is started by `meta` there. This case confirms what the feature's documentation warns of; it is not a gate. **Host run:** the hook ran on both a `noexec` and an `exec` mount, in throwaway containers of the image; a plugin under `/workspace` cannot start on `noexec`, and a cloned `.meta/plugins/meta-git` there makes every `meta git` command fail (with `Permission denied`). In the member's `noexec` workspace the hook ran (hook-only clone) and a cloned `meta-git` stopped `meta git`; the exec-mount plugin results are from the containers only. Plugin cases and MCP not run in the member's workspace. | host |
| MR17 | `meta git clone` and `meta git pull` of an `https` repository on an allowlisted host pass through the workspace's existing egress bridge and appear in the proxy's log; a host that is not allowlisted is refused by the proxy; an `ssh` repository URL fails. The feature adds no socket, mount, host name or allowlist entry. | host |
| MR18 | With the group `sync` granted in a test profile, `meta_git_fetch` works from each harness, Codex included, or the report says which variable the server lacked. | host |
| MR19 | A skill store built from the reviewed catalogue with the fragment appended, and a source directory that holds the six skill directories of the pinned commit, serves the six through `skills_search`; `meta init skills` was not run. | host |

## What is decided here, and where to change it

| Decision | Where |
|---|---|
| Worktree sets go under `/workspace/meta-sets` | `ENV META_WORKTREES` in `deploy/Dockerfile.workspace.workhorse` |
| Meta's own folder is `/workspace/.stratum-auth/meta` | `ENV META_DATA_DIR` in the same file |
| Only `read` is granted | The `--grant` arguments of `[feature.mcp.meta]` in `deploy/workhorse/profile.toml` |
| Which tool is in which group | `deploy/workhorse/meta-tools.toml` |
| The image carries meta only on request | `ARG WITH_META=0` in the image definition |
| The commit meta is built from | `ARG META_COMMIT` and `ARG META_VERSION` in the image definition |
