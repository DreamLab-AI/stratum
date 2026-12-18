# Multi-repo workspaces (meta)

[meta](https://github.com/gitkb/meta) (Rust, MIT) treats several git repositories as one workspace: a `.meta.yaml` lists them with tags and dependencies, `meta git` and `meta exec` act on all of them, and `meta git worktree create` makes a *worktree set*, one worktree per repository under one directory, for a change that spans repositories. It ships an MCP server, `meta-mcp`.

Stratum offers it as an opt-in feature of the workhorse workspace profile.

**Status: run on one host, on an overlay image; the harness, network and plugin-in-workspace halves were not run.** On 11 December 2026 the `meta` stage of the workhorse image definition was built (meta 0.4.1, `--locked`) and laid over a workspace image already in use, a **labelled overlay, not the release image**, and run with one test member and no network. Of the host cases MR11 to MR19, the binaries, the tool filter, the five projected harness entries, the data and set directories, the writes outside them, the skill store and the offline remote cases ran and passed; no harness is in that image, egress was off, and a workspace's `/workspace` is `noexec`. [The record](../evidence/multi-repo-workspaces/alpha19-host-run.md) lists each case and what was not run. The [contract](../expectations/multi-repo-workspaces.md) says which cases are tested (MR1 to MR10) and which need a host (MR11 to MR19).

## What is known, and how

| Claim | Source |
|---|---|
| meta 0.4.1 at commit `40b48fc` builds with `--locked`; listing, status, the JSON envelope, `project dependents` and the MCP server (26 tools) work; plugin commands need a writable `META_DATA_DIR`; a set is `<root>/<set>/<repository>` | The first trial, run on one node on 7 December 2026 |
| The stage builds in the pinned Rust image; the four binaries and `meta --version` 0.4.1; the server's 26 tool names equal the groups file's (`--audit` exits 0); the filter grants the 14 tools of `read` and refuses the other 12; sets land at `/workspace/meta-sets/<set>/<repository>`; the two directories are made, mode 700; the skill store serves the six skills | [The host run](../evidence/multi-repo-workspaces/alpha19-host-run.md), on an overlay image, with one test member and no network |
| The server sets no `readOnlyHint` on any tool; the same set name cannot be used twice by one member's meta workspaces; `meta plugin list` also worked with an unwritable `META_DATA_DIR`; `meta --help` has no setting that refuses hooks or plugins | The same run, as observations |
| How a hook and a plugin run from a cloned configuration, on a `noexec` and on an `exec` `/workspace` | The same run: the hook and the `noexec` failure of `meta git` were seen in the member's workspace; what a plugin does on an `exec` mount only in throwaway containers of the overlay image |
| How each harness starts an MCP server: its working directory and which environment variables it passes on; clone and pull over HTTPS through the bridge; a plugin that runs in a member's workspace | Not known. No harness is in the image the run used, egress was off, and `/workspace` is `noexec` there. Host cases MR13, MR14, MR16, MR17 and MR18, in part |

## Turning it on

Three things, each off by default.

1. **The image.** Build the workhorse image with `--build-arg WITH_META=1` and add `--etc deploy/workhorse/meta-tools.toml` to the bundle ([Building it](../../deploy/README.md#building-it)). The image then carries the four binaries in `/usr/local/bin`, built from the pinned commit with the lock file that commit carries.
2. **The profile.** Nothing to do: the shipped profile already declares the feature `meta`, which requires `meta` and `meta-mcp` on `PATH`. On an image without them the feature is left out whole and `/workspace/.stratum/projection-report.json` says why. On an image with them, every harness gets one MCP server named `meta` at the next attach.
3. **The skills (optional).** meta's six skills are not in the reviewed catalogue. A node that wants them builds its skill store with the fragment `deploy/skills/meta.catalogue.toml` appended and the six skill directories added to its source; the fragment's header gives the three commands.

A member then makes a meta workspace like any other directory under `/workspace`, by writing a `.meta.yaml` that lists its repositories.

## Where things go

| What | Where | Set by |
|---|---|---|
| A member's repositories and meta workspaces | Anywhere under `/workspace`, as before. Nothing of Stratum's moves. | The member |
| Worktree sets | `/workspace/meta-sets/<set>/<repository>` | `META_WORKTREES` in the image |
| meta's own folder: installed plugins, registry configuration | `/workspace/.stratum-auth/meta` | `META_DATA_DIR` in the image |

Both variables are set by `ENV` in `deploy/Dockerfile.workspace.workhorse`, which is the one place to change either. The attach script makes the two directories, owner-only, on an image that carries meta.

`META_WORKTREES` is a directory of its own because meta reads every directory under its set root as a set. With the variable unset meta would use `.worktrees` inside each meta workspace; with it pointed at a directory a member already fills with one directory per task, each of those would be listed as a set. Pointing it at a separate directory keeps the two apart, and neither meta nor Stratum had to change. A consequence: every meta workspace in a slot shares the one set root, so set names are shared between them. meta refuses a second workspace that asks for a set name already in the root, and tells the member to remove the first (MR15, observed).

`META_DATA_DIR` is in the credential directory because what is in it is run: `meta plugin install` puts executables there, and meta starts them. On a node that sets `--workspace-auth-root` that directory is outside the slot a job can mount, so a job cannot plant a plugin for the member's next session. It is in the slot's own storage, so it outlives the container, and `stratum member wipe-workspace` empties it.

## What a harness may do through MCP

The profile does not start `meta-mcp` directly. It starts [`stratum-skills tool-filter`](../crates/stratum-skills.md#tool-filter), which starts the server and passes only the tools of the groups the profile grants. The groups are in `/etc/stratum/meta-tools.toml` (`deploy/workhorse/meta-tools.toml`):

| Group | Tools | Granted by the shipped profile |
|---|---|---|
| `read` | `meta_list_projects`, `meta_get_config`, `meta_get_project_path`, `meta_git_status`, `meta_git_diff`, `meta_git_branch`, `meta_query_repos`, `meta_workspace_state`, `meta_analyze_impact`, `meta_execution_order`, `meta_search_code`, `meta_get_file_tree`, `meta_detect_build_systems`, `meta_list_plugins` | Yes |
| `sync` | `meta_git_fetch`, `meta_git_pull` | No |
| `commit` | `meta_git_add`, `meta_git_checkout`, `meta_git_commit`, `meta_git_multi_commit` | No |
| `push` | `meta_git_push` | No |
| `build` | `meta_build`, `meta_run_tests`, `meta_clean` | No |
| `exec` | `meta_exec`, `meta_batch_execute` | No |

To grant a group, add `"--grant", "<group>"` to the `args` of `[feature.mcp.meta]` in the profile, once per group. That is the one place. A group that is not named is not granted; a tool that is in no group is offered to nobody, so a later meta that adds a tool gives a harness nothing new until the tool is put in a group.

**This is enforced the same way in all four harnesses** (Claude Code, Codex, Antigravity, OpenCode), because it is done in the process the harness starts and not in a harness's own settings. A listing shows only the granted tools, and a call to another is answered by the filter with a message naming the tool's group; the server never sees it. No harness setting is written for this, so there is nothing that is advisory in one harness and binding in another.

The tool names were checked against the pinned build (MR12): `stratum-skills tool-filter --tools /etc/stratum/meta-tools.toml --audit -- meta-mcp` exited 0, the server offers the 26 names the file lists, and none is in two groups. **The server marks none of its tools read-only** (no `readOnlyHint`), so the `read` group is Stratum's own judgement, not the server's. Run the same command after any move of the pin.

### What the grant is not

- **Not a sandbox.** An agent with a shell can run `meta git push`, `meta exec` or plain `git push`. The grant decides what a harness is offered as MCP tools. What a workspace can reach is decided by its container, the credentials in it and the egress proxy.
- **Not a judgement of arguments.** A granted tool is passed whatever it is asked to do.
- **Not a per-member setting.** The profile is the image's; every workspace on the image has the same grant.

## A cloned workspace is code

Two things in a meta workspace are run by meta, and meta at the pinned commit has **no setting that turns either off**. This was looked for in its source and documentation and `meta --help` lists none (MR16, observed). What each does in a Stratum workspace differs, because a member's `/workspace` is mounted `noexec`:

- **`worktree.hooks` in `.meta.yaml`.** `post-create`, `post-destroy` and `post-prune` each name a shell command. meta runs it with `sh -c`, from the directory of the configuration file, after `meta git worktree create`, `remove` and `prune`. **A hook runs in a Stratum workspace.** It is a shell string run by the image's shell, so the `noexec` mount does not stop it; the run saw it run on both a `noexec` and an `exec` mount, in throwaway containers of the image. `noexec` is not a defence against a hook and is not a security boundary.
- **`.meta/plugins/` beside a `.meta.yaml`.** An executable there named `meta-<word>` is what `meta <word>` runs, and meta looks there *before* `META_DATA_DIR` and `PATH`; meta starts a plugin to ask it for its info before running it, and for `meta git …` that is the workspace's own `meta-git` if there is one. **In a Stratum workspace such an executable cannot start**, because the mount is `noexec` (`Permission denied`). Worse, **a cloned `.meta/plugins/meta-git` makes every `meta git …` command in that workspace fail** with `Plugin …/meta-git did not answer --meta-plugin-info … Permission denied` and exit 1, so a cloned repository can make `meta git` unusable there until its `.meta/plugins/` is removed (and a `worktree create` stops before its hook runs). Where the mount is `exec` the plugin runs, and a workspace's own `meta-git` replaces the one in the image. The hook and the `noexec` failure of `meta git` were observed in the member's workspace; what a plugin does on an `exec` mount was seen only in throwaway containers of the overlay image, and a plugin that runs in a member's workspace was not run (it cannot, there).

git runs nothing from a repository it has just cloned. meta does, once you run it there. So the gate Stratum can offer is not a switch; it is this:

- A `.meta.yaml` and a `.meta/plugins/` directory that somebody else wrote are **untrusted until read**. Before running `meta` in a workspace you cloned, read `worktree.hooks` in its `.meta.yaml` and in every nested one (a project marked `meta: true`), and look for `.meta/plugins/` in the workspace and in each repository it lists; on a `noexec` workspace a plugin there stops `meta git` rather than running.
- The tools of `read` do not make this safe on a mount that allows execution. `meta_git_status` runs `meta git status`, which starts whichever `meta-git` meta finds first, and `meta_list_plugins` starts every plugin. Looking through MCP at a workspace you have not read can run what it carries, or, on `noexec`, fail. That path was not run through MCP.
- None of the tools in `read` creates, removes or prunes a worktree set, so no MCP tool granted by the shipped profile fires a hook. `exec` could, by running `meta git worktree create`.
- What a hook can reach is what the workspace can: the member's own slot and credentials, and the hosts the egress proxy allows. It cannot reach another member, the host or the node's keys. That is the same as running a build script from a cloned repository, and it is the member's own decision to run it.

The feature's instruction text, projected into Claude Code and Codex, says the same in two sentences. An upstream setting that refuses hooks and workspace plugins unless a workspace is marked trusted would turn this from advice into a gate; none exists at the pinned commit.

## Remotes

The feature adds no route out of a workspace: no socket, mount, host name or allowlist entry. meta runs `git`, and `git` in a workspace already goes through the in-container bridge to `stratum-egress-proxy` ([workspace defaults](workspace-defaults.md), section 4), which tunnels HTTPS on port 443 to allowlisted hosts and refuses the rest.

What follows from that. Observed on the host run: an `ssh` repository URL fails (no route for port 22, and no `ssh` client in the image), and the overlay adds no socket, mount, host name or allowlist entry (MR17). **Not run: egress was off**, so a clone or pull over HTTPS through the bridge and the proxy's refusal of a host off the allowlist are still to be shown (MR17), and so is which variable a harness's server lacks (MR18):

- A `repo:` in `.meta.yaml` must be an `https` URL on an allowlisted host. An `ssh` URL (`git@host:org/repo.git`) cannot connect: there is no route for port 22.
- Credentials are git's, for instance `gh auth setup-git`; `gh`'s configuration is already kept in the credential directory. A token written into a `repo:` URL is stored in plain text in `.meta.yaml`; do not do that.
- `meta plugin install` downloads from its plugin registry (by default a GitHub repository) and needs the allowlist to cover wherever the files are served from. Not tried.
- A harness may not pass the proxy variables on to an MCP server it starts; which harness passes what is not known here. `read` needs no network. Before granting `sync` or `push`, add `HTTPS_PROXY = "${HTTPS_PROXY}"` and `NO_PROXY = "${NO_PROXY}"` to the `env` of `[feature.mcp.meta]`, and check MR18.

## Skills

meta teaches agents through six skills (`meta-workspace`, `meta-git`, `meta-exec`, `meta-plugins`, `meta-worktree`, `meta-safety`) and installs them with `meta init skills`, which writes into the home directory and into Claude Code's settings. A Stratum workspace does not use that installer: the home directory does not outlive the container, and skills here come from the reviewed store.

The store's catalogue cannot name a skill whose text arrives with the image. `stratum-skills build` takes one catalogue and one source directory on the host, and the store it writes is mounted into the workspace; an entry whose directory is not in the source is reported as broken. So meta's six skills are a fragment, `deploy/skills/meta.catalogue.toml`, that a node appends to the catalogue when it also adds the six directories to its source. An image built with `WITH_META=1` keeps those directories, from the commit it was built from, at `/usr/local/share/meta/skills`, with meta's licence beside them.

Carried as upstream wrote them, the skills still describe `meta init skills` and plugin installs. They are not adapted for Stratum; the profile's instruction text carries what differs here.

## What remains

- The host cases that were not run (listed in [the record](../evidence/multi-repo-workspaces/alpha19-host-run.md#what-was-not-run)): each harness itself (MR13, MR14, MR18), clone and pull over HTTPS and the refusal of a host off the allowlist (MR17), another member's workspace reading `META_DATA_DIR` (MR14), and a plugin that runs in a member's own workspace, or any plugin or hook reached through MCP (MR16).
- The release image: the run used a labelled overlay because the host has no Nix store. A build of the workhorse image with `WITH_META=1` has not been made.
- Whether `META_DATA_DIR` is needed: `meta plugin list` also worked with an unwritable directory in the run, so the trial's failure was not reproduced.
- A decision on whether the six skills should be adapted (the store built and served all six).
- A store build that takes more than one source, which would let the fragment become ordinary catalogue entries.
- Whether `meta-mcp` should be audited with `cargo-auditable`, as the node's own binaries are. The stage builds it with plain `cargo build --locked`, as the trial did.
- `loop`, meta's fifth binary, is not installed. meta's architecture notes say `meta exec` runs commands through the `loop_lib` library, not the `loop` program, so nothing should need it at run time; unconfirmed.
- The roadmap figure and the deployment guide's feature table carry the status above.
