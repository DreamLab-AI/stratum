# stratum-sessions

The declared tmux tabs of a workspace, and the binary that applies them, `stratum-sessions`. Internal to the node: it is not published to crates.io (`publish = false`). It has no library.

**Status: built; run on a host in part.** The cases marked `tests` in the [contract](../expectations/step-4b-sessions.md) (T1 to T26) pass under `cargo test -p stratum-sessions`, ten of them against a real tmux 3.8 server on a private socket. The host cases (T27 to T31) have been run in part: at `0.1.0-alpha.10` `stratum-sessions apply` and `list` worked on the image's tmux 3.3a and a member declaration added a tab ([record](../evidence/step-4b/alpha10-host-run.md)); T29 (list) passed at `0.1.0-alpha.17`; T30 and T31 are open.

## What it is for

Decision D09 asks for a "declaratively ordered per-tenant tmux session plane" with re-orderable `[[sessions.tabs]]`. Until this crate, the eight default tabs were created by shell in the attach script, in a fixed order, only when the session did not exist. A member could not reorder them or add one that survived a restart.

Now the tabs are a document. The node ships one; a member may keep their own. `stratum-sessions apply` brings the workspace's private tmux server (`/run/tmux/stratum.sock`) to what they say, and the attach script calls it.

It ports the ideas of Agentbox's session plane (desired sessions in TOML, reconciled; `list`, `send`, a picker), not its code. What is left out, and why, is [below](#what-is-left-out).

## The rule that matters

**An apply starts things. It never ends one.** No step of the plan closes a window or replaces a running command, and the tmux driver has no call that could (`kill-*` does not appear; `respawn-pane` is never given `-k`, so tmux itself refuses a pane that is still running). Whatever a declaration says, a member's running work is still running after an apply. What the session shows that the declaration does not is reported as [drift](#drift) and left.

## Commands

| Command | What it does |
|---|---|
| `stratum-sessions check` | Validates the node's and the member's declaration and prints the merged tabs in order. Exits 1 on any error, a refused member declaration included. |
| `stratum-sessions apply [--reorder] [--reopen] [--json]` | Creates the session if there is none, opens every missing tab, and starts again a tab that restarts on exit and has exited. Prints what it did, the session, and the drift. `--reorder` swaps declared tabs into declared order. `--reopen` opens again a tab the member closed. Exits 1 only when a step failed. |
| `stratum-sessions list [--json]` | Every declared tab with its state, then every other window, then the drift. Starts no server. |
| `stratum-sessions send <slug> <text> [--no-enter] [--pause-ms N]` | Pastes the text into the tab's active pane, waits (150 ms by default), and presses Enter. `-` as the text reads it from standard input. Exits 1 when no open tab has the slug or the tab has exited. Text that begins with `-` needs `--` before the slug. |
| `stratum-sessions pick` | Prints a numbered list of the session's windows and, on a terminal, reads a number and selects that window. Without a terminal it prints the list and exits. |

Options for every command, each with an environment variable:

| Option | Variable | Default | Meaning |
|---|---|---|---|
| `--node` | `STRATUM_SESSIONS_NODE` | `/etc/stratum/sessions.toml` | The node's declaration. When no file is there, the default built into the binary is used. |
| `--member` | `STRATUM_SESSIONS_MEMBER` | `/workspace/.stratum-auth/sessions.toml` | The member's declaration. Optional. |
| `--socket` | `STRATUM_TMUX_SOCKET` | `/run/tmux/stratum.sock` | The private tmux server. |
| `--session` | `STRATUM_SESSION` | `main` | The tmux session; `stratum attach <name>` passes its name. |
| `--config` | `STRATUM_TMUX_CONFIG` | `/etc/stratum/tmux.conf` when it exists | Read by tmux only if a call starts the server. |

`apply` sets `STRATUM_TMUX_SOCKET`, `STRATUM_SESSION` and `STRATUM_TAB` in every tab it starts, so `stratum-sessions list` typed in a tab addresses that tab's own server and session.

## The declaration

Both files have the same shape:

```toml
schema = "stratum-sessions/1"

[sessions]
focus = "alpha"

[[sessions.tabs]]
slug = "logs"
name = "Logs"
command = ["tail", "-F", "/workspace/app.log"]
cwd = "/workspace"
env = ["APP_TOKEN"]
on_exit = "restart"
order = 45
enabled = true
```

| Key | Default | Meaning |
|---|---|---|
| `slug` | required | The tab's stable identifier: 1 to 32 of `a-z`, `0-9`, `-`, starting with a letter or digit. |
| `name` | the slug | The window name: 1 to 32 letters, digits, spaces, `.`, `_`, `-`. |
| `command` | the default shell | An argument vector. Absent means `/usr/bin/fish` when installed, else `/bin/bash`. At most 64 arguments and 8,192 bytes. |
| `cwd` | `/workspace` | An absolute path without `#` (tmux expands `#{…}` in a start directory). |
| `env` | none | Names of variables to pass from `apply`'s own environment. Names only. |
| `on_exit` | `leave` | `leave`: the tab closes with its command, and `apply` does not bring it back unless `--reopen`. `restart`: the tab stays, showing what the command last printed, and the next `apply` starts the command again. |
| `order` | 10 × position in the file | 0 to 9,999; lower comes first. |
| `enabled` | `true` | `false` leaves the tab out. |
| `focus` | the first tab | The tab selected when `apply` creates the session. Never applied to a session that exists. |

A file with an unknown key, another schema or more than 65,536 bytes is refused.

### Names of secrets, never values

`env` is a list of names, as in the profile document. `env = ["TOKEN=abc"]`, a table, or anything else that is not a name is refused, and the message names the entry by its number and the part before `=`, never the value. `apply` reads each named variable from its own environment when it starts the tab; one that is unset is left out and noted. The attach script has already loaded the member's secrets file (`/workspace/.stratum-auth/env`) into that environment.

A `command`'s arguments are not secret: they are in the declaration, the process list and `list`.

### How the two files merge

The node's declaration lists whole tabs. A member's declaration may:

- **reorder**: an entry with a node tab's slug and `order`;
- **disable**: an entry with a node tab's slug and `enabled = false`;
- **add**: an entry under a slug and a name the node does not use, with any of the keys above;
- choose `focus`.

Tabs are sorted by `order`. On a tie the node's tab comes first, then the order in the file. A member's added tab without `order` comes after every node tab.

A member's declaration cannot:

- set `name`, `command`, `cwd`, `env` or `on_exit` on a node tab. To run something else there, disable the tab and add one under another slug;
- take a node tab's name, or use one slug twice;
- disable every tab, or leave more than 32 enabled;
- name the socket, the session or the tmux configuration: those are not in the file.

This keeps the node's tabs as the node declared them. It does not confine the member, who owns the tmux server and can run anything in it.

**A refused member declaration does not stop an attach.** `apply` uses the node's default alone, exits 0, and carries the reason in its report; `list` shows it too, and `check` exits 1. The member can always get back in to fix the file.

Example: put `alpha` first, drop the federation monitor, add a log tab.

```toml
schema = "stratum-sessions/1"

[[sessions.tabs]]
slug = "alpha"
order = 1

[[sessions.tabs]]
slug = "federation"
enabled = false

[[sessions.tabs]]
slug = "logs"
command = ["tail", "-F", "/workspace/app.log"]
on_exit = "restart"
```

Then `stratum-sessions check`, and `stratum-sessions apply --reorder` to see it now.

### Where the member's file lives

In the member's credential directory, beside the harness logins and the decline recorder's spool. On a node that sets `--workspace-auth-root` ([`stratum-runner`](stratum-runner.md)) that directory is outside the slot, so a job granted the slot cannot write a declaration whose tabs would start in the member's interactive workspace. On a node without it, a job can. The file is removed when the slot is wiped for another member.

## What apply does

1. Takes a lock beside the socket (`<socket>.apply.lock`), so two attaches that arrive together do not both create every tab.
2. Reads the session. With none, it creates the session with the first tab and opens the rest at consecutive indexes, then selects the focus tab.
3. With a session, for each declared tab in order:

| The tab is | `apply` |
|---|---|
| running | does nothing, whatever changed in the declaration |
| exited, `on_exit = "restart"` | starts the declared command again in the same pane |
| never created in this session | opens it at its declared position if that index is free, else after the last window |
| created, then closed, `on_exit = "leave"` | leaves it closed; `--reopen` opens it |
| missing, `on_exit = "restart"` | opens it |

4. Records which slugs it has created, in the session option `@stratum-seeded`, so that a closed tab is told from one never created.
5. With `--reorder`, swaps declared tabs among the indexes they already hold, then selects the member's current window again. A disabled tab and a window the member opened by hand keep their index.

Each tab is marked with window options: `@stratum-owned 1` (as the older seeding did), `@stratum-slug` and `@stratum-fp`, a digest of what the tab runs. A tab is found by its slug option, never by its name, so renaming a window does not lose it. A tab the member split counts as running while any pane is; extra panes are the member's and are never restarted.

There is no supervisor in a workspace. `restart` means "at the next apply": on the next attach that finds no session, or when the member runs `stratum-sessions apply`.

### Drift

Reported by `apply` and `list`, never fixed without being asked:

| Kind | Meaning | To resolve |
|---|---|---|
| `changed` | The declaration changed after the tab's running command started. | Close the tab, then `apply --reopen`. |
| `renamed` | The window's name is not the declared name. | Rename it, or leave it. |
| `closed` | A `leave` tab was created and has closed. | `apply --reopen`. |
| `undeclared` | A tab `apply` once made is now disabled or no longer declared, and still open. | Close it, or leave it. |
| `duplicate` | A second window carries a tab's slug. | The lower window is the tab. |
| `order` | Declared tabs are open in another order. | `apply --reorder`. |

## How tmux is driven

Only through the `tmux` command line, with an argument vector for every call, `-S <socket>` on every call, and `TMUX` and `TMUX_PANE` removed from the child's environment, so no call can land on another tmux server.

Three things in tmux's handling of arguments needed care, each measured on tmux 3.8 and covered by a test against a real server (T20, T21):

- **A trailing `;`.** tmux reads an argument that ends in `;` as a command separator, so `send-keys -l -- 'ls;'` types `ls`. Every argument is passed with a trailing `;` written as `\;`, which tmux reads back as a literal `;`.
- **A trailing backslash and `;`.** tmux 3.8 drops two backslashes there, and other versions differ. `check` refuses a command argument that ends that way and says to put a space or a newline after the `;`; a variable whose value ends that way is not passed, with a note.
- **A command of one argument.** tmux gives it to `sh -c`, which would parse it. A one-argument command is passed as a fixed `sh` script that `exec`s its own `$0`, so the argument is a program name and nothing else.

`send` does not pass text through tmux's argument parser at all. The text goes to `load-buffer` on standard input, into a buffer of its own name (not the member's clipboard), and is pasted with `-r` (a newline stays a newline) and `-p` (a program that asked for bracketed paste gets one paste). Enter is a separate, fixed call.

`pick` selects a window with `select-window`, which every client attached to that session sees, as with the prefix key and the window's number.

## The default and the attach script

`deploy/workspace/sessions.toml` is the node's default: the same eight tabs, names, indexes, working directory and focus as the imperative seeding it replaces ([workspace defaults](../guides/workspace-defaults.md#2-default-8-tab-tmux-layout)). It is installed at `/etc/stratum/sessions.toml` and built into the binary.

Two differences from the old seeding, both in what a tab's command line is, not in what runs:

- The old commands ended in `|| exec <shell>`. After `exec`, and after a loop that never ends, that branch could not run; it is not carried over.
- The `Sessions` tab's status line (memory and egress sockets) is evaluated on every refresh, where the old one was evaluated once when the tab started.

`/usr/local/bin/stratum-workspace-attach` calls `stratum-sessions apply` when the session does not exist. When the binary is absent (an older image, or the slim `deploy/Dockerfile.workspace`, which carries no Stratum binary), or an apply leaves no session, the script seeds the same eight tabs as before. The output of the apply is in `/tmp/stratum-sessions-apply.log`.

The images that carry the binary: `deploy/Dockerfile.workspace.workhorse` (`stratum-skills bundle --binary <stratum-sessions> --etc deploy/workspace/sessions.toml`) and `deploy/Dockerfile.workspace.harnesses` (`deploy/workspace-bundle.sh <ctx> - -` builds `stratum-sessions` in the image from source, with cargo-auditable and the deployment lock; a path in the third argument stages a prebuilt one). Neither has been built with it.

## What is left out

Against Agentbox's session plane:

| Agentbox has | Here | Why |
|---|---|---|
| A reconciling daemon with a restart budget | none | Nothing supervises processes in a workspace, and without a loop nothing can spin. |
| A control socket with peer authorisation | none | One member, one user: whoever reaches a socket in the workspace can already run tmux. |
| One tmux session per agent, and a picker that moves a client between them | tabs are windows of one session | That is the layout D09 and the workspace defaults describe. `pick` selects a window, so there is no client to move and no other client to take over. |
| Git worktrees, harness launch flags, model pins | none | A tab is a command. How a harness starts is the profile's and the member's business. |
| Blocker detection from pane content | none | Nothing here reads a pane. |

## Layout

| File | Holds |
|---|---|
| `src/declare.rs` | The schema, validation and the merge rule. |
| `src/plan.rs` | The steps an apply takes, the drift, and the swaps of a reorder: pure functions of the declaration and the observed session. |
| `src/tmux.rs` | The tmux driver: argument escaping, the listing parser, and every tmux call. |
| `src/pick.rs` | The numbered list and its prompt. |
| `src/main.rs` | The command line, loading, `apply`, `list`, `send`. |
| `tests/tmux.rs` | The cases that need a real tmux server, each on its own socket in a temporary directory. |
