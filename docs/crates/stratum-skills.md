# stratum-skills

The skill store tool, and its binary, `stratum-skills`. Unpublished (`publish = false`): it is built from this repository and shipped in the workspace image, never installed from crates.io.

## What it is for

A Stratum workspace is a hardened container a member attaches to. `stratum-skills` decides what the agent harnesses inside it can see: which skills are available and why others are not, which MCP servers, hooks, settings and instructions each harness is given, and how to take them away again without touching what the member configured themselves.

## Commands

| Command | What it does |
|---|---|
| `audit <root>` | Records, per skill under `<root>`, the commands, MCP servers, endpoints, packages, host paths and credential variables it appears to need. The output feeds a reviewed table; nothing installs from it. |
| `closure <paths>` | Lists the Nix runtime closure an image must carry. |
| `build --source --catalogue --out [--strict]` | Makes the content-addressed skill store from the reviewed catalogue. A skill that cannot be carried is left out and reported; `--strict` fails at the first one. |
| `check` | Decides, inside a workspace, which skills can work there (commands on `PATH`, sidecar sockets, MCP servers that answer, credential variables set). |
| `serve [--member-store <dir>]` | The Tier 1 discovery MCP server (`skills_search`, `skills_load`, `skills_list`) over stdio, over the reviewed store and, when one is named, the member store. |
| `add <dir> [--name] [--store] [--member-store]` | Adds one skill directory to the member store on a running node, unreviewed. Described under [Skills added at run time](#skills-added-at-run-time). |
| `remove <name> [--member-store]` | Removes a skill from the member store. It cannot touch the reviewed store. |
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

- **Removal (P2).** Dropping a feature, or the whole profile, returns every file to what it would hold had the feature never been projected: equal as values; JSON files are rewritten with sorted keys.
- **One run at a time.** `project` holds an exclusive `flock` on `<ledger>.lock`, beside the ledger, from before it reads anything until it exits. A second attach that starts meanwhile waits for the first (it does not fail) and then starts from what the first left, so it cannot mistake the first's entries for the owner's. Every file is written through a temporary file created exclusively under a name of its own, created with mode 0600, given the replaced file's mode (0600 for a new one) before it is renamed into place.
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

## Skills added at run time

The reviewed store is made by `build` from the catalogue, shipped to the host and mounted read-only. A second, **member store** can be layered over it for skills made on the node, for instance by a harness or a skill-authoring tool inside a workspace. It has the same layout (`sha256/<hex>/` trees, a link per name, `index.json` in the same format) and no `egress-allowlist.txt`.

Its location is `--member-store <dir>` on `serve`, `add` and `remove`, or the environment variable `STRATUM_SKILLS_MEMBER_STORE` when the flag is absent. With neither, `serve` reads the reviewed store alone, as before, and `add` and `remove` stop with an error. A location that names nothing, an empty directory or something that is not a directory is served as no member store.

In a workspace, the runner provides it when the node sets `--workspace-member-skills-root` ([`stratum-runner`](stratum-runner.md#member-skill-store)): that slot's directory is mounted read-write at `/var/lib/stratum-skills-member` and the variable names that path. The registry in `deploy/workhorse/mcp.json` also starts `serve` with `--member-store /var/lib/stratum-skills-member`, so a harness that gives its MCP servers a reduced environment still reads the store; on a node without the mount that path is an empty directory in the image and nothing changes.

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

**Refused**, with nothing written: a name that is not a skill name (below); a name the reviewed store already has; a reviewed store whose index cannot be read (the clash could not be ruled out); no `SKILL.md`; a link that points outside the directory (a link that stays inside is copied as the file it points to); a file larger than the build's 64 MiB limit (which `build` silently leaves out of a reviewed skill); a stated requirement list that is not a one-line list of plain names; a directory that cannot be walked.

**Skill names** are now checked by one rule everywhere, the catalogue included: 1 to 64 bytes, starting with an ASCII letter or digit, then letters, digits, `.`, `_` or `-`, and not `sha256`, `index.json` or `egress-allowlist.txt`. All 128 catalogue names already satisfy it.

### Provenance

Every index entry has `origin`, `reviewed` or `member`, and a member entry has `added` (RFC 3339, UTC). An index written before the field existed reads as `reviewed`. The existing `provenance` string stays: `node:<name>` for a reviewed skill, `member:<name>` for a member one, in the index and in the stored front matter. A `provenance` line the author wrote is replaced.

Readers decide `origin` from **which store an entry was read from**, never from the field: a member index that says `reviewed` is still served as `member`.

- `skills_search` and `skills_list` results carry `origin`, and `added` for a member skill.
- `skills_load` of a member skill starts with one line, `> Notice: <name> is a member-made skill, added on this node at <time> and not reviewed by its administrator. …`, followed by the usual stamp, which names the file's real path. A reviewed skill loads exactly as before.
- A member skill with a reviewed skill's name is hidden. The name is listed under `clashes` in every `skills_search` and `skills_list` result and logged on the server's standard error. `add` refuses to create such a skill; this covers an index written some other way, or a reviewed skill that arrived later.
- A member index that is missing means no member skills. One that cannot be read or parsed is logged and ignored, and the reviewed skills are served.

A running `serve` re-reads the member index, when its text has changed, in the same recompute that refreshes availability, at most every 30 seconds. An added or removed skill therefore appears or goes without a restart, up to 30 seconds later.

### Threat model

Whoever can run `add` can also write the member store directly, so its contents are untrusted every time they are read, and the checks in `add` are not a barrier against the member. They stop an honest author or tool from storing something broken, oversized, misnamed or pulled in through a stray link, and from carrying a provenance line that claims review. What holds whatever the store contains: a member skill cannot replace or pass as a reviewed one, is never Tier 0, adds nothing to the egress allowlist, and loads with the notice.

Nothing inspects what a member skill says. A skill is instructions to an agent, and an unreviewed one can ask for anything the workspace already allows; the notice and the `origin` field are what the agent and the member have to go on.

### Known limits

- **M1. `check` and `project` read only the reviewed store.** A member skill is not in the `check` report and is never linked into a harness's skill directory. It is reachable through the MCP server alone.
- **M2. Derived requirements are guesses.** `audit` matches patterns. It can name a command a skill only mentions, which makes the skill unavailable until the author states the list (`requires_tools: []`), and it can miss one, which makes the skill look available where it will not work. A member skill's `requires_mcp` is recorded and, as for reviewed skills, not probed by `serve`.
- **M3. No limit on the store as a whole.** Only the 64 MiB per-file limit applies. Nothing caps the number of skills or their total size, and a hard link to a file outside the directory is not detected. The runner's mount adds no quota either: the store is bounded only by the host filesystem its root is on.
- **M4. The notice is on `skills_load` only.** A harness that reads a file from the member store directly sees no notice; the stored front matter does say `provenance: member:<name>`.
- **M5. Up to 30 seconds, and only for a server that was given the store.** A `serve` started without the member store never sees it. The registry shipped in `deploy/workhorse/mcp.json` passes the fixed path the runner mounts it at; a registry of the operator's own must pass the flag too, or rely on the environment variable reaching the server.
- **M6. The lock is advisory.** It serialises `add` and `remove`. A process that writes the store without them is not serialised, and the lock file is never removed.
- **M7. A tolerant build can ship a short store.** Exit status 0 no longer means every catalogued skill was carried. A pipeline that must not ship without one uses `--strict` or reads standard error. A skipped skill's link and tree from an earlier build into the same `--out` stay on disk, unindexed.
- **M8. Paths inside a member skill are not rewritten to the member store.** References to reviewed skills are rewritten to `/run/skills/<name>` as in a build; a member skill that refers to its own files by an absolute path must use the member store's path.

- **M9. The store lasts until its slot is wiped.** The member store is a directory per slot outside the slot's filesystem. A wipe of the slot empties it and the runner frees the slot only once it is empty, so the slot's next member starts with no skill of the previous member's ([`stratum-runner`](stratum-runner.md#member-directories-and-a-wipe)). Until the administrator wipes the slot, a member who has left keeps their store on the host.

### What is not built

`check` and `project` do not read the member store (M1), and nothing limits its size (M3). The runner's mount and variable are built and tested but none of this has had a host run: a skill added inside a real workspace being found by `skills_search` there, and surviving a workspace restart, is still to be observed.

## Files

| Path | What |
|---|---|
| `src/build.rs` | The store build; reading, rewriting and addressing one skill (`stage`, `place`), shared with `add`. |
| `src/member.rs` | `add` and `remove`: the member store. |
| `src/layer.rs` | Reading the reviewed and member stores as one list. |
| `src/lock.rs` | The exclusive file lock used by `project` and by `add` and `remove`. |
| `src/serve.rs` | The discovery MCP server. |
| `src/profile.rs` | Profile schema, validation, clash analysis, `profile check`. |
| `src/project.rs` | Plan and apply; the report. |
| `src/edit.rs` | Pure editors for the harness files (JSON and TOML). |
| `src/blocks.rs` | Instruction blocks. |
| `src/ledger.rs` | Ledger format and migration. |
| `src/reach.rs` | Service probes behind `requires`. |
| `testdata/golden/` | Expected output per harness for the golden tests. |
