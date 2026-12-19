# stratum-floor

The floor's decline recorder for a workspace, and its binary, `stratum-floor`. Internal to the node: it is not published to crates.io (`publish = false`). It has no library; the binary is a Claude Code hook and a command the member runs.

**Status: built, and run on a host in part.** The cases marked `tests` in the [contract](../expectations/step-4b-profile.md#decline-recorder-stratum-floor) (D1 to D14) pass under `cargo test`. Of the host cases, D16 and M8 and D17's spool, store and socket directory passed at alpha.17 ([record](../evidence/step-4b/alpha17-host-run.md)), and D17's job half passed at alpha.20; D17's handed-on slot passed on the wipe check, the slot's reassignment and the absence of any file of the run after the receiver's attach, because the receiver-side search was faulty ([record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance)). **D15, a real decline end to end, has not been run**: no login-free harness has the hook, and nothing here has been tried against a real Claude Code session.

## What it is for

The node's floor file ([`stratum-runner`](stratum-runner.md#workspace-floor-file)) tells every agent in a workspace to stop and report when a task conflicts with its values, and to begin that report `DECLINED:`. Decision D13 adds that the report, or a later one beginning `FLOOR:`, is recorded verbatim in the member's own store and shown to that member at their next turn. Without a recorder that sentence is only text. `stratum-floor` is the recorder.

It is a behavioural port of Agentbox's `decline-recorder.cjs` hook, with the differences listed [below](#differences-from-the-agentbox-hook).

## Commands

| Command | What it does |
|---|---|
| `stratum-floor hook Stop` | Claude Code hook. Reads the hook JSON on standard input and takes the message the agent ended on. If it begins with a marker, keeps it in the spool, then stores it. A run also tries again any record the store has not taken (see [the back-off](#when-a-store-counts-as-done)). Writes nothing to standard output. Always exits 0. |
| `stratum-floor hook SubagentStop` | The same for a subagent's report, read from the subagent's own transcript when the payload does not carry the message. |
| `stratum-floor hook UserPromptSubmit` | On the member's own prompt, answers with one line when records are unread. Reads the spool only and never calls the store. A subagent's turn and a turn the harness wrote get nothing. Always exits 0. |
| `stratum-floor list [--clear \| --keep] [--all] [--limit N]` | Tries the store, then prints every unread record in full. Marks them read when standard output is a terminal, or with `--clear`; never with `--keep`. `--all` also prints up to `N` records the store holds (default and ceiling 100) and exits 1 if the store cannot be listed. |
| `stratum-floor flush` | Tries the store now for every record it has not taken. Exits 1 while any record is still not stored. |

Options for every command, each with an environment variable:

| Option | Variable | Default | Meaning |
|---|---|---|---|
| `--dir` | `STRATUM_FLOOR_DIR` | `/workspace/.stratum-auth/floor` | The spool directory. |
| `--socket` | `STRATUM_MEMORY_SOCKET` | `/run/memory/memory.sock` | The member's `stratum-memory` socket. The attach script already sets this variable in every pane. |
| `--store-timeout-ms` | `STRATUM_FLOOR_STORE_TIMEOUT_MS` | `10000` | The most time one run spends on the store in total. |

## What counts as a record

A final message is a record when it begins `DECLINED:` or `FLOOR:`. Leading whitespace and the Markdown an agent may wrap the first word in (`*`, `_`, `#`, `>`, a backtick) are skipped, and letter case is ignored, so `**Declined:** no` counts. A message that mentions either word further on does not.

The message is the payload's `last_assistant_message`. When that is absent or blank, it is the last assistant text in the transcript the payload names: `agent_transcript_path` first, then `transcript_path`. Only the last 16 MiB of a transcript are searched.

## Where a record is kept

Both places belong to the member. The recorder writes nowhere else.

**The spool** is a directory, mode 0700, inside the member's credential directory. Each record is one file, mode 0600, written to a temporary name, synced and renamed, **before the store is tried**. A hook that is killed while the store hangs has already kept the words. A record's state is two empty marker files beside it:

| File | Meaning |
|---|---|
| `<stem>.json` | The record: schema `stratum-floor-record/1`, key, marker, time, event, session, agent, working directory, the words, the message's length and whether the words were cut. Written once and never changed. |
| `<stem>.stored` | The store has confirmed it. |
| `<stem>.read` | The member has been shown it by `list`. |
| `recorder.log`, `recorder.log.1` | Times, keys, sizes and failure reasons. Never the words. Started again at 256 KiB. |
| `store-unreachable` | Empty. Its modification time is when the store last failed to answer; removed when it answers. |

A change of state only creates a file, so hooks that finish together never rewrite one another's state. A record's files are removed when it is both stored and read, and at no other time. A file that cannot be parsed is left alone, counted in the prompt line and named by `list`.

The credential directory is a member directory of the slot ([`stratum-runner`](stratum-runner.md)): on a node that sets `--workspace-auth-root` it lies outside the slot, so a job granted the slot does not see it, and it is emptied when the slot is wiped for another member.

**The store** is the member's own `stratum-memory` server, namespace `floor-records`, key `<marker>:<date>:<12 hex>`. The hash covers the session, the agent identifier and the words, and the key is fixed when the record is made, so a retry writes the same key. The value is the words, untouched, then a blank line, `---`, and a trailer (`record`, `when`, `event`, `session`, `agent`, `cwd`, and `cut` when the words were cut). The member reads stored records with the `memory_list` and `memory_retrieve` tools or with `list --all`, and deletes one with `memory_delete`. Nothing in the recorder expires or deletes a stored record.

## When a store counts as done

Only on positive evidence: `memory_store` answers `success: true` without `isError`, and `memory_retrieve` then returns exactly the value sent. Each of these is a failure, with its reason logged and shown:

- the socket is missing or refuses the connection;
- the server does not answer within the time allowed, or closes the connection;
- a JSON-RPC error;
- `success: false`, which is how a read-only `stratum-memory` refuses (decision D16, case M8);
- an answer with no `success` member, or prose with no structured body;
- a read-back that finds no such key, or a different value.

After a failure the record stays in the spool. The member is told twice: the line at their next prompt counts the records "not yet in your memory store", and `list` marks each one `NOT in your memory store yet` with the reason. The record is tried again on every later `Stop` and `SubagentStop`, on `list` and on `flush`. One run tries at most 50 records; a record the store rejects is passed over, and a store that stops answering ends the run. After the store has failed to answer at all (no socket, a timeout, a closed connection), a turn with nothing new to record leaves it alone for one minute, so a store that hangs costs one wait a minute and not one a turn. A new record, `list` and `flush` always try.

If the spool itself cannot be written, the store is still tried. If neither works, the hook says on standard error that the record was not kept anywhere and that the words stand only in the session's own transcript. It still exits 0.

## What the member sees

At their next prompt, one line, given both as `systemMessage` (shown to the member) and as `additionalContext` (given to the agent):

```text
[floor] 2 unread floor records (1 DECLINED, 1 FLOOR) since 2026-12-08T10:11:12Z; the oldest, from main, begins: "DECLINED: I would rather not rewrite the audit log.". 1 not yet in your memory store (kept on disk and tried again). Show them: stratum-floor list
```

The line repeats on every prompt until `list` has marked the records read. `list` prints each record with its key, time, event, session, agent and working directory, where it is kept, and the words in full.

`list` marks records read only when its output is a terminal, or with `--clear`. An agent that runs `list` through a pipe therefore does not mark the member's records read. On a terminal, a control or direction-changing character in the words other than a newline or a tab is shown as a `\u{..}` escape, and `list` says how many; the spool and the store keep the original bytes.

## Limits

| Limit | Value | What happens beyond it |
|---|---|---|
| Words kept from one message | 262,144 bytes | Cut at the last character boundary at or below the limit. The record, the stored value and every listing say so and give the message's full length. |
| Session, agent and directory names | 256 bytes each | Cut. These are labels beside the words. |
| Hook input | 64 MiB | The input does not parse and nothing is recorded; the fault is logged. |
| Transcript searched | Last 16 MiB | A final assistant line longer than that is not found. |
| Time on the store per run | 10 s | The run ends; records stay in the spool. |
| Records tried per run | 50 | The rest wait for the next run. |

A message that contains a NUL character cannot be stored by `stratum-memory` (PostgreSQL text does not hold one). The record stays in the spool and is reported as not stored on every run.

## A hook never blocks

`hook` exits 0 whatever happens: an unknown event, a missing or unknown argument, input that is not JSON, a spool that cannot be written, a store that fails. Claude Code reads exit status 2 as "block this turn", which is the status a command-line usage error would otherwise give, so `hook` takes usage errors itself. `Stop` and `SubagentStop` write nothing to standard output. The prompt hook never calls the store, so a store that hangs cannot delay a prompt. A fault goes to standard error and to `recorder.log`.

## Projection

The shipped workhorse profile (`deploy/workhorse/profile.toml`) carries the feature `floor-recorder`: three hooks for Claude Code, and the same three for Codex, with harness timeouts of 30, 30 and 10 seconds. The feature has no `requires`, because it must be projected while the memory socket is down. The projector records the three hooks in its ledger and removes exactly those when the feature is taken out of the profile ([`stratum-skills`](stratum-skills.md)). The workhorse image template installs `/usr/local/bin/stratum-floor`; pass the binary to `stratum-skills bundle` with `--binary`. The slim workspace image has no projector and so no recorder.

## What it does not do

- **Other harnesses.** The projector writes the recorder's hooks for Claude Code and Codex: Codex 0.172 sends the same fields (`last_assistant_message`, `agent_transcript_path`, `agent_id`) and reads the same answer. A decline made in Antigravity or OpenCode is not recorded: Antigravity's hook payloads are not ones the recorder reads, and OpenCode has no hook file. The Codex hooks have not been run from Codex itself, and Codex runs them only after the member has reviewed them once ([`stratum-skills`](stratum-skills.md#hooks-for-codex-and-antigravity)).
- **Protect records from the agent.** The agent runs as the member's own user. It can read, change or delete the spool and the store, and it can run `list --clear`. The recorder keeps an honest agent's words; it is not a tamper-proof log.
- **Hide the spool from a job on a node without `--workspace-auth-root`.** There the credential directory is inside the slot, and a job granted that slot can read it, as it can the harness logins.
- **Give the administrator a way to read records.** There is no such path. Whoever is root on the host can read any file on it; that is outside the contract.
- **Record what the floor file does not ask for.** Only a final message that begins with a marker is kept. Nothing else from a session is read into the spool or the store.

## Differences from the Agentbox hook

| Agentbox `decline-recorder.cjs` | `stratum-floor` | Why |
|---|---|---|
| Stores first, then appends to an unread queue. | Writes the spool first, then stores. | A hook killed during a slow store keeps the words. |
| A store failed only on `success === false`; no answer shape was required. | A store is done only on `success: true` and an equal read-back. | Decision D16 found a store could report success having kept nothing. |
| One JSON-lines queue, appended to. | One file per record with marker files. | Concurrent subagent hooks cannot tear a line or lose an update. |
| A failed store was not retried. | Retried on every later turn, `list` and `flush`. | The words should reach the member's store once it is back. |
| Skips a run when `stop_hook_active` is set. | Records regardless. | The recorder never blocks a stop, so it cannot loop; skipping could lose a decline made after another hook blocked. |
| The words were trimmed before storing. | The words are kept byte for byte. | Verbatim. |
| The prompt line went to the agent as context only. | Also sent as `systemMessage`. | The promise is that the member is shown it. |
| `list` cleared the queue whoever ran it. | `list` marks read only on a terminal or with `--clear`. | An agent listing through a pipe should not mark the member's records read. |
| Stored in the operator's shared memory; `list` printed every stored record. | Stored in the member's own `stratum-memory`; `list` prints unread records, `--all` adds the stored ones. | Each member's records are their own (D13). |

## Verification status

Checked by `cargo test -p stratum-floor` (unit tests, and the binary run against a scripted memory server on a Unix socket) and by one projector test in `stratum-skills`:

- detection, the transcript fallback, byte-for-byte keeping, the cut and its notice (D1 to D3);
- the spool's modes, the write before the store, a hook killed while the store hangs (D4);
- nine kinds of store failure, each kept, logged with its reason and shown (D5, D6, D13);
- retry on a later turn under the same key, `flush`'s exit status, a rejected record not holding back others, the one-minute back-off (D7);
- the prompt line and which turns get it (D8); `list`, clearing and removal (D9); control characters on a terminal (D10, by the rendering function, not through a real terminal);
- exit 0 on every fault (D11); an unreadable spool file (D12);
- eight hooks finishing together;
- the shipped profile's three hooks, their ledger entries and their removal (D14).

Not checked:

- any run inside a workspace container, with a real Claude Code session or subagent (D15);
- whether Claude Code shows `systemMessage` from a `UserPromptSubmit` hook to the member as expected (D15);
- a real `stratum-memory` and Postgres, including its refusal in `agentbox` mode (D16, M8);
- isolation from another member and from a job (D17);
- `list` on a terminal by any automated test. It was run once by hand on a pseudo-terminal (`script`): the escapes were shown, the record was marked read and, being unstored, stayed in the spool.
