# stratum-skills

The skill store tool, and its binary, `stratum-skills`. Unpublished (`publish = false`): it is built from this repository and shipped in the workspace image, never installed from crates.io.

## What it is for

A Stratum workspace is a hardened container a member attaches to. `stratum-skills` decides what the agent harnesses inside it can see: which skills are available and why others are not, which MCP servers, hooks, settings and instructions each harness is given, and how to take them away again without touching what the member configured themselves.

## Commands

| Command | What it does |
|---|---|
| `audit <root>` | Records, per skill under `<root>`, the commands, MCP servers, endpoints, packages, host paths and credential variables it appears to need. The output feeds a reviewed table; nothing installs from it. |
| `closure [--names-only] <paths>` | Lists the Nix runtime closure an image must carry, one entry per line with its size and then the total; `--names-only` prints the names alone, for copying. |
| `build --out (--source --catalogue and/or --module DIR...) [--overlay DIR] [--strict]` | Makes the content-addressed skill store from the reviewed catalogue, from [skill modules](#skill-modules), or from both. A catalogue skill that cannot be carried is left out and reported; `--strict` fails at the first one. |
| `check [--profile <file>] [--store <dir>] [--sidecars <dir>] [--mcp <file>] [--json <file>] [--markdown <file>] [--member-store <dir>]` | Decides, inside a workspace, which skills can work there (commands on `PATH`, sidecar sockets, MCP servers that answer, credential variables set). Where there is a member store its skills are checked too, and every skill says its origin. |
| `serve [--profile <file>] [--mcp <file>] [--member-store <dir>]` | The Tier 1 discovery MCP server (`skills_search`, `skills_load`, `skills_list`) over stdio, over the reviewed store and, when one is named, the member store. |
| `add <dir> [--name] [--store] [--member-store] [--member-max-bytes] [--member-max-skills]` | Adds one skill directory to the member store on a running node, unreviewed. Exits 3, adding nothing, when the store would grow past a limit. Described under [Skills added at run time](#skills-added-at-run-time). |
| `remove <name> [--member-store]` | Removes a skill from the member store. It cannot touch the reviewed store. |
| `project` | On every attach: writes the registry, the profile's features and the pinned skills into every harness. Described below. |
| `profile check --profile <file> [--mcp <registry>]` | Validates a profile offline (schema, names, unknown keys, clashes) and prints its sha256. Exit status is non-zero on any error. |
| `bundle (--tools <file> or --toolchain-image <reference>) [--keep-gpu-packages]` | Stages a [workhorse build context](../../deploy/README.md#workhorse-toolchain-images) from Nix tools or a toolchain image pinned by digest. `--keep-gpu-packages` (with `--tools` only) ignores every `prune_env`, keeping torch and the CUDA Python packages for a node that gives workspaces a GPU. |
| `tool-filter --tools <file> [--grant <group>]... [--need-env <NAME>]... -- <server>` | Starts a stdio MCP server and passes a harness only the tools of the granted groups. `--check` validates the groups file and the grants; `--audit` compares the file with what the server offers. Described under [Tool filter](#tool-filter). |

`project` flags: `--home`, `--mcp` (the registry), `--store`, `--sidecars`, `--state` (the ledger), and three optional ones, `--profile <file>`, `--report <file>` and `--member-store <dir>`.

**Exit status.** 0 on success, 1 on any failure, 2 for a command line clap rejects, and 3 from `add` alone when the member store is full. `tool-filter` ends with the status of the server it started; `tool-filter --audit` exits 1 when the groups file and the server differ.

## The workspace profile

One TOML document declares the workspace's agent environment as a list of **features**. A feature is data and runs no code. `project` applies it on each attach. [An example](../../deploy/examples/profile.example.toml) ships in `deploy/examples/`.

```toml
schema = "stratum-profile/1"

[skills]                                    # optional
member = "search"                           # "search" (default) | "link": see Skills, below

[[feature]]
name = "shared-memory"                      # [a-z0-9][a-z0-9-]{0,62}; "registry" and "projector-notices" are reserved
essential = true                            # optional: omitting it is a warning, and agents are told
replaces = ["member-memory"]                # optional: base features this one stands in for
requires = ["sidecar:memory:8080"]          # socket:<abs path> | sidecar:<name>:<port> | command:<name>
env = ["MEMORY_TOKEN"]                      # names only

[feature.mcp.memory]                        # stdio, http or sse, as the registry accepts them
command = "/usr/local/bin/example-bridge"
args = ["stdio", "--socket", "/run/sidecars/memory-8080.sock"]

[[feature.instruction]]
harness = ["claude", "codex"]               # omitted = both
text = "Durable notes go through the `memory` tools."

[[feature.hook]]                            # claude, codex or antigravity (agy)
harness = "claude"
event = "UserPromptSubmit"
matcher = "Bash"                            # optional
command = "/usr/local/bin/example-recall"
timeout = 10                                # optional, seconds

[[feature.setting]]                         # one key, by dotted path, in one harness
harness = "codex"                           # claude | codex | antigravity | opencode
key = "notify"
value = ["/usr/local/bin/example-notify"]
# slot = "single"                           # optional; every key is a single slot

[[resolve]]                                 # who owns a key two features set
harness = "codex"
key = "notify"
owner = "shared-memory"                     # or: chain = ["a", "b"]
```

Every table rejects unknown keys. A typo that was silently ignored could drop a hook that matters.

Where each thing goes:

| Harness | MCP servers | Settings keys | Hooks | Instructions |
|---|---|---|---|---|
| Claude Code | `~/.claude.json`, `~/.mcp.json` | `~/.claude/settings.json` | `~/.claude/settings.json` | `~/.claude/CLAUDE.md` |
| Codex | `~/.codex/config.toml` (no SSE servers) | `~/.codex/config.toml` | none | `~/.codex/AGENTS.md` |
| Antigravity (`agy`) | `~/.gemini/config/mcp_config.json` | `~/.gemini/settings.json` | none | none |
| `OpenCode` | `~/.config/opencode/opencode.json` | `~/.config/opencode/opencode.json` | none | none |

Hook events are a closed list per harness, because a misspelt event would never fire:

- **Claude Code:** `PreToolUse`, `PostToolUse`, `UserPromptSubmit`, `Notification`, `Stop`, `SubagentStop`, `PreCompact`, `SessionStart` and `SessionEnd`.
- **Codex:** `SessionStart`, `UserPromptSubmit`, `Stop`, `SubagentStart`, `SubagentStop`, `PreToolUse`, `PostToolUse`, `PermissionRequest`, `PreCompact` and `PostCompact`. Each is an event whose hook input and output schemas Codex 0.179 carries; the last two were added to this list for 0.179. Codex 0.179 also carries `Interrupt` (input and output) and `SessionEnd` (input only), which a profile may not name yet.
- **Antigravity:** `PreInvocation` and `Stop` only, the keys seen in a working hook file. Antigravity has other hook kinds whose keys have not been seen working.

An Antigravity hook takes no `matcher`, and `opencode` has no hook file. A settings key may not reach into a harness's MCP section or Claude Code's `hooks`; those are accounted for through `[feature.mcp]` and `[[feature.hook]]`.

`agy` reads its servers from `~/.gemini/config/mcp_config.json` and ignores `mcpServers` in `settings.json`. Up to alpha.20 the projector wrote them to `settings.json`. From alpha.21 it writes `mcp_config.json` in `agy`'s own shape (`command`, `args` and `env` for stdio; `serverUrl` and `headers` for HTTP; no `type`; `disabled: false`), and the next run removes the servers the ledger records in `settings.json`, leaving any entry the owner put there. A ledger written by alpha.20 reads unchanged. The shape is the one `agy mcp add` writes (fixture: `crates/stratum-skills/tests/fixtures/agy-mcp_config.json`, captured from `agy` 1.5.20). Servers a member disables with `agy mcp disable` are written enabled again at the next projection, as for any other entry the ledger owns.

### Behaviour

- **Removal (P2).** Dropping a feature, or the whole profile, returns every file to what it would hold had the feature never been projected: equal as values; JSON files are rewritten with sorted keys.
- **One run at a time.** `project` holds an exclusive `flock` on `<ledger>.lock`, beside the ledger, from before it reads anything until it exits. A second attach that starts meanwhile waits for the first (it does not fail) and then starts from what the first left, so it cannot mistake the first's entries for the owner's. Every file is written through a temporary file created exclusively under a name of its own, created with mode 0600, given the replaced file's mode (0600 for a new one) before it is renamed into place.
- **Secrets by name.** In a feature's `[feature.mcp.*]`, every `headers` value and every `env` value must contain a `${NAME}` reference; a literal is rejected by `profile check` with a message saying secrets are referenced by name. The names referenced there are reported with the feature's `env` names when they are unset. (The registry keeps its own, unchanged rules.)
- **Reserved name.** An MCP server may not be called `servers`, in a profile or in the registry: `OpenCode` keeps its servers in a table of that name.
- **Pure and repeatable.** The files written are a function of the profile, the registry, the harness and which services answer now. A second run changes nothing, byte for byte, the ledger and the report included. JSON files the projector rewrites come back with sorted keys, because `serde_json` here keeps maps ordered; values are untouched.
- **The registry is a feature.** `--mcp` works as before: its servers are the implicit feature `registry`, with no requirements. A server name defined by two features, the registry included, is a clash.
- **Replacing a feature.** A feature's `replaces` names features of the same profile that it stands in for, so an include appended to a base profile can swap a base feature out without editing the base. A replaced feature is taken out before anything is projected: nothing of its is written, and what it wrote on an earlier run is removed. The report lists it as `omitted` with the reason ``replaced by `<name>` ``, it never raises the essential-feature warning, and `profile check` prints the replacement. The profile is refused when a feature replaces itself or a name it does not declare, when two features replace the same one, or when a replaced feature itself replaces another. A `[[resolve]]` must name features that remain.
- **Essential features.** A feature with `essential = true` is omitted on the same terms as any other, but the omission is a warning (below), not only a line in the report.
- **Requirements.** A feature whose `requires` do not all answer is omitted whole, and what it wrote on an earlier run is removed. It is reported in the run's output, in the log line `feature <name> omitted: <why>` and in the report. `socket:` and `sidecar:` need a Unix socket that accepts a connection within 500 ms and then does not close it straight away: the probe waits up to 300 ms, and an immediate end of file or reset means "does not answer" (the sidecar relay accepts first and drops the client when its upstream is down), while a connection still open after the wait, or one that sends something, answers. A socket or sidecar check therefore costs at most 800 ms, always under 1 s, and a healthy silent peer costs the full 300 ms (a sidecar is `<name>-<port>.sock` in `--sidecars`; the TCP leg that `check` also tries is not part of this). `command:` needs an executable on `PATH`. Unset `env` names are reported, never printed, and do not omit the feature.
- **Single slots.** If several features set the same key in one harness, the profile must name one `owner`, or an ordered `chain` for a key whose values are all arrays (they are concatenated in order). An unresolved clash is an error naming every claimant: nothing is written for that slot (and what was written before is removed), everything else is projected, the report lists the clash, and `project` exits non-zero. A key lying inside another feature's key (`a` and `a.b`) is a clash no `[[resolve]]` can settle. If the owner (or every member of a chain) is omitted because a service does not answer, the slot is left empty and the report says so; no other claimant takes it over.
- **The owner wins.** A server name the owner already defines, a settings key the owner already sets, and a key whose value the owner changed after it was written are left alone and reported (`left alone … in <file>`). The previous value is not saved and restored, because it is never overwritten. This is a change from the first version, which overwrote an owner's server of the same name as a registry server.

### Hooks for Codex and Antigravity

A `[[feature.hook]]` is written to the file of the harness it names:

| Harness | File | Shape | Ours |
|---|---|---|---|
| `claude` | `~/.claude/settings.json` | `hooks.<event>` is a list of matcher groups, each `{"matcher"?, "hooks": [handler]}` | groups appended after the owner's, recognised by hash |
| `codex` | `~/.codex/hooks.json` | the same as Claude Code's | the same |
| `antigravity` | `~/.gemini/config/hooks.json` | top-level named groups, `<group>.<event>` a list of handlers | one group per feature, `stratum-feature-<name>` |

A handler is `{"type": "command", "command": …, "timeout": …}` in all three files.

How each file is managed:

- **Unchanged rules.** Removal, owner precedence and byte-stable reruns work as for Claude Code.
- **Name already taken.** If the owner already has an Antigravity group with the projector's name, the projector leaves it alone and reports it.
- **Owner edits.** If the owner changes one of the projector's Antigravity groups, the group becomes theirs: it is not rewritten and not removed.
- **Creating and removing files.** The two new files, like Claude Code's settings, are not created while there is nothing to write. They are removed again if the projector made them and they end up empty.

**Codex reviews hooks before it runs them.** Codex 0.172 records the member's approval of each hook in `~/.codex/config.toml`, as `[hooks.state."<hooks.json path>:<event>:<group>:<index>"]` with `trusted_hash = "sha256:…"`. Its interface says how many hooks "need review before they can run". This was found in the Codex binary and a member's configuration, not in published documentation.

What follows from that:

- **Review needed.** A newly projected Codex hook does not run until the member reviews it once in Codex. It needs reviewing again when its entry changes, or when its position does: the key includes the group's index, and the projector's groups follow the owner's.
- **No pre-approval.** The projector does not write that table. The hash is over a form Codex does not document: none of the obvious serialisations reproduced it. Writing approval on the member's behalf would also defeat the review Codex asks for.
- **Bypass.** `codex --dangerously-bypass-hook-trust` runs hooks without review, for one invocation.

### Essential features and missing tools

Two failures leave agents reaching for tools that are not there, and a projection that only logs them leaves the agents unaware. The projector now reports both as warnings and tells the agents.

**An essential feature left out.** When a feature marked `essential = true` is omitted, three things record it. The report carries ``essential feature `<name>` omitted: <why>`` under `warnings`. `project` prints the same line, prefixed `warning:`, after its summary. And the projector writes a managed block, `projector-notices`, into `~/.claude/CLAUDE.md` and `~/.codex/AGENTS.md`, telling agents the feature is not available in this session and not to work around it. The shipped workhorse profile marks `member-memory` essential ([`stratum-recall`](stratum-recall.md#deployment)).

**Tools named in the member's own instructions that no server provides.** After writing the harness configurations, the projector reads `~/.claude/CLAUDE.md`, `~/.codex/AGENTS.md` and `~/.gemini/GEMINI.md` for tool names of the form `mcp__<server>__<tool>`. A server counts as present in any of these cases:

- this run projected it;
- the owner configured it in a harness file (`~/.claude.json`, `~/.mcp.json`, `~/.codex/config.toml`, `~/.gemini/settings.json`, `~/.gemini/config/mcp_config.json` or `~/.config/opencode/opencode.json`);
- the harness provides it itself (`ide`, and names beginning `claude_ai_` or `plugin_`).

Names are compared ignoring case and the difference between `-` and `_`. Any other server is reported under `stale_tools`, with the file, the server and the tool names. It is printed as a `warning:` line and named in the same notices block. Text inside the projector's own managed blocks is not read, so the notice does not keep itself alive. A begin marker with no end marker hides nothing.

The projector never edits the member's own text. It reports, and the owner or member fixes the file. The block goes when the cause does: it is rewritten on every attach and removed when there is nothing to say. Both checks are advisory: neither changes the exit status. Gemini reads no projected instruction block, so a stale name in `GEMINI.md` is reported but not answered with a notice there.

Older notes and instruction files can name a previous server for the same tools: for example, an instruction written before a node moved its memory to a [single pool](../design/single-owner-memory-pool.md) under another server name. The check reports those names too, and that is intended. The tools may well exist under the new name, but an agent cannot call them by the old one, so the file should be corrected.

**Hooks whose program is missing.** After writing the harness files, the projector reads every hook in Claude Code's settings, Codex's `hooks.json` and Antigravity's `hooks.json`, the owner's as well as its own, and works out which program each runs:

- the first word, quoted as a shell would quote it;
- after any `NAME=value` assignments, and after an `env` prefix with its options and assignments;
- with `~/` read as the home.

An absolute path must be an executable file, and a bare name must be on the projector's `PATH`. Some commands cannot be judged without running a shell: a variable, a substitution, a subshell, a relative path (which depends on the directory the harness runs it in), or `env -S`. Those are passed over, and so are shell builtins.

A missing program is reported under `dead_hooks` (file, event and command). It is also printed as a `warning:` line and named in the notices block. The projector never edits the owner's hooks: it reports them.

This catches the failure seen at the cutover from Agentbox. There, a member's `CLAUDE.md` still named `mcp__claude-flow__memory_*` and the profile projected no memory feature, so agents called tools that did not exist for weeks.

### Optional workspace commands

A project can deliver a local MCP server as a separate executable in a workhorse image. Add `--binary /path/to/stratum-imagemagick` to the normal `stratum-skills bundle` command for that image. Pair the executable with a reviewed skill that lists `mcp = ["imagemagick"]`. The shipped profile includes this feature.

```toml
[[feature]]
name = "workspace-imagemagick"
requires = ["command:stratum-imagemagick", "command:magick"]
[feature.mcp.imagemagick]
command = "stratum-imagemagick"
```

For local stdio features with only command or socket requirements and no required environment variables, `check` and `serve` verify those prerequisites without launching the command when the server is gated by its own bare command, or by a socket its own arguments name (a bridge such as `stratum-ws-bridge --socket <path>` in a feature requiring `socket:<path>`). The member's memory server is declared that way, in the workhorse profile's `member-memory` feature, so a skill that needs `stratum-memory` is reported ready exactly while the member's store answers. Use the same profile for projection and discovery. Regenerate older bound profiles when changing features. The executable runs with the member’s authority.

The web-summary feature also requires both the egress and gateway sockets. Gemini URL context requires the egress socket. A successful prerequisite check says nothing about remote model grants, account configuration or charges. The base catalogue reserves these workflows, browser automation, Spark, WebXR, Blender, private rendering and mail for reviewed project overlays. The default registry supplies no shared credentials for them.

### Individual hub services

The workhorse profile gives each resident MCP server one feature. A skill that calls this example lists `mcp = ["search"]` and `sidecars = ["stratum-hub"]` in its catalogue entry.

```toml
[[feature]]
name = "hub-search"
requires = ["hub:search"]
[feature.mcp.search]
type = "http"
url = "http://stratum-hub:9720/search/mcp"
```

Use the same resident name in the requirement, MCP key and URL. Each hub feature has one requirement and one server. Keep per-connection and private installation sockets separate.

At attach, a skill needs every MCP name in the effective server set before it can be linked. Removing a profile fragment also removes managed links to skills that depended on it. The discovery server reads the registry at startup with `--mcp`, defaulting to `/etc/stratum/mcp.json` when present. An explicitly named missing registry fails startup. Restart discovery after profile or registry changes. An ordinary MCP name missing from both sources or declared more than once makes the skill unavailable. Discovery does not start arbitrary servers to prove that registered commands work. Use `check` for that probe.

For each projection, dependency check or discovery refresh, the first hub requirement reads `/healthz` through `stratum-hub-9720.sock` in the sidecar directory. All routes share that result, including failures. The workspace uses curl with a one-second timeout and a 64 KiB response limit. Only running resident entries qualify. No provider query is sent. This check cannot establish provider credentials, quota or the availability of individual tools.

`check` and `serve` use the profile supplied by `--profile`, otherwise the store’s profile.toml if present, then /etc/stratum/profile.toml. For a custom profile pass the same file to all three commands. Discovery refreshes on the first request after the 30-second cache expires. Reattach or rerun projection to update assistant configurations after a service changes state. A skill that needs several services requires all of them.

Rebuild the workspace image and regenerate any combined member profiles together. Earlier binaries reject the new requirement. Existing profiles that only check for the hub socket keep their original behaviour.

## The ledger

`--state` names one JSON file, by default beside the persistent harness configs. It records, per file (keyed by its path under the home, so it holds no host path), exactly what the projector wrote and for which feature:

```json
{
  "schema": "stratum-ledger/1",
  "profile_sha256": "…",
  "registry_sha256": "…",
  "files": {
    ".claude.json": { "servers": { "memory": "shared-memory", "skills": "registry" } },
    ".claude/settings.json": {
      "hooks": [ { "feature": "shared-memory", "event": "UserPromptSubmit", "hash": "…" } ],
      "settings": { "statusLine": { "features": ["review-notes"], "sha256": "…" } },
      "created": true
    },
    ".codex/AGENTS.md": { "blocks": { "shared-memory": { "sha256": "…", "sep": 1 } } }
  }
}
```

It is deterministic: sorted maps, fixed field order, no timestamps. It holds names and hashes, never an expanded `${VAR}` value.

- **Servers** are removed by name and written again, so a changed endpoint reaches an existing workspace.
- **Hooks** are matcher groups appended after the owner's for the event, identified by the event and the sha256 of the group's compact JSON, with a count of copies. Of equal groups in one list the last ones, no more than the ledger records, are ours; the owner's are not reordered or rewritten. A wanted group the owner already has byte-identically is left to the owner, reported (`left alone hook <event>`), and not recorded, so it is neither duplicated nor ever removed.
- **Settings keys** record the sha256 of the value written, and the parent tables or objects the projector had to create for the key (`created_parents`). A different value later means the owner took the key over: it is released, reported, and not touched again. Removing the key prunes only the parents it created, and only when empty; a table or object the owner made stays, even empty. A record without `created_parents` (a ledger from before the field) lists none.
- **Instruction blocks** sit between `<!-- stratum:feature:<name>:begin -->` and `…:end -->` markers. A block is appended after the owner's text with a counted separator (`sep` newlines), so removing it restores the owner's text exactly. The skills block, which is not a feature, keeps its own markers and is not in the ledger.
- **Files.** `~/.claude/settings.json` is created only when there is something to put in it; if the projector created it, it deletes it again when nothing of the owner's is left.
- The ledger is written before a file changes (with the old and new entries together) and again afterwards, so an interrupted run can still be undone.
- The first format, `{"servers": [...]}`, is read and migrated: every name in it is owned by the feature `registry` in every file that carries servers, except that Codex is not given the registry's SSE servers (it never received them). For `OpenCode`, the migrated entry also lists the names the old code wrote in the flat `mcp.<name>` shape (`legacy_flat`); exactly those flat entries are removed, once. Any other flat `mcp.<name>` entry is the owner's, and a wanted server of that name is left to them and reported. A ledger that is neither format, or a newer schema, stops the run before anything is written.

## Known limits

Things the projector does not do, stated so they are not mistaken for guarantees:

- **L1. Owner JSON is rewritten on first contact.** `serde_json` keeps object keys sorted, so a JSON file the projector edits comes back with sorted keys (inside the owner's own objects too), two-space indentation and no trailing newline. Values are untouched. A harness that rewrites its own file in its own order (Claude Code does for `~/.claude.json`) will have it rewritten on every attach, and the read-modify-write is not safe against that harness writing at the same moment.
- **L2. Servers carry no hash.** A projected server the owner then edits (an extra environment variable, say) is overwritten on the next attach and deleted when its feature is dropped. Settings are protected by their recorded hash; servers are not.
- **L3. A lost ledger orphans what was written.** If the ledger is deleted, every server and settings key the projector wrote looks like the owner's: it is refused (the report shows only "left alone" lines, with no hint that the ledger is the cause), never updated and never removed. Hooks and instruction blocks recover, because they are found by hash and by marker.
- **L4. Block markers are found by first occurrence.** If the owner deletes a block's `:end` line, or quotes a marker in their own text, the next run can pair the wrong markers and replace the text between them. The recorded block hash is not checked.
- **L11. An owner cannot opt out of one key.** If the owner deletes a settings key the projector manages, it is written again on the next attach; the owner keeps a key only by giving it a different value.

## The report

`--report <file>` writes JSON with the schema `stratum-projection-report/1`: the sha256 of the profile and the registry, one entry per feature (`applied` or `omitted`, with each unanswered requirement and the unset `env` names), every clash, everything left alone because the owner got there first, and notes. When there are any, it also has `warnings` (essential features omitted), `stale_tools` (`file`, `server`, `tools`) and `dead_hooks` (`file`, `event`, `command`), as described under [essential features and missing tools](#essential-features-and-missing-tools); both are absent when empty, so a report with nothing to warn about is unchanged. It has no timestamp. Where there is a member store it also has `member_skills`: the `mode` the profile asked for, and the member skills `linked` and `unavailable`; a member skill hidden by a reviewed name is a line in `notes`.

## Skills

`project` also links each available Tier 0 skill into every harness's skill directory as a link into the read-only store, moves a real directory with a catalogued skill's name aside to `<dir>.retired/` (never deletes it), and keeps one short managed block in the two instruction files that says how to find the rest.

Skills in the [member store](#skills-added-at-run-time) are not linked. A profile can ask for them to be, with `[skills] member = "link"`; what that does, and what it gives up, is under [`check` and `project`](#check-and-project).

## Skills added at run time

The reviewed store is made by `build` from the catalogue, shipped to the host and mounted read-only. A second, **member store** can be layered over it for skills made on the node, for instance by a harness or a skill-authoring tool inside a workspace. It has the same layout (`sha256/<hex>/` trees, a link per name, `index.json` in the same format) and no `egress-allowlist.txt`.

Its location is `--member-store <dir>` on `serve`, `check`, `project`, `add` and `remove`, or the environment variable `STRATUM_SKILLS_MEMBER_STORE` when the flag is absent. With neither, `serve`, `check` and `project` read the reviewed store alone, as before, and `add` and `remove` stop with an error. There is a member store at a location when it holds an `index.json` file. A location that names nothing, an empty directory or something that is not a directory is no member store, and `serve`, `check` and `project` then write and answer exactly what they do with none named.

In a workspace, the runner provides it when the node sets `--workspace-member-skills-root` ([`stratum-runner`](stratum-runner.md#member-skill-store)): that slot's directory is mounted read-write at `/var/lib/stratum-skills-member` and the variable names that path. The registry in `deploy/workhorse/mcp.json` also starts `serve` with `--member-store /var/lib/stratum-skills-member`, so a harness that gives its MCP servers a reduced environment still reads the store; on a node without the mount that path is an empty directory in the image and nothing changes. The attach script gives `check` and `project` no such flag: they find the store through the variable, which the runner sets only where it mounts one.

### A build that skips a broken skill

`build` used to stop at the first catalogue entry it could not carry. It now leaves that skill out, builds the rest, prints `skipped <name>: <why>` on standard error for each, counts them in its summary line (`… N skipped as broken …`) and **exits 0**. The reasons are: no `SKILL.md` under the source directory, or a directory or file that cannot be walked or read (a dangling link, a permission error). `build --strict` restores the old behaviour: it fails at the first such skill, exits non-zero and writes no index. A failure to write the store itself is an error in both modes. `build` writes no report file, so the list is on standard error only.

`build` applies no audit. `audit` is a separate command that records what a skill appears to need, for a reviewer; it refuses nothing, so "failed the audit" is not one of the reasons above.

### `add`

`stratum-skills add <dir>` takes one skill directory through the same reading, rewriting, annotating and addressing as `build` (one code path, `build::stage`), then:

1. takes an exclusive `flock` on `<member store>/.lock`, as the projector does on its ledger, so two `add`s wait for each other;
2. writes the tree to `sha256/<hex>.tmp` and renames it to `sha256/<hex>`, swaps the `<name>` link by a rename, and replaces `index.json` by a rename, in that order, so a reader that follows the index always finds the files;
3. reports `added`, `replaced` or `unchanged`. Adding the same content under the same name again writes nothing, and the first `added` time stands.

The name is the directory's name, or `--name`. A changed skill of the same name replaces the old one, and the old tree is deleted.

**Requirements.** `build` does not derive requirements; it copies them from the reviewed catalogue. `add` has no catalogue, so for each of `requires_tools`, `requires_sidecars`, `requires_mcp` and `requires_credentials` it uses the list stated in the `SKILL.md` front matter, written the way the store writes it (`requires_tools: ["ffmpeg", "jq"]`, on one line), and where a key is absent it uses what `audit` finds: commands, MCP servers and credential variables. `audit` cannot find sidecars, so those are empty unless stated. The stored `SKILL.md` carries the result, as a reviewed skill's does.

**Refused**, with nothing written and exit status 1: a name that is not a skill name (below); a name the reviewed store already has; a reviewed store whose index cannot be read (the clash could not be ruled out); no `SKILL.md`; a link that points outside the directory (a link that stays inside is copied as the file it points to); a file larger than the build's 64 MiB limit (which `build` silently leaves out of a reviewed skill); a stated requirement list that is not a one-line list of plain names; a directory that cannot be walked.

**Skill names** are now checked by one rule everywhere, the catalogue included: 1 to 64 bytes, starting with an ASCII letter or digit, then letters, digits, `.`, `_` or `-`, and not `sha256`, `index.json` or `egress-allowlist.txt`. All 128 catalogue names already satisfy it.

### The size limit

`add` holds the member store to two limits:

| Limit | Flag | Variable, when the flag is absent | Default |
|---|---|---|---|
| Bytes of skill trees | `--member-max-bytes <n>` | `STRATUM_SKILLS_MEMBER_MAX_BYTES` | 268,435,456 (256 MiB) |
| Skills in the index | `--member-max-skills <n>` | `STRATUM_SKILLS_MEMBER_MAX_SKILLS` | 256 |

Each is a whole number. `0` admits nothing; there is no value that means "no limit". A variable that is set and is not a whole number stops `add` with an error (exit 1) and is never read as the default. An empty variable counts as unset.

**What is measured.** Bytes are the lengths of the regular files under the store's `sha256/` directory, added up: every tree on disk, including one the index no longer names (left by an interrupted `add`, or put there some other way). It is length, not disk blocks, and links are not followed. The index and the name links are not counted. Skills are the entries in `index.json`.

**When.** After the skill has been read and addressed, and inside the same `flock` that serialises `add` and `remove`, so the numbers cannot move between the measurement and the write. Two `add`s started together that each fit and do not fit together end with exactly one stored.

**The rule.** `add` refuses when it would leave the store both larger than it is and over a limit. So on a store that is already over a limit (the limit was lowered, or something was written directly), a skill can still be replaced by a smaller one, replacing a skill is never refused for the count, and adding identical content again is still `unchanged`. `remove` is never refused.

**The refusal** writes no tree, link or index, prints one line on standard error and exits **3**:

```text
Error: the member store is full: with big it would hold 5282 bytes, and the limit is 3000 (--member-max-bytes or STRATUM_SKILLS_MEMBER_MAX_BYTES); it holds 1143 bytes in 1 skill(s) now; nothing was added; `stratum-skills remove <name>` makes room
```

While a replacement is being made, the old and the new tree are both on disk for a moment; the limit is on what is left afterwards.

**What it is not.** The limits are read by the `add` the member runs, from that member's own command line and environment, and the member can write the directory without `add` at all. They stop an honest author, or a skill-authoring tool in a loop, from filling the host filesystem by accident. They are not a quota a member cannot exceed; that takes a filesystem quota on the member skill root, which the runner does not set (M3).

`skills_list` reports what the store holds as `"member_store": {"skills": n, "bytes": n}`, measured when the server last read the member index, and `check` reports the same (below). Neither reports the limits, because a limit given to `add` by flag is not known to them.

### `check` and `project`

Both read the member store through the same code as `serve` (`src/layer.rs`), so the three agree: a skill's origin is the store it was read from, a member skill with a reviewed skill's name is hidden and reported, a member skill is never Tier 0, and a member index that cannot be read is reported and ignored while the reviewed skills carry on.

**`check`**, where there is a member store:

- probes and judges member skills exactly as reviewed ones, sharing each probe;
- gives every skill an `origin` (`reviewed` or `member`) in the JSON report and an `origin` column in the Markdown one, and a member skill its `added` time in the JSON;
- adds `member_store` to the JSON report (`skills`, `bytes`, `clashes`, `notes`) and a "Member store" section to the Markdown one, which says how many of the skills listed are member-made and unreviewed, what the store holds, and one line per hidden or left-out skill.

Without a member store none of these appear: the report has the keys and the Markdown the text it had before. `check` still exits 0 whatever it finds.

**`project`** does not link member skills into a harness's skill folder unless the profile asks:

```toml
[skills]
member = "link"     # default "search"
```

The reason it is a choice, and off by default: a skill linked into a harness's folder is loaded by the harness itself. It does not pass through `skills_load`, so it does not carry the unreviewed notice (M4), and the harness shows it beside the pinned, reviewed skills. D15 makes the profile the one declaration of what the projector writes, so the profile is where that is accepted. The profile is the node administrator's file; the shipped workhorse profile does not set it.

| | `member = "search"`, or no `[skills]` table, or no profile | `member = "link"` |
|---|---|---|
| Member skills in harness skill folders | None. | Each one that can work here (its commands, sidecars and credential variables are present; the same test as Tier 0), as a link to `<member store>/<name>`. |
| A link into the member store already in a skill folder | Removed. | Removed unless it is one of the links wanted now. |
| The managed instruction block | Says that skills made on the node are unreviewed, found by the same search and marked `origin: member`. Names none. | Names the linked ones as made on the node and not reviewed by its administrator. |
| Report `member_skills` | `{"mode": "search", "linked": [], "unavailable": []}` | The names linked, and those that cannot work here. |

In both modes the "pinned" and "approved" counts in the block are reviewed skills only, a member skill hidden by a reviewed name is a `member store: …` line in the report's notes and on the attach log, and a real directory in a skill folder is retired only for a *reviewed* skill's name. Under `link`, something of the owner's that already has a member skill's name in a folder (a directory, or a link elsewhere) is left alone and reported. `link` with no member store named is reported and links nothing.

A link into the member store is treated as the projector's own, as a link into the reviewed store always was. A member who wants a skill of theirs in a harness folder on a node that has not opted in keeps a real directory there; the projector does not touch that.

### Provenance

Every index entry has `origin`, `reviewed` or `member`, and a member entry has `added` (RFC 3339, UTC). An index written before the field existed reads as `reviewed`. The existing `provenance` string stays: `node:<name>` for a reviewed skill, `member:<name>` for a member one, in the index and in the stored front matter. A `provenance` line the author wrote is replaced.

Readers decide `origin` from **which store an entry was read from**, never from the field: a member index that says `reviewed` is still served as `member`.

- `skills_search` and `skills_list` results carry `origin`, and `added` for a member skill.
- `skills_load` of a member skill starts with one line, `> Notice: <name> is a member-made skill, added on this node at <time> and not reviewed by its administrator. …`, followed by the usual stamp, which names the file's real path. A reviewed skill loads exactly as before.
- A member skill with a reviewed skill's name is hidden. The name is listed under `clashes` in every `skills_search` and `skills_list` result and logged on the server's standard error. `add` refuses to create such a skill; this covers an index written some other way, or a reviewed skill that arrived later.
- A member index entry that names a requirement which is not a plain name (letters, digits, `.`, `_`, `+`, `-`, at most 64 bytes: what `add` itself writes) is left out and reported, by `serve`, `check` and `project` alike. Those strings go on to probes and into reports, and the index is a file a member can write.
- A member index that is missing means no member skills. One that cannot be read or parsed is logged and ignored, and the reviewed skills are served.

A running `serve` re-reads the member index, when its text has changed, in the same recompute that refreshes availability, at most every 30 seconds. An added or removed skill therefore appears or goes without a restart, up to 30 seconds later. For a skill that requires a pod application, `skills_load` rechecks the installation and required tools on every request, including requests for individual files. The result updates that skill’s availability without extending the cache lifetime for other skills.

### Threat model

Whoever can run `add` can also write the member store directly, so its contents are untrusted every time they are read, and the checks in `add` are not a barrier against the member. They stop an honest author or tool from storing something broken, oversized, misnamed or pulled in through a stray link, from filling the store past its limits, and from carrying a provenance line that claims review. What holds whatever the store contains: a member skill cannot replace or pass as a reviewed one in `serve`, `check` or `project`, is never Tier 0, adds nothing to the egress allowlist, loads with the notice, and is in no harness's skill folder by the projector's hand unless the node's profile says `member = "link"`.

Nothing inspects what a member skill says. A skill is instructions to an agent, and an unreviewed one can ask for anything the workspace already allows; the notice and the `origin` field are what the agent and the member have to go on.

### Known limits

- **M1. A linked member skill carries no notice in the harness.** Under `[skills] member = "link"` the harness loads the skill from its own folder. The only statements that it is unreviewed are the managed block in `~/.claude/CLAUDE.md` and `~/.codex/AGENTS.md` and the stored `provenance: member:<name>`; Antigravity and `OpenCode` have no instruction file from the projector, so there the front matter is all there is. Links are made on attach: a skill added later is linked at the next attach, and one removed leaves a dangling link until then. Every usable member skill is linked, up to the store's limit of skills, and a harness that reads every skill's description at start pays for each. If the member store stops being named to `project` at all, links it made earlier stay, dangling.
- **M2. Derived requirements are guesses.** `audit` matches patterns. It can name a command a skill only mentions, which makes the skill unavailable until the author states the list (`requires_tools: []`), and it can miss one, which makes the skill look available where it will not work. A member skill's `requires_mcp` is recorded and, as for reviewed skills, not probed by `serve`.
- **M3. The size limit is not a quota.** `add` enforces it on itself ([above](#the-size-limit)); a member can pass a larger limit or write the directory directly. It counts file lengths, so a sparse file counts in full and a hard link is counted once per name. A hard link to a file outside a skill directory is still not detected by `add`. The runner's mount adds no quota: against a member who means to, the store is bounded only by the host filesystem its root is on.
- **M4. The notice is on `skills_load` only.** A harness that reads a file from the member store directly sees no notice; the stored front matter does say `provenance: member:<name>`.
- **M5. Up to 30 seconds, and only for a server that was given the store.** A `serve` started without the member store never sees it. The registry shipped in `deploy/workhorse/mcp.json` passes the fixed path the runner mounts it at; a registry of the operator's own must pass the flag too, or rely on the environment variable reaching the server.
- **M6. The lock is advisory.** It serialises `add` and `remove`. A process that writes the store without them is not serialised, and the lock file is never removed.
- **M7. A tolerant build can ship a short store.** Exit status 0 no longer means every catalogued skill was carried. A pipeline that must not ship without one uses `--strict` or reads standard error. A skipped skill's link and tree from an earlier build into the same `--out` stay on disk, unindexed.
- **M8. Paths inside a member skill are not rewritten to the member store.** References to reviewed skills are rewritten to `/run/skills/<name>` as in a build; a member skill that refers to its own files by an absolute path must use the member store's path.

- **M9. The store lasts until its slot is wiped.** The member store is a directory per slot outside the slot's filesystem. A wipe of the slot empties it and the runner frees the slot only once it is empty, so the slot's next member starts with no skill of the previous member's ([`stratum-runner`](stratum-runner.md#member-directories-and-a-wipe)). Until the administrator wipes the slot, a member who has left keeps their store on the host.

### What is not built

A quota the member cannot exceed (M3), and a notice inside the harness for a linked member skill (M1). Everything in this section is built and tested in this repository, and has been run on a host in part: a skill added in a workspace was found by `skills_search` as member-made (alpha.10), and S12's link, shipped-profile and limit cases passed at alpha.17 ([records](../evidence/step-4b/alpha17-host-run.md)); the add, shipped and restore cases passed again at alpha.20 ([record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance)). Still to be observed in a real workspace: a harness listing the linked skill (S12), and the wipe's refusals. In particular, that the attach script's `check` and `project` see `STRATUM_SKILLS_MEMBER_STORE` has only been tested by setting the variable for the binary, not on a node.

## Tool filter

`stratum-skills tool-filter` is what a profile names when a server's tools are to be granted group by group. The harness starts the filter; the filter starts the server and sits between them. Contract cases MR1 to MR6 in the [multi-repo workspaces expectations](../expectations/multi-repo-workspaces.md); its first user is the feature `meta` ([multi-repo workspaces](../guides/multi-repo-workspaces.md)). Tested here against a stand-in server; not yet run in a workspace.

```toml
[feature.mcp.notes]
command = "/usr/local/bin/stratum-skills"
args = ["tool-filter", "--tools", "/etc/stratum/notes-tools.toml",
        "--grant", "read", "--need-env", "NOTES_DIR", "--", "notes-mcp"]
env = { NOTES_DIR = "${NOTES_DIR}" }
```

The groups file puts each tool in exactly one group:

```toml
schema = "stratum-tool-groups/1"

[group.read]                    # [a-z0-9][a-z0-9-]{0,62}
tools = ["notes_list", "notes_get"]

[group.write]
tools = ["notes_put"]
```

| Message | What the filter does |
|---|---|
| An answer to `tools/list` | Removes every tool whose group is not granted, and every entry without a name. Nothing else in the answer changes. |
| `tools/call` for a granted tool | Passes it. |
| `tools/call` for any other tool | Answers it itself with `isError: true` and a text that names the tool, its group and the groups granted. The server never sees it. |
| A line that is not JSON, or a batch | Answers `-32700` or `-32600`. Neither is passed on. |
| Anything else, either way | Passes it. |

The grant is an allow list. A tool that no group names reaches no harness, so a server that gains a tool gives a harness nothing new until somebody puts the tool in a group; the filter names such a tool on standard error when it sees one in a listing, and a listed tool the server does not offer likewise.

The server is sent the message the filter parsed, written out again as one line, never the client's own bytes. A line the two could read differently, such as one with a key given twice, is therefore judged and run as the same thing.

Before the server is started, the filter refuses: a groups file with an unknown key, another schema string, a malformed name or a tool in two groups; a `--grant` that names no group of the file; and a `--need-env` variable that is unset or empty. A harness then shows a server that failed to start, with the reason on its standard error.

Because the filter is the process a harness starts, the grant holds in Claude Code, Codex, Antigravity and OpenCode alike, and the projector writes no harness setting for it.

**Limits.** It is not a sandbox: an agent with a shell can run the server's own command line tools. It does not judge a granted tool's arguments. It does not know what a tool does: a tool in the wrong group is granted with that group. It holds one line in memory at a time, with no upper bound on a line's length, as the server's own output has none. While no listing is outstanding it copies the server's lines through without reading them.

## Files

| Path | What |
|---|---|
| `src/build.rs` | The store build; reading, rewriting and addressing one skill (`stage`, `place`), shared with `add`. |
| `src/member.rs` | `add` and `remove`: the member store, its limits and what it holds. |
| `src/layer.rs` | Reading the reviewed and member stores as one list, for `serve`, `check` and `project`. |
| `src/lock.rs` | The exclusive file lock used by `project` and by `add` and `remove`. |
| `src/serve.rs` | The discovery MCP server. |
| `src/profile.rs` | Profile schema, validation, clash analysis, `profile check`. |
| `src/project.rs` | Plan and apply; the report. |
| `src/edit.rs` | Pure editors for the harness files (JSON and TOML). |
| `src/blocks.rs` | Instruction blocks. |
| `src/ledger.rs` | Ledger format and migration. |
| `src/reach.rs` | Service probes behind `requires`. |
| `src/filter.rs` | `tool-filter`: the groups file, the two directions of the filter, `--check` and `--audit`. |
| `testdata/golden/` | Expected output per harness for the golden tests. |
| `tests/modules.rs` | `build --module`, and the modules published under `skills/` ([contract](../expectations/skill-modules.md)). |
| `tests/cli.rs` | The binary run as a command: exit statuses, the limits' flags and variables, and unchanged output without a member store. |

## Skill modules

A module is a directory holding a `catalogue.toml` and one complete directory per skill. This repository publishes some under [`skills/`](../../skills/README.md) ([D29](../design/skill-modules.md)); a project can keep its own in the same form. None is installed by default. Name each one you want when building a store.

```sh
stratum-skills build --strict --module skills/github --module skills/engineering --out "$NEW_STORE"
```

Modules alone make a store, so `--source` and `--catalogue` may both be left out. Give them together to combine modules with a catalogue.

```sh
stratum-skills build --strict --source "$SOURCE" --catalogue deploy/skills/catalogue.toml \
  --module skills/evidence --overlay "$PROJECT/skills" --out "$NEW_STORE"
```

| A module entry whose name | Result |
|---|---|
| the catalogue does not mention | Added to the store. |
| the catalogue marks `overlay` | Fills the slot. |
| the catalogue carries (`keep` or `adapt`) | Replaces it, text and requirements, as an overlay entry would. No migration note is appended. |
| the catalogue merges or drops | Refused. A module cannot bring back a skill the catalogue decided against. |
| another module also offers | Refused, naming both modules. |
| the project `--overlay` also supplies | The overlay's skill is stored. A project replacement wins over a published module. |

Every module entry must use `action = "keep"` and supply the whole directory and the full requirements. A module skill that cannot be read fails the build with or without `--strict`, and no index is written. A module's skills are stored with provenance `node:<name>`, like any skill the administrator chose: selecting the module is the review, so read what it adds, including `egress-allowlist.txt` in the new store, before mounting it.

Published modules are not part of the workhorse store or the workspace bundle. A node that wants them builds its store with the flags above.

## Reviewed project replacements

Use `--overlay` to ship project-owned versions of selected skills. Give it a directory containing a reviewed catalogue.toml and one complete directory per replacement. Each entry must use `action = "keep"` and match a carried name or an explicit overlay slot in the base catalogue. The replacement supplies the whole directory and the full requirements, including any tier0, commands, credentials, mcp, sidecars and egress_hosts. Review permission changes before distributing a store.

```sh
stratum-skills build --strict --source "$SOURCE" --catalogue deploy/skills/catalogue.toml \
  --overlay "$PROJECT/stratum/skills" --out "$NEW_STORE"
```

Set `action = "overlay"` in the base catalogue when a workflow may ship only as a reviewed replacement. Without the matching project entry, the builder omits the workflow even when a reference directory exists. A broken replacement fails the build. For example, email-search uses this rule to keep legacy gateway credentials and instructions out of the default workspace. A project can supply an email-search replacement that requires a [named member application](#named-applications).

A name the base catalogue marks `merge` is one that another skill covers. `merge_into` gives that skill, which is carried or is itself an overlay slot. An overlay that still supplies the merged name fails the whole build, and the message names the skill it was merged into. Remove the entry and its directory from the overlay. To keep the project's own text, move it into the overlay's version of the skill named, or publish it to the store from a [module](#skill-modules) under a name the catalogue does not mention.

Use trusted committed sources and a new output directory. The loader skips hidden paths, `__pycache__`, `node_modules` and `target` directories. A broken replacement fails the build even without `--strict`. Base files never fill holes in a replacement. The base catalogue still controls which names can ship. An ordinary `adapt` entry rewrites known memory and skill references and appends migration instructions. Review the actual commands before relying on them.

Check the generated index, directory digests and egress list. Mount the new store read-only on a test workspace, run `stratum-skills check` there and exercise each affected workflow with a consenting test member. A passing dependency check does not exercise the workflow itself.

### Named applications

A reviewed workflow can depend on an application skill by name. Add this line to its catalogue entry in either a standalone project or a replacement overlay.

```toml
mcp = ["app:notes"]
```

When a workflow needs specific operations, qualify each dependency with the exact tool name.

```toml
mcp = ["app:notes/read_note", "app:notes/search_notes"]
```

Both operations must appear in the member bridge’s live `tools/list` for that installation. An older worker can still support workflows that need only `read_note`. A check, projection or discovery pass shares one list per installation. Loading a skill checks again immediately. The server configuration keeps the plain installation name. Tool discovery does not authorise a call or verify provider budgets.

A project that owns all its skill directories can build directly from its own catalogue. Set PROJECT_SKILLS to the directory containing catalogue.toml and the skill directories. Use a fresh destination for each member.

```sh
stratum-skills build --strict --source "$PROJECT_SKILLS" \
  --catalogue "$PROJECT_SKILLS/catalogue.toml" \
  --bindings "$BINDINGS" --base-profile deploy/workhorse/profile.toml \
  --out "$NEW_STORE"
```

Build with the [member’s bindings and base profile](../guides/pod-applications.md#per-member-workhorse-stores). The builder looks up the exact application skill name in the validated bindings and records its private pod server in the workflow. Several workflows can use the same installation. The binding grants no additional tools or pod access.

Without a matching binding, the requirement stays visible in the index. The dependency report explains what is missing, the skill server marks the workflow unavailable and projection skips its link. A shared MCP entry of the same name cannot satisfy it. Rebuild after installing or replacing the application. Keep each resulting store private to its member and use the current source build of stratum-skills for both building and serving.

### Private browser workflows

The default workhorse registry omits the shared browser endpoint. A project can declare `mcp = ["app:browser-tools"]` on each workflow that requires the member’s browser. Bind it to the installation before projecting the store. Without the binding, discovery reports a missing application. A legacy raw CDP script still needs a separate port to the private tool contract.

Before retiring a shared browser, close its sessions and remove its relay and any manually added harness entries. Project the new store, inspect the ownership report and test two members with different tabs and cookies. Revoke the old route at the node. Removing a registry entry alone cannot revoke an existing relay.
