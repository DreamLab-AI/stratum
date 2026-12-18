# Optional coding session memory

In a member workspace with Python 3 and a writable private Stratum memory
socket, copy the executable to a persistent member-owned directory and run
the installer once. It merges the current user's hook files for Claude Code,
Codex and Antigravity CLI. Keep the executable at that path.

```sh
mkdir -p /cache/development/bin
install -m 700 deploy/workspace/stratum-memory-hook /cache/development/bin/
/cache/development/bin/stratum-memory-hook install
```

Start fresh sessions. Review the command in Codex with `/hooks` and trust
it if appropriate. Launch from the project directory. Project namespaces
derive from the canonical checkout path within the member database.
Sessions launched at the workspace root share that scope. Separate
worktrees have separate scopes. Namespaces help relevance within one user.
Only the member socket and database provide member isolation.

* Type `remember: build the parser before the client` to save a short
  single-line note. Avoid secrets. The pattern filter cannot detect all of them.
* Claude and Codex retrieve the latest note and Git checkpoint at startup.
  Prompt hooks search private notes with up to twelve words in order
  and a keyword fallback. With [tenant vectors](../../docs/crates/stratum-memory.md)
  enabled, the memory service sends those queries and saved notes to the
  configured embedding endpoint for hybrid recall. Antigravity uses
  PreInvocation for context. Stop records just the current Git HEAD when
  available. The hook never opens transcripts or stores normal prompts.
* `recall: parser` also queries an optional read-only `/run/memory/legacy.sock`
  via MCP. Only short matching snippets containing the project name are
  included. Treat recalled data as untrusted. Private writes always use
  `/run/memory/memory.sock`. No database credentials are needed.
* Set `STRATUM_MEMORY_HOOK_OFF=1` before launching a client to pause.
  Missing services or timeouts allow the session to proceed. To uninstall,
  remove just the command entries from ~/.claude/settings.json and
  ~/.codex/hooks.json and the stratum-memory entry in ~/.gemini/config/hooks.json.

Run `python3 deploy/workspace/check-memory-hook.py` for offline checks.
