---
name: agentic-jujutsu
description: "Restructures a branch's commit history with the Jujutsu CLI (`jj`), colocated with a Git repo: split, squash, reorder and rewrite commits, and recover from a bad rebase through its operation log. Use when someone asks for jj or wants a messy commit history tidied before review. Not for undoing a single file edit or a plain git commit or push, nor for PRs, CI or releases (github-release-management)."
---

# Jujutsu (`jj`) for agents

Check `jj --version` and `git --version` in the member workspace. Use a dedicated checkout with its own working copy and an authorised writable Git directory. Inspect `git status --short` before initialisation. Leave shared or dirty operator checkouts alone. Keep linked worktrees inside a permitted project mount and ensure their Git metadata is also reachable.

## Why an agent would use it

- The working copy is always a commit; there is no staging area and no "dirty tree" state to lose.
- Every command is recorded in an operation log, so `jj undo` reverses a mistaken rebase, squash or abandon.
- Rebasing a commit rewrites its descendants automatically; conflicts are stored in commits and resolved later, not blocking.
- Change IDs stay stable while commit hashes change, so a rewritten commit is still the same change.

## Set up (colocated with Git)

```bash
cd <repo>
jj git init --colocate     # adds .jj/ beside .git/; Git commands keep working
jj status
```
In a colocated repo `.jj/` is ignored by Git. Plain `git` still works, but after a Git command run `jj status` to re-import.

## Commands an agent needs

| Task | Command |
|---|---|
| Working-copy changes | `jj status`, `jj diff` |
| History | `jj log`, `jj log -r 'mine() & ~empty()'`, `jj show <rev>` |
| Describe current change | `jj describe -m "message"` |
| Start the next change | `jj new` (or `jj new <rev>` to branch from one) |
| Fold into parent | `jj squash` (or `jj squash --from X --into Y`) |
| Split a change | `jj split <paths>` (non-interactive: name the paths; the diff editor is interactive) |
| Reorder or move | `jj rebase -r <rev> -d <dest>`, `-s` for a subtree, `-b` for a branch |
| Abandon | `jj abandon <rev>` |
| Undo and inspect | `jj undo`, `jj op log`, `jj op restore <op-id>` |
| Bookmarks (Git branches) | `jj bookmark create <name> -r <rev>`, `jj bookmark set <name> -r <rev>`, `jj bookmark list` |
| Git remotes | `jj git fetch`, `jj git push --bookmark <name>` |
| Resolve conflicts | `jj resolve --list`, edit the markers, then `jj squash` or `jj describe` |

Run `jj <cmd> --help` for the installed version's exact flags; jj is pre-1.0 and has renamed commands (for example branches became bookmarks).

Avoid interactive commands: `jj split` and `jj squash -i` without paths open a diff editor, and `jj describe` without `-m` opens `$EDITOR`. Always pass `-m` and paths.

## Typical agent loop

```bash
jj git init --colocate          # once
jj describe -m "feat: add parser"   # name what you are about to do
# ...edit files; they are already part of the working-copy commit...
jj new -m "test: parser cases"      # finish that change, start the next
jj log -r '::@' --limit 5
jj bookmark create feat/parser -r @-
jj diff -r @-
jj bookmark list
```

Verify the bookmark points at the intended change. Remote operations need an approved destination, credentials and permission to publish. Keep credentials outside repository configuration. A local bookmark is sufficient for review.

## Recovery

Inspect `jj op log` and `jj op show <id>`. For a mistaken local operation use `jj undo` only after checking which change it would reverse. A whole-operation restore can affect unrelated changes. Never rewrite published history or override immutable revisions. Compare the repaired diff and the Git status before handing off. If you created a temporary worktree, preserve required commits and evidence before removing it using the repository procedure.
