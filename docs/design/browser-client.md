# A browser client for the session plane, with voice on the client

[Decision register](ADR.md) · [Agent runtime](agent-runtime.md) · [Gate crate page](../crates/stratum-gate.md) · [Web page crate](../crates/stratum-web.md) · [Sessions crate](../crates/stratum-sessions.md)

## D28 · A member reaches their workspace from a browser or phone through the gate's own page, and speech stays on the client

**Draft for the operator, 19 December 2026. Research only: not agreed, not built, nothing implemented.** The number is provisional; renumber it if another draft claims D28 first. Settles the "voice" item that D15 left open ("host-to-workspace token convergence and voice (neither carried until decided)"). Extends D09 (`stratum attach` is an authenticated PTY stream) and D13 (the Agentbox voice cockpit on 8444 gets a recorded answer); constrained by D03 (admission), D12 (operator trust) and the gate's single-ingress rule. The forum side of the same work is nostr-rust-forum ADR-2046 (draft), which proposes the shared crates and design tokens this record would consume.

### The problem

Agentbox gave the operator one browser origin, `https://<host>:8444`, for a hands-free voice loop with the coordinator agent, a live transcript, approvals and tab views. It ran Unmute in front of tab0-bridge, which relayed speech into the coordinator's tmux pane. That stack was stopped on 19 December 2026 with tab0's retirement, and Agentbox's own README calls it a separate ingress with "its own routing" ([scope](scope.md) "Ingress" row).

Stratum today has:

| Piece | State | Where |
|---|---|---|
| Terminal attach | CLI only (`stratum attach`, `startem`) | `crates/stratum-node-cli/src/attach.rs` |
| The web page | Pods and files, NIP-07 sign-in, stores nothing, no terminal | `crates/stratum-web`, served by `stratum-gate` |
| Speech engines | Host sidecars (`nemotron-asr`, `piper-tts`, `pocket-tts`) relayed into the workspace on 8897–8899; not reachable from a browser | `/etc/stratum/sidecars.toml` on the reference host |
| A voice face | `stratum-animate`'s Voice scene: eight capybara poses (idle, listening, thinking, speaking, delighted, startled, shy, sleepy), keyboard only, "no microphone or voice connection" | `crates/stratum-animation/src/lib.rs:24`, [workspace defaults](../guides/workspace-defaults.md) |
| Mobile | Codex remote and Claude Code Remote Control, each only for its own harness; an SSH client on the tailnet | outside Stratum |

What is missing is one surface, usable from a phone, that shows the workspace as the TUI shows it and carries the operator's voice to it.

### What the research found

**1. The attach wire is already a WebSocket, but a browser cannot open it.** Attach is two requests through the gate (`crates/stratum-node-core/src/sessions.rs:1-15`):

1. `POST /api/v1/sessions/attach`, NIP-98 signed, answered with a single-use ticket: 64 lower-case hex, `TICKET_TTL_SECS = 30` (`crates/stratum-controller/src/api/sessions.rs:51`), bound to the signer.
2. `GET /api/v1/sessions/stream`, a WebSocket upgrade that must carry **both** a NIP-98 `Authorization` header and the ticket in `x-stratum-attach-ticket` (`sessions.rs:24`). The controller checks that the signer matches the ticket's owner and consumes it.

Binary frames are raw PTY bytes; text frames are JSON `AttachControl`, which today has one variant, `resize`, client to server, `deny_unknown_fields` (`sessions.rs:154`). Payloads are capped at 64 KiB. The browser `WebSocket` API can set **neither** header, so step 2 needs a browser form. Step 1 is an ordinary `fetch` that the page can already sign through NIP-07.

**2. The gate only lets its own page in.** The stream is a tenant route: `Origin`, if present, must be the canonical origin, and a listed browser origin (the forum tier) is refused there with 403 and no CORS field (FT78, [gate](../crates/stratum-gate.md) "The WebSocket route"). So the client must be served by the gate itself; a forum-hosted page cannot attach without reopening FT78. Once open, the gate pumps both directions with no idle deadline and a 10-second stall bound (`stream_pump.rs`), which suits a terminal left open for hours.

**3. The page's policy rules out a PWA as it stands.** The page is answered with `default-src 'none'; script-src <origin>/_stratum/assets/ 'wasm-unsafe-eval'; script-src-attr 'none'; style-src <origin>/_stratum/assets/; style-src-attr 'none'; connect-src 'self'; img-src blob:; worker-src 'none'; … require-trusted-types-for 'script'; trusted-types 'none'`, and the gate embeds and serves exactly five files with no fallback route ([gate](../crates/stratum-gate.md) "The page"). A PWA needs a web app manifest (blocked by `default-src 'none'`, no `manifest-src`), a service worker (blocked by `worker-src 'none'`) and both files at served paths (the route table has none). `connect-src 'self'` should admit a same-origin `wss:` under CSP Level 3, but Safari's handling must be checked on a device.

**4. The in-band side channel already exists.** The workspace tmux sets `allow-passthrough on` (`deploy/workspace/tmux.conf:6`), so a program in a visible pane can send an escape sequence wrapped in tmux's DCS passthrough to the attached client, unchanged. Terminals ignore an OSC number they do not know.

**5. Client-side speech is not the same as on-device speech.** The Web Speech API's `SpeechRecognition` is absent in Firefox; in Chrome it streams audio to Google's service unless an on-device mode is available and chosen; Safari uses Apple's service or on-device recognition depending on the language and device. `speechSynthesis` uses the device's own voices. An in-browser model (Whisper- or Moonshine-class in WebAssembly) is fully local but needs a worker, which the policy forbids, and a model download of tens to hundreds of megabytes that the gate would have to serve.

**6. iOS limits a home-screen app.** Microphone capture needs a user gesture, audio and the WebSocket stop when the app is backgrounded or the phone locks, and installation needs a certificate the device trusts, so a self-signed tailnet origin will not install. The public origin (D14, Cloudflare in front) or a tailnet certificate the device trusts works.

**7. The forum's BBS is the right style and code donor, not the host.** nostr-rust-forum's `nostr-bbs-bbs-client` is already an installable retro terminal PWA (Leptos 0.7 client-side, Trunk; `manifest.webmanifest`, `bbs-sw.js`, install capture in `src/pwa.rs`), its `assets/bbs.css` holds four phosphor themes that pass WCAG AA, a CRT effect with reduced-motion and off switches, and a text ladder that doubles on phones, and its `client-core` has passkey (WebAuthn PRF), NIP-07 and NIP-98 signing and, on its `main`, a `stratum` module that already signs requests to this gate. Both workspaces are `AGPL-3.0-only`. But the BBS uses inline scripts, `inner_html` and an injected `window.__ENV__`, so it does not run under this page's policy, and its `client-core` (unpublished) carries poker, wallet and zone-crypto code a workspace client must not ship. It has no Braille rendering and no speech.

### Decision (proposed)

1. **One client, served by the gate at the canonical origin.** The `stratum-web` page gains a terminal view of the member's workspace. It is a progressive web app installed from the node's own origin, never a native app and never a second ingress. The 8444 cockpit is not rebuilt (D13: dropped, replaced by this).

2. **Speech runs on the client device; text is what crosses the wire.** Speech-to-text and text-to-speech are the browser's or the device's. What reaches the workspace is the transcript, typed into the PTY like keystrokes. What comes back to be spoken is text the TUI marks for speech (item 5). No audio crosses the gate in this decision. Where recognition would leave the device (Chrome's service, Apple's), the client says so before the first use and the member opts in per device; a device without an acceptable recogniser gets push-to-type, not a fallback to a cloud service.

3. **A browser form of the stream upgrade.** The signed `POST /api/v1/sessions/attach` stays the authentication. The upgrade may carry the ticket in `Sec-WebSocket-Protocol` (for example `stratum.attach.v1, stratum.ticket.<64 hex>`, the server answering `stratum.attach.v1`) **only when `Origin` is the canonical origin**; the NIP-98 header stays required for every other caller, so the CLI is unchanged. The ticket is never put in a URL. This makes the ticket a bearer credential for at most 30 seconds and one use; it remains bound to the member who signed for it, and the gate's origin rule keeps another site from presenting one. Any change to the ticket's lifetime or reuse is a separate decision.

4. **A small set of control messages in both directions.** `AttachControl` keeps `resize` and gains nothing for speech: speech events travel in the PTY stream (item 5), because they come from programs in the workspace, not from the controller. The controller keeps relaying bytes it does not interpret.

5. **A private OSC namespace for the face and the voice.** A program in the workspace (first `stratum-animate`, later a harness hook) emits `OSC 7701 ; <verb> ; <payload> ST`, wrapped for tmux passthrough. Verbs: `pose` (one of the eight `Pose` names) and `say` (base64 UTF-8 text, at most 4 KiB per sequence). The client strips these from the terminal stream, moves the face and speaks the text; a plain terminal ignores them. The client treats every sequence as untrusted input from any pane: it may change the face and speak, and **nothing else**. It never runs a command, opens a URL, approves anything or sends input because of one. The number 7701 is provisional; check it against the terminals in use before building.

6. **Voice input is confirmed before it is sent.** A transcript is inserted with bracketed paste and not followed by Enter. The member sends it by a tap, a key or a spoken "send" that the client recognises locally. Push-to-talk is the default; open-microphone mode is a per-device opt-in with a visible indicator. This keeps a misheard sentence out of a shell.

7. **The terminal is drawn in Rust to a canvas.** A VT parser and a cell grid in Rust (compiled into the existing `stratum-web` WebAssembly) draw to a `<canvas>` with a font that covers the Braille block, so the TUI's Braille scenes appear exactly as in a terminal. xterm.js is not used: its DOM renderer and theme injection rely on inline styles and generated markup that `style-src-attr 'none'` and `trusted-types 'none'` refuse, and nothing in this page is JavaScript-first. The page still never parses markup (`stratum-web` "Invariants").

8. **PWA files become part of the embedded bundle.** The gate serves a manifest, a service worker and icons at fixed paths beside the page, each with its own hash in the build ID. The policy gains only `manifest-src 'self'` and `worker-src 'self'`. The service worker caches the shell assets of one build ID and nothing else: no API answer, no terminal byte, no transcript. It answers "node unreachable" offline. The page keeps its rule of storing nothing; a member's settings (theme, push-to-talk) live in their pod, not in browser storage.

9. **Converge with the forum through crates and tokens, not a shared deployment.** Stratum takes from the forum, as published crates under ADR-2046: the terminal design tokens and themes (as a stylesheet asset, no inline style), and a slim browser auth crate (NIP-07, passkey PRF, NIP-98 with a per-request nonce) without poker, wallet or forum stores. The forum's BBS may later attach to a Stratum workspace only by being served from that node's origin; reopening FT78 for listed origins is out of scope.

### Layers after this decision

| Layer | What it adds | Needs |
|---|---|---|
| 0 (this decision) | Terminal in the browser, client speech, OSC face and voice | Items 1–9 |
| 1 | The estate's own recognition (nemotron) for devices whose recogniser would leave the device, so audio goes to the operator's node and no third party | A gate route for an audio stream to a member-scoped speech sidecar, with consent and a budget; its own decision |
| 2 | Approvals on the phone | Digest-bound, expiring approvals signed by the member's key, as harvested from trust-spine; its own decision (approval flows are outside the first release) |

### Alternatives considered

- **A native app.** Store review, signing and side-loading for iOS and Android for one operator's estate; a second code base beside the page. Refused.
- **Rebuild the 8444 cockpit.** A second ingress with its own routing and credential, which the gate exists to avoid. Refused.
- **Serve the client from the forum's origin.** Needs the stream route opened to listed origins (reverses FT78) and runs a page that does not meet this policy. Refused for now.
- **Server-side speech first.** Audio would cross the gate before any of the terminal work exists, for a quality gain the member may not need. Kept as layer 1.
- **xterm.js.** See item 7.
- **Speech events as new `AttachControl` variants.** The controller would have to learn what a pane is saying. The PTY is already the channel the workspace speaks through.

### Consequences

- A phone becomes a full workspace client with no new port, no new credential type and no app store.
- The gate's page grows from five to about eight embedded files, its policy gains two directives, and the stream route gains one carefully scoped header form; each is a contract change with cases.
- `stratum-web` gains a terminal renderer, which is the largest piece of new code.
- Speech quality and privacy depend on the device. The record says so to the member rather than hiding it.
- The forum and Stratum share a look and an auth crate, so a fix to signing lands in both.

### Verification when picked up

Nothing here has run. Before agreement, check on devices: a same-origin `wss:` under `connect-src 'self'` in iOS Safari and Android Chrome; installation from the public origin; microphone permission and backgrounding in an installed app on iOS; tmux passthrough with the pane visible and hidden, and what `allow-passthrough on` (as opposed to `all`) drops; whether OSC 7701 collides with anything in the terminals in use; Braille glyph coverage of the chosen font at phone sizes.

### Review trigger

Agreement of this draft; a change to the attach ticket's lifetime or binding; the gate serving any listed origin on the stream route; a decision on layer 1 or layer 2.
