# Step 4b slice 3 expectations: declared workspace tabs

Source decision: D09 in [ADR](../design/ADR.md) (the "declaratively ordered per-tenant tmux session plane"), beside D15. Roadmap: [Step 4b](../design/roadmap.md). The profile slice's contract listed this as [left out](step-4b-profile.md#what-this-slice-delivers-and-what-it-leaves-out); this is that slice.

## Status of this contract

Revision 1 (8 December 2026), written with the build of `stratum-sessions`. Cases marked **tests** are checked by `cargo test -p stratum-sessions`. T16 to T21 and T23 to T25 run against a real tmux server on a private socket and say `skipped` on standard error on a machine without tmux; they have been run on tmux 3.8 only. Cases marked **host** need a workspace on a node. Some were run at alpha.10 and alpha.17 ([alpha.10](../evidence/step-4b/alpha10-host-run.md), [alpha.17](../evidence/step-4b/alpha17-host-run.md)), and T30 and T31 at alpha.20 ([record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance)); the rest are marked in the table.

## What this slice delivers, and what it leaves out

The tabs a workspace opens are declared in a file, not scripted. The node ships a default; a member keeps a file of their own that reorders, disables and adds tabs. One binary, `stratum-sessions`, reconciles the workspace's private tmux server to the two, and the attach script calls it. An apply starts what is missing and never ends anything.

Left out, with the reason:

| Left out | Why |
|---|---|
| A daemon that watches tabs and restarts them | Nothing in a workspace supervises processes. `on_exit = "restart"` means "start it again at the next apply". |
| A control socket with peer authorisation | A workspace has one member and one user (65532). Whoever can reach a socket there can already run tmux. |
| Per-tab git worktrees, harness launch flags and model pins | They belong to how a harness is started, which the profile and the member decide. A tab is a command. |
| Detecting a harness blocked on a sign-in | It reads pane content; nothing here does. |
| Tabs declared in the profile document | The profile is projected into harness files under a ledger; tabs are tmux state with a different lifetime, and the slim image has tabs and no profile. The two files sit side by side in `/etc/stratum`. |
| Admin-scoped operations views, a `Notes` tab | D09 names them; no default tab is added in this slice. A node or a member can declare one. |

## Terms

- **Declaration**: a TOML document, schema `stratum-sessions/1`, with tabs under `[[sessions.tabs]]`.
- **Node declaration**: `/etc/stratum/sessions.toml` in the image; the same text is built into the binary and used when the file is absent.
- **Member declaration**: `/workspace/.stratum-auth/sessions.toml`, optional, in the member's credential directory.
- **Tab**: a declared tmux window, known by its **slug**, which `apply` writes on the window as `@stratum-slug`.
- **Drift**: a difference between the session and the declaration that `apply` reports and does not fix.

## Declaration and merge

| # | Expectation | Checked by |
|---|---|---|
| T1 | The node's default declares the documented eight tabs in order (`System`, `Sessions`, `Activity`, `Federation`, `alpha`, `beta`, `gamma`, `delta`), each in `/workspace`, with `alpha` focused and the four work tabs running the default shell. | tests |
| T2 | A tab's name defaults to its slug, its directory to `/workspace`, its exit rule to `leave`, and its order to 10 times its position in its file. | tests |
| T3 | A member's declaration may set `order` and `enabled` on a node tab, add tabs under new slugs, and choose `focus`. Tabs sort by order; on a tie the node's tab comes first, then file order. An added tab without `order` comes after every node tab. | tests |
| T4 | A member's declaration cannot set `name`, `command`, `cwd`, `env` or `on_exit` on a node tab, take a node tab's name, repeat a slug, disable every tab, or leave more than 32 tabs enabled. Each is an error that names the tab and the key. | tests |
| T5 | `env` is a list of variable names. A `NAME=value` entry, a table, or anything that is not a name is refused, and the message never repeats what was written after the name. | tests |
| T6 | An unknown key, another schema, a malformed slug, name, directory, command, exit rule, order or focus, and a file over 65,536 bytes are each refused with a message that says what is wrong. An invalid node declaration is an error. | tests |
| T7 | Disabling the tab that `focus` names is not an error: the first tab is focused and a note says so. | tests |

## Plan

| # | Expectation | Checked by |
|---|---|---|
| T8 | With no session, the plan creates the session and every tab in declared order. | tests |
| T9 | Against a session that matches, the plan has no step, there is no drift and nothing to reorder. | tests |
| T10 | A tab with a running command yields no step when its declaration changes, is disabled or is removed. The change is reported as drift. | tests |
| T11 | A tab that restarts on exit and has exited is started again in its own pane. A tab that closes with its command and was closed is left closed, unless `--reopen`. A tab the member split counts as running while any pane is. | tests |
| T12 | A missing tab is opened at its declared position when that index is free, and otherwise after the last window. No window is moved aside. | tests |
| T13 | Declared tabs open in another order are reported. `--reorder` swaps declared tabs among the indexes they already hold; no other window is named in a swap. | tests |
| T14 | A renamed tab and a second window carrying a tab's slug are reported and left. A window name is shown with control characters replaced. | tests |

## tmux

| # | Expectation | Checked by |
|---|---|---|
| T15 | An argument that ends in `;` is passed to tmux as `\;`, so it cannot become a command separator; only the driver's own chaining adds one. A command of one argument is never passed to tmux alone, because tmux would give it to a shell. | tests |
| T16 | On a real tmux server the default declaration gives windows 0 to 7 with the documented names, each marked `@stratum-owned` and with its slug, and `alpha` current. A second apply does nothing: the same windows, panes and process identifiers. | tests |
| T17 | An apply with `--reopen --reorder`, after every command changed, one tab was removed and one was reordered, ends and restarts nothing: the same windows, panes and process identifiers. | tests |
| T18 | On a real server an exited restart tab runs again after an apply; a closed tab does not, until `--reopen`. | tests |
| T19 | A member's added tab is created after the last window. `--reorder` puts declared tabs in declared order while a disabled tab and a window the member opened by hand keep their index, every process is still running, and the member's current window is still current. | tests |
| T20 | `send` delivers text byte for byte: shell syntax, tmux formats, `;` anywhere including last, several lines from standard input, and text left unsubmitted with `--no-enter`. Nothing in the text is run by `send`. An unknown slug and an exited tab each exit 1 with the reason. | tests |
| T21 | A declared command's arguments reach the program as written, including `;`, a lone `;`, `#{…}`, `$(…)` and backticks. A one-argument command is run as a program name, not as a script. A named variable's value reaches the tab and appears in no report; an unset one is noted. | tests |
| T22 | `pick` selects only a number in its list, and shows names with control characters replaced. | tests |
| T23 | A refused member declaration does not stop an apply: the node's default is applied, the apply exits 0 and the report carries the reason. `check` exits 1. Neither prints a literal value. | tests |
| T24 | Applies started together create each tab once. A second session name gets its own tabs and leaves the first untouched. | tests |
| T25 | `list`, `pick` and `send` start no server. Without a terminal `pick` prints the list and selects nothing. | tests |
| T26 | The driver can issue only tmux commands that end nothing (no `kill-*`, no `-k`), and no other module starts a process. | tests |

## Host

| # | Expectation | Checked by |
|---|---|---|
| T27 | In a real workspace on an image that carries the binary, the first `stratum attach` shows the eight tabs with `alpha` current, and every tab has the proxy variables, the memory socket variable and the secrets file's names. Detaching and attaching again changes nothing. | host: passed except the secrets names, [record](../evidence/step-4b/alpha10-host-run.md) |
| T28 | A member declaration written in the workspace takes effect at the first attach after the worker restarts, takes effect at once with `stratum-sessions apply` and `apply --reorder`, and is still there after the worker restarts. | host: passed, [record](../evidence/step-4b/alpha10-host-run.md) |
| T29 | T16 to T21 hold on the tmux the image ships (Debian bookworm, 3.3a). | host: `stratum-sessions list` on 3.3a at alpha.17; T16 to T21 not run on the image, [record](../evidence/step-4b/alpha17-host-run.md) |
| T30 | On an image without the binary, an attach still seeds the eight tabs. | host: passed at alpha.20, with a control on the unchanged image, [record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance) |
| T31 | On a node that sets `--workspace-auth-root`, a job granted the slot can neither read nor write the member declaration. | host: passed at alpha.20 (the job read the slot file and could not read or write the declaration), [record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance) |

What `stratum-sessions` does not do, stated so that nobody relies on it:

- **It is not a boundary against the member.** The member runs as the user that owns the tmux server and can open, close and rename any window, edit the options `apply` reads, and run any command. The merge rule keeps the node's tabs as the node declared them; it does not confine anyone.
- **A node without `--workspace-auth-root`.** There the member declaration lies inside the slot, so a job granted that slot can write one, and its tabs start at the member's next first attach.
- **A command's arguments are not secret.** They are in the declaration, in the process list and in `list`. Secrets go in `env`, by name.
- **A variable's value passes through tmux's command line** when a tab starts, where the workspace's own processes can see it for that moment.
- **A tab is not restarted while the member is away.** There is no supervisor; see the table above.
