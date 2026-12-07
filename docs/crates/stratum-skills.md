# stratum-skills

The skill store tool, and its binary, `stratum-skills`. Unpublished (`publish = false`): it is built from this repository and shipped in the workspace image, never installed from crates.io.

## What it is for

A Stratum workspace is a hardened container a member attaches to. `stratum-skills` decides what the agent harnesses inside it can see: which skills are available and why others are not, which MCP servers, hooks, settings and instructions each harness is given, and how to take them away again without touching what the member configured themselves.

## Commands

| Command | What it does |
|---|---|
| `audit <root>` | Records, per skill under `<root>`, the commands, MCP servers, endpoints, packages, host paths and credential variables it appears to need. The output feeds a reviewed table; nothing installs from it. |
| `closure <paths>` | Lists the Nix runtime closure an image must carry. |
| `build --source --catalogue --out` | Makes the content-addressed skill store from the reviewed catalogue. |
| `check` | Decides, inside a workspace, which skills can work there (commands on `PATH`, sidecar sockets, MCP servers that answer, credential variables set). |
| `serve` | The Tier 1 discovery MCP server (`skills_search`, `skills_load`, `skills_list`) over stdio. |
| `project` | On every attach: writes the registry, the profile's features and the pinned skills into every harness. Described below. |
| `profile check --profile <file> [--mcp <registry>]` | Validates a profile offline (schema, names, unknown keys, clashes) and prints its sha256. Exit status is non-zero on any error. |
| `bundle` | Stages the workhorse workspace image's build context from the tools on the host's `PATH`. |

`project` flags: `--home`, `--mcp` (the registry), `--store`, `--sidecars`, `--state` (the ledger), and two optional ones, `--profile <file>` and `--report <file>`.

## The workspace profile

One TOML document declares the workspace's agent environment as a list of **features**. A feature is data and runs no code. `project` applies it on each attach. [An example](../../deploy/examples/profile.example.toml) ships in `deploy/examples/`.

```toml
schema = "stratum-profile/1"

[[feature]]
name = "shared-memory"                      # [a-z0-9][a-z0-9-]{0,62}; "registry" is reserved
requires = ["sidecar:memory:8080"]          # socket:<abs path> | sidecar:<name>:<port> | command:<name>
env = ["MEMORY_TOKEN"]                      # names only

[feature.mcp.memory]                        # stdio, http or sse, as the registry accepts them
command = "/usr/local/bin/example-bridge"
args = ["stdio", "--socket", "/run/sidecars/memory-8080.sock"]

[[feature.instruction]]
harness = ["claude", "codex"]               # omitted = both
text = "Durable notes go through the `memory` tools."

[[feature.hook]]                            # Claude Code only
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
| Antigravity | `~/.gemini/settings.json` | `~/.gemini/settings.json` | none | none |
| `OpenCode` | `~/.config/opencode/opencode.json` | `~/.config/opencode/opencode.json` | none | none |

Hook events are a closed list (`PreToolUse`, `PostToolUse`, `UserPromptSubmit`, `Notification`, `Stop`, `SubagentStop`, `PreCompact`, `SessionStart`, `SessionEnd`): a misspelt event would never fire. A settings key may not reach into a harness's MCP section or Claude Code's `hooks`; those are accounted for through `[feature.mcp]` and `[[feature.hook]]`.

### Behaviour

- **Removal (P2).** Dropping a feature, or the whole profile, returns every file to what it would hold had the feature never been projected: equal as values; JSON files are rewritten with sorted keys. Text files (`config.toml`, the instruction files) come back byte for byte.
- **One run at a time.** `project` holds an exclusive `flock` on `<ledger>.lock`, beside the ledger, from before it reads anything until it exits. A second attach that starts meanwhile waits for the first (it does not fail) and then starts from what the first left, so it cannot mistake the first's entries for the owner's. Every file is written through a temporary file created exclusively under a name of its own, with the mode of the file it replaces (0600 for a new one), and renamed into place.
- **Secrets by name.** In a feature's `[feature.mcp.*]`, every `headers` value and every `env` value must contain a `${NAME}` reference; a literal is rejected by `profile check` with a message saying secrets are referenced by name. The names referenced there are reported with the feature's `env` names when they are unset. (The registry keeps its own, unchanged rules.)
- **Reserved name.** An MCP server may not be called `servers`, in a profile or in the registry: `OpenCode` keeps its servers in a table of that name.
- **Pure and repeatable.** The files written are a function of the profile, the registry, the harness and which services answer now. A second run changes nothing, byte for byte, the ledger and the report included. JSON files the projector rewrites come back with sorted keys, because `serde_json` here keeps maps ordered; values are untouched.
- **The registry is a feature.** `--mcp` works as before: its servers are the implicit feature `registry`, with no requirements. A server name defined by two features, the registry included, is a clash.
- **Requirements.** A feature whose `requires` do not all answer is omitted whole, and what it wrote on an earlier run is removed. It is reported in the run's output, in the log line `feature <name> omitted: <why>` and in the report. `socket:` and `sidecar:` need a Unix socket that accepts a connection within 500 ms and then does not close it straight away: the probe waits up to 300 ms, and an immediate end of file or reset means "does not answer" (the sidecar relay accepts first and drops the client when its upstream is down), while a connection still open after the wait, or one that sends something, answers. A requirement therefore costs at most 800 ms, always under 1 s, and a healthy silent peer costs the full 300 ms (a sidecar is `<name>-<port>.sock` in `--sidecars`; the TCP leg that `check` also tries is not part of this). `command:` needs an executable on `PATH`. Unset `env` names are reported, never printed, and do not omit the feature.
- **Single slots.** If several features set the same key in one harness, the profile must name one `owner`, or an ordered `chain` for a key whose values are all arrays (they are concatenated in order). An unresolved clash is an error naming every claimant: nothing is written for that slot (and what was written before is removed), everything else is projected, the report lists the clash, and `project` exits non-zero. A key lying inside another feature's key (`a` and `a.b`) is a clash no `[[resolve]]` can settle. If the owner (or every member of a chain) is omitted because a service does not answer, the slot is left empty and the report says so; no other claimant takes it over.
- **The owner wins.** A server name the owner already defines, a settings key the owner already sets, and a key whose value the owner changed after it was written are left alone and reported (`left alone … in <file>`). The previous value is not saved and restored, because it is never overwritten. This is a change from the first version, which overwrote an owner's server of the same name as a registry server.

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

`--report <file>` writes JSON with the schema `stratum-projection-report/1`: the sha256 of the profile and the registry, one entry per feature (`applied` or `omitted`, with each unanswered requirement and the unset `env` names), every clash, everything left alone because the owner got there first, and notes. It has no timestamp.

## Skills

`project` also links each available Tier 0 skill into every harness's skill directory as a link into the read-only store, moves a real directory with a catalogued skill's name aside to `<dir>.retired/` (never deletes it), and keeps one short managed block in the two instruction files that says how to find the rest.

## Files

| Path | What |
|---|---|
| `src/profile.rs` | Profile schema, validation, clash analysis, `profile check`. |
| `src/project.rs` | Plan and apply; the report. |
| `src/edit.rs` | Pure editors for the harness files (JSON and TOML). |
| `src/blocks.rs` | Instruction blocks. |
| `src/ledger.rs` | Ledger format and migration. |
| `src/reach.rs` | Service probes behind `requires`. |
| `testdata/golden/` | Expected output per harness for the golden tests. |
