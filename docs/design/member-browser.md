# A browser for each member

[Decision register](ADR.md) · [Runner](../crates/stratum-runner.md) · [Egress and bridges](../crates/stratum-egress.md) · [Skills](../crates/stratum-skills.md) · [Host services for a member](host-reconciler.md)

## D34 · One runner-owned browser container per member (proposal)

**Draft proposal. Not agreed, not built.** Nothing here exists in the code. It extends D05 (runtime behind the runner), D15 (workspace profile) and D17 (mounts), and is constrained by D12 (operator trust). It is separate from [D28](browser-client.md), which concerns the browser a human uses to reach Stratum, not a browser the member's agents drive.

**Owner decision, 2 January 2027:** parked. Not built.

### The problem

A member's agents need a real browser. They need automation over MCP and DevTools, a display the human can watch and take over, and a persistent profile with extensions installed. The browser also has to reach the member's own dev servers, which run inside the workspace, and the workspace has no network (`network none`).

Stratum has no such component. [`app:browser-tools`](../crates/stratum-skills.md) is named in the skills documentation as an application a project may bind, but nothing ships that provides it. Nodes therefore build ad hoc bridges: a browser on a shared network, a published port on a host interface, a tunnel that nobody audits. Each one punches a hole that the workspace's isolation was meant to prevent, and none is tied to a member's identity.

### Proposal

Run one browser container per member. The runner creates it and owns it as it owns the workspace: it carries the same owner, slot and generation labels, and the controller never talks to the daemon about it. The container sits on its own private network, shared with no other member's browser and not with the workspace.

#### a. Workspace to browser

The workspace reaches the browser over MCP on a member-scoped Unix socket in the member's routes directory, which the workspace sees under `/run/sidecars`. In the workspace, `stratum-ws-bridge stdio` turns the socket into standard input and output for the harness's MCP client. A DevTools endpoint is offered the same way, as a second route, for scripts that speak the DevTools protocol directly. The workspace gains no network route either way.

The relay behind the socket checks each connection before it forwards a byte:

- **Peer credentials.** The connecting process's user and group must be the workspace user's.
- **Cgroup.** The peer's cgroup must belong to the container the runner currently records as that member's workspace for this generation.
- **Destination.** The relay connects only to the one browser container the runner records for the same member.

A connection that fails any check is closed with no reply. The socket's directory is the member's, so another member's workspace cannot see it at all; the checks are a second wall, not the first.

#### b. Browser to workspace

The browser must open `http://workspace:3000` and reach a server listening on the workspace's loopback. The workspace has no network, so the connection cannot go through it.

A relay runs on the host, outside both containers. It listens inside the browser's network namespace and, for each accepted connection, connects from inside the workspace's network namespace to the workspace's loopback address and the requested port. It can reach nothing else: it dials loopback in that one namespace and refuses every other destination.

The relay offers a SOCKS5 listener inside the browser's namespace. It accepts exactly one hostname, the reserved name `workspace`, and refuses every other name and every literal address. A managed proxy auto-config policy tells the browser to send `workspace` through that listener and everything else to refuse or to the operator's chosen route (see d). Any port the member's dev servers open is then reachable as `http://workspace:<port>` with no per-port configuration.

**Why the workspace's rule stays intact.** The workspace container is unchanged: still `network none`, still no interface but loopback, still nothing published. The relay does not give the workspace a route out. It gives a different container a route in, to loopback only. A process in the workspace that wants a destination other than its own loopback gains nothing, since the relay's only inbound client is the member's browser, and the relay's only outbound target is that workspace's loopback. A page loaded in the browser can ask for `workspace:<port>`, so a hostile page can probe the member's own loopback ports. That is the cost of the feature. It is why the browser belongs to one member and why d is off by default.

#### c. Secure contexts

Browsers expose WebGPU, WebXR, the Web Crypto subtle API and similar features only in secure contexts. `http://workspace:3000` is not one. The managed policy therefore carries an explicit allowlist of insecure origins treated as secure. Two pitfalls were found in practice and the design takes them as requirements:

- **Read at start only.** The browser reads the allowlist when it starts. Changing the policy file while the browser runs has no effect until the next start. Changing the list is therefore a lifecycle event (see Lifecycle), not a live edit.
- **Full origins only.** Entries must be complete origins (`scheme://host:port`) or `*.domain` patterns. A bare hostname such as `workspace` is silently ignored, with no warning in the browser. The runner builds the list itself from validated ports and refuses to write an entry that is not in one of the two forms.

#### d. Other services

By default the browser is attached to its private network and nothing else, and the proxy policy refuses every host but `workspace`. An operator may declare shared networks, such as an internal documentation site or a model endpoint, and grant a member's browser attachment to named ones. This is an explicit operator grant recorded in the node's configuration, per member, and off by default. A grant adds the network and adds matching hostnames to the policy. It never widens the `workspace` relay.

#### e. Display

The browser runs on a virtual display. A VNC relay, or a comparable display protocol, serves it to the member alone: it is bound to the member's routes directory or an authenticated gateway route, never to a host interface, and it is not published on the node's public addresses. How the member's client reaches it (through the existing gate or a dedicated route) is an open question below.

#### f. Profile and extensions

The profile is a persistent per-member volume that survives container recreation. Extensions are loaded by managed policy, from a list the operator and member can see, and not installed by hand into a running profile.

Restarting the browser can discard extension session state. A key-management extension, for example, loses its unlocked state and asks the member to unlock it again, and an agent partway through a task may then stall on a prompt only the human can answer. Lifecycle operations therefore avoid needless restarts. A policy change that needs a restart is reported as such and applied at a moment the member chooses, where practical. Recreating the container is always explicit, never a side effect of another operation.

### Lifecycle

The runner creates, recreates and re-pins the browser container. No one does it by hand with the daemon's CLI, and nothing but the runner holds the daemon.

- **Create** with the workspace, or on first use, with the member's labels and generation.
- **Recreate** only on an explicit request or when the image or policy changes in a way that needs it. A recreated container has a new identity.
- **Re-pin.** The cgroup check in a, the destination in a, and the namespace the relay in b listens in all depend on container identity. When the browser or the workspace is replaced, every one of these bindings changes together or not at all. The runner builds the new set, swaps it in one step, and the relay refuses connections in between. A stale binding that names a dead container fails closed.
- **Remove** with the member's workspace on retirement, following [member retirement](member-retirement.md). The profile volume is purged or kept according to the same rule as the member's other volumes.

### Security considerations

- **Browser content is hostile.** The browser renders arbitrary web pages. It runs non-root, with capabilities dropped, `no-new-privileges`, a read-only image and a bounded CPU, memory and process count, as the workspace does. Its private network has no route to the node's other services.
- **The browser holds the member's web sessions.** Its profile is as sensitive as a password store. It is mounted for the browser only, never for the workspace, and never shared across members.
- **A page can reach the member's loopback.** See b. The workspace's own dev servers should be treated as reachable by any page the browser loads.
- **Agents can read the display and drive the page.** Anything on screen is visible to the harness. The member should not leave unrelated sessions open.
- **Egress.** Whatever the browser may reach on the wider network is the operator's decision under d, and is subject to the node's egress policy. The browser must not become a way round it.
- **The relay is small and privileged.** It enters two network namespaces and runs a peer check. It should be written in Rust, kept minimal and covered by tests for each refusal.

### Out of scope

- **Sharing a browser between members.** One browser belongs to one member. A browser two members use would share a profile, sessions and loopback reach, and no design here makes that safe.
- **Signed shared-browser applications.** A browser packaged and signed as a pod application for several installations is a separate matter under D05 and the extension contract, and is not decided here.
- **Replacing D28.** The human-facing browser client is a different component.

### Open questions

1. **Where the relay runs.** In the runner, in a small helper the runner starts, or in a separate privileged unit. The runner is the only process that holds the daemon, which argues for the first; the namespace entry argues for keeping it small and apart.
2. **Which browser.** One image the node ships, or any image an operator names. A shipped image fixes the policy surface; a free choice does not.
3. **How the member sees the display.** Through the gate's existing session path, a new route, or a direct tunnel. This decides what authenticates the VNC relay.
4. **Whether the allowlist can be live.** If a supported browser reload applies it without a restart, c's lifecycle rule relaxes.
5. **Agents on a node with several workspaces per member.** The note assumes one workspace per member at a time. A second concurrent workspace needs its own `workspace` name or a selection rule.
6. **Resource cost.** A browser per member is heavy. Whether it starts on demand and stops when idle, given f's warning about restarts, needs measurement.
7. **A pods-only node.** Whether it has any use for this, since it has no workspaces.
