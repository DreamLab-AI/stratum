# D32 · Optional hook modules for workspaces

[Decision register](ADR.md) · [Agent runtime](agent-runtime.md) · [Skills crate page](../crates/stratum-skills.md) · [Extensions](extensions.md)

Proposed 20 December 2026. Extends [D15](ADR.md) and answers the first item it leaves open, harness plugins. Builds on the D09 opt-in, fail-open decision service and the [D20](extensions.md) extension boundary. Nothing here is built.

**Owner decision, 2 January 2027:** accepted. Nothing here is built yet.

## Context

An earlier container design installed harness plugins and command hooks on every boot. Two of them changed how a long session behaved:

- a **compaction judge**, which at compaction asked a typed-decision service whether each tool call and its result was worth keeping, reduced what it let go to a short note instead of deleting it, and saved the full output inside the workspace;
- **checkpoint advisories**, which used the same service to add one advisory line to the agent's context when a turn claimed to be done with no verifying run, when the same failure recurred, or when a prompt needed a plan.

Both are Claude Code function-hook plugins: code the harness loads in-process, switched on by an environment variable in its settings and given options at install time. The D15 profile projects command hooks and settings keys for Claude Code, Codex and Antigravity, and keeps an ownership ledger of what it wrote. It has no notion of a plugin, of plugin options, of a service that judges session content, or of which sessions must never reach one. An operator who wants these features today installs them by hand inside a running workspace, where they are lost at the next image rebuild and invisible to the projection report.

## Decision

### 1. A hook module is a profile feature, off by default

A **hook module** is a D15 feature that declares one harness plugin, its options and the services it needs. Stratum's shipped profiles declare none. An operator adds one in a node include file, the way node-specific MCP servers are added today. No member action, image default or service discovery turns a module on.

```toml
[[feature]]
name = "compaction-judge"
requires = ["sidecar:decisions:8097"]

[feature.plugin]
harness = "claude"
id = "compaction-judge@node"          # <plugin>@<marketplace>
sends = "session"                     # "none" | "session": does it send session content to a service?
fail_open = true                      # required; see 5

[feature.plugin.options]
api = "http://decisions:8097/v1/decide"
compact_at_percent = 60
```

The plugin tree comes from the image, never from the network at attach. The workspace build stages it from the content-addressed store under one read-only directory marketplace and records its digest beside the other staged files, so the offline probe fails on a missing or altered plugin. The projector writes the harness settings that register that marketplace and enable the plugin, and writes the options to whichever slot the harness reads them from. If the harness reads options only from its own install step, the build performs that install into a read-only plugin store in the image and the projector points the harness at it. Either way, the options come from the profile and a changed option is a changed projection.

### 2. The projector owns the shared switch

The function-hook switch is one environment variable that every plugin module needs. It is not claimed by any feature. The projector writes it while at least one plugin module is projected and removes it, through the ledger, when the last one goes. This avoids a `[[resolve]]` entry for a key no operator should have to arbitrate. A plugin module whose `requires` are not met is left out whole, with the reason in the report, as for any other feature.

### 3. A generic decision-service socket

A module that consults a service reaches it the way every other tier 3 service is reached: a Unix socket on the host, relayed into the workspace and named in `requires`. Stratum does not choose the service. It need only speak the typed-decision wire that D09's optional picker already uses.

- **Locality is declared by the operator, never inferred.** The node policy names each decision service and states whether it is local (the engine runs on this node and sends nothing out) or remote. The projector passes that declaration to every module that consults the service as a boolean option. A host name, an address or a model name in a health answer never makes a service local.
- **Credentials stay outside the workspace.** The service or a broker in front of it holds any vendor key and discards whatever authorisation a caller sends. A module that refuses to run without a key variable present gets a fixed, documented placeholder, which is not a secret. A real key never appears in a profile.
- **A change from local to remote does not take effect live.** Consumers were told "local" at attach. A service whose declaration changes from local to remote must refuse requests until the workspace attaches again. This is the D09 `backend_locality_changed` rule, applied to every module.

### 4. The taint fence is mandatory

Some tools touch data that must never reach a remote judge, such as private mail. The node policy holds one **taint fence**: a list of tool-name prefixes and a list of skill names. The projector passes the fence to every module, so it is defined once.

- A session that has ever called a fenced tool or loaded a fenced skill is **tainted**. The taint is sticky: it survives resume and compaction, and holds for the main loop and every subagent.
- A tainted session sends nothing to a service not declared local. The module falls back to its local behaviour (the harness's own compaction, no advisory) and writes no decision log for that session.
- The projector refuses a module with `sends = "session"` unless its plugin declares that it honours the fence, and refuses a node policy whose fence is empty unless the operator states `none = true`. The check happens at projection, not when a session is already running.

### 5. Every module fails open

A timeout, a refusal, a rate limit, an outage or a missing key means the module does nothing: no injection, no block, no error in the conversation. The harness's own behaviour applies. Timeouts stay inside the harness's hook budget. `fail_open = true` is required, and the module's contract cases must exercise it.

### 6. Command hooks stay as they are

Command hooks for Claude Code, Codex and Antigravity are already projected under D15. A command hook that sends session content to a decision service follows 3 to 5 in the same way: it declares `sends = "session"` on its feature and reads the fence and the locality declaration from its environment. Plugins are Claude Code only until another harness offers in-process hooks.

## Examples

| Module | What it does | Sends | Local fallback |
|---|---|---|---|
| Compaction judge | At compaction, asks per non-pinned tool call whether to keep the call and its result. Results it lets go become a note: a reproducible read becomes how to run it again; any other result keeps its head, error and identifier lines and its tail, and its full output is saved, secrets masked, inside the workspace with the path in the note. User and assistant text is never rewritten. | Conversation text and tool inputs; never tool-result contents | The harness's own summary |
| Checkpoint advisories | Adds one advisory line, never a forced call, when a turn claims done with no verifying run, when a failure fingerprint recurs (computed locally, never sent), or when a prompt needs a multi-file plan or touches an authentication, schema, API or data contract. Subagent model routing is recorded in shadow only. | Prompt text, final text and subagent prompt heads, each clamped, with a list of tool names and outcomes; never tool results | No line |

A compaction judge that installs its result through function hooks can leave the stored transcript with results pointing before the compaction boundary, which loses history on resume. A module of that kind ships with a transcript repair on `PostCompact`, `Stop` and `SessionEnd` until the harness stores such compactions correctly.

## Alternatives considered

- **Install by hand inside the workspace.** Lost at rebuild, unrecorded, outside the ledger.
- **Install at boot from a script.** Rejected under D15: it brings back order-dependent repairs of files that agents also edit.
- **Allow any plugin from a marketplace.** Gives arbitrary code in every session and a network fetch at attach. Modules come from the store at a pinned digest instead.
- **On by default.** Every judged compaction or checkpoint adds egress and cost the operator has not chosen, and a remote judge sees session content. Off by default puts both decisions with the operator.
- **A fence per module.** Two modules with different fences let a session reach one judge after being refused by the other. One fence per node is simpler and safer.

## Consequences

- Operators can carry these features across rebuilds, with absence shown in the projection report.
- A plugin runs in-process in the harness. A fault can affect a session. That is why the store provenance, the pinned digest and the fail-open contract are mandatory rather than advisory.
- A remote decision service is a new egress path for session content. The fence, the locality declaration and default-off bound it; the operator's choice to enable a module is the consent for untainted sessions on a single-operator node. On a node that hosts other members, enabling a module that sends to a remote service also needs each member's data-class consent (R14), as for any remote model route.
- Cost moves with the module. A judged compaction is cheap per call, but keeping more of a session after compaction raises prompt-cache reads compared with a summary. An operator enabling a compaction judge should measure both on their own sessions.

## Acceptance

Contract cases, to be numbered when built:

1. A profile with no hook module projects byte-for-byte the same settings as today, with no function-hook switch.
2. Adding a module projects the marketplace, the plugin enablement, its options and the switch; removing it removes each of them, and removes the switch only when no other module remains.
3. A module whose decision service does not answer is omitted with the reason in the report, and the session starts normally.
4. A live compaction in an untainted session is judged by the configured service and leaves notes pointing at saved outputs.
5. A session that calls a fenced tool, then compacts and submits a long prompt, sends nothing to a service declared remote, before or after resume, and writes no decision log.
6. With the service stopped or slow, no turn waits longer than the module's timeout and nothing reaches the conversation.
7. The projector refuses a `sends = "session"` module without fence support, and an empty fence without `none = true`.
8. A service whose declaration changes from local to remote refuses requests until the workspace attaches again.

## Rollback

Remove the module's feature and attach again. The ledger removes everything the projector wrote. Stopping the decision service has the same effect at the next attach. Within a running session, a module should offer its own off switch.

## Review trigger

A second harness offers in-process hooks; a module needs code at attach time; the harness changes how function-hook compactions are stored; a node hosting other members asks to enable a remote judge.
