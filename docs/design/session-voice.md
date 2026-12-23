# D31 · Opt-in speech for authenticated sessions

Decision, 20 December 2026. Extends [D28](browser-client.md) and
[D30](window-views.md). An operator may offer the same approved tools to
native members and browser clients. A user chooses when to send each
utterance. A transcript is a draft and never terminal input by itself.

**Status, added 21 December 2026.** Decision: proposed; no ruling by the owner
is recorded here. Implementation: complete, on `main` after `0.1.0-alpha.30`
and unreleased. Activation: inactive; off by default and not run on a host.

## Authority

Use the existing tenant socket, NIP-98 verification and installation broker.
An unsigned browser preflight checks the site's session origin only. Pod
origins confer no session permission. Native clients still use the signed
installation invocation. A browser signs the exact POST URL and JSON body.
The controller derives the operation ID from the verified event ID. A replay
receives a conflict. The store records a refusal receipt, identifiers and
digests, never the utterance, audio or transcript. Responses use no-store.
No prompt, audio, credential or raw provider error belongs in diagnostics.

Only an active member with an assigned, unquarantined workspace can use
this route. Each tool needs exactly one active installation of the pinned
application for that owner and generation. The manifest must offer the tool.
Pause, lease expiry, missing consent, worker veto, replay or broker refusal
stops the call. Check the lease and workspace again before dispatch and before
returning output. The broker must enforce private class, current policy
revision, installation and generation, budget, model and response validation.
An already dispatched call may consume budget even if the member loses access.
Never retry an uncertain outcome automatically.

## Contract

A successful attach may include `"voice":true` when both tools are ready and
a private broker socket exists. Absence hides the controls. Readiness cannot
promise broker authorization or budget. Attach does not call a provider.

`POST /api/v1/sessions/voice` accepts application/json on the selected node.
No destination, owner, installation, model or policy fields are accepted.

| Request | Success |
| --- | --- |
| `{"op":"speak","voice":"jarvis","text":"Ready."}` | `{"mimeType":"audio/wav","data":"…"}` |
| `{"op":"transcribe","data":"…"}` | `{"text":"…"}` |

Text is nonblank, control-free and at most 160 UTF-8 bytes. Use standard
base64 for both audio fields. Speech is canonical mono signed 16-bit little
endian PCM WAV at 24 kHz, up to eight seconds (384044 bytes). Transcription
input is a single mono Ogg Opus clip up to 12000 bytes and eight seconds.
The broker validates the stream, decoder and duration. The alias narrows an
existing speech grant and never authorizes a fallback. Native clients can
use the same selector in `stratum_provider.voice`. Without it their existing
selection remains unchanged. Never dispatch untrusted pane text by default.

## Deployment and rollback

Disabled by default. Provision a reviewed controller-only Unix socket using
`deploy/compose.provider.yml` and an explicitly reviewed operator overlay
setting `STRATUM_SESSION_VOICE` or the equivalent `--session-voice` flag.
Use `REVISION:SPEECH_APP_ID:TRANSCRIPTION_APP_ID` with a positive revision
and distinct 32-character lower-case hexadecimal application IDs. Keep
the broker, private policy, accounting store and synthesis and recognition
engines outside workspaces. Review operator permission, member consent,
licensing, network path, retention and recovery before enabling. Never
publish raw services or assume an existing relay or federation link is a
speech grant. A node without these prerequisites stays disabled.

Test with disposable credentials and a synthetic utterance first. Verify
denials, absence of content in audit and receipts, replay suppression,
withdrawal and the legacy attach shape. Remove the optional setting and
restart only the scoped controller to disable this adapter. Review existing
native grants separately. No store migration or catalogue change is required.
