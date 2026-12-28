# D37 · A room for the objects members make

[Decision register](ADR.md) · [One record for made, simulated and touched things (D38)](physical-objects.md) · [Add-ons (D36)](addons.md) · [Skill modules (D29)](skill-modules.md) · [Speech (D31)](session-voice.md) · [Extensions (D20, D21)](extensions.md)

**Accepted by the owner on 25 December 2026. Not built.** It asks for one new place in the headset where a member sees the 3D objects their skills make, starts a design by speaking, and gets a first shape back in seconds.

## What the member does

1. In the headset, the member enters the object room and says what they want: "a wall bracket for a 25 mm pipe with two screw holes".
2. A first shape appears on the table in a few seconds. It is a draft, and it says so.
3. They speak changes ("thicker", "four holes", "round the corners") and the object is replaced each time. Earlier versions stay on a shelf.
4. When the draft is right they ask for more: a lit picture, an exact CAD model, a drawing, a stress check, a print job. That work is slower, runs elsewhere, and its results join the same object.

Objects are stored only in the member's pod, and nothing is made that the member did not ask for.

## Decision

1. **Objects live in the member's pod, under one container.** `/pods/<owner>/objects/<object>/` holds a manifest and the files it names. The manifest is written last, so a reader never sees half an object. This follows the layout of a splat transfer client that is not yet published here (`splats/<digest>/`, manifest last).
2. **GLB is what the room draws.** Sculta writes it, Blender writes it, and the CAD skill documents a GLB export that has not been run in its published form. The headset needs one loader. STEP, STL, 3MF, drawings and renders are kept beside it as other representations of the same object, listed in the manifest and offered for download, not drawn.
3. **Two tiers of engine, chosen by the request and never silently.**
   - **Draft tier:** the `sculta` skill ([module `shapes`](../../skills/shapes/README.md)). A script evaluates in milliseconds and every part comes back with closed, holes, pieces and volume, so the assistant can check its own work before the member sees it. Bob gives a lit picture in seconds, in its sandbox.
   - **Refined tier:** the CAD module (exact geometry, drawings, analysis, boards, robots), Blender, and the printing module. These run only when the member asks, as ordinary workspace work or as jobs (D20) for long renders and solves.
   - The manifest records which engine made each file. A draft is never presented as an engineered part.
4. **Speech starts a request; it does not act alone.** D31 stands: a transcript is a draft the member sends. In the room, the member's sent utterance goes to their own assistant session with the object in view as context. The assistant decides which skill to use. There is no separate voice-to-geometry path.
5. **The room is a volume in the headset client, not part of Stratum.** The headset client is VisionClaw's `xr-client` (Godot, OpenXR). It already has one volume that is not a graph, the scanned scene, which fetches a listing, verifies size and digest and caches the file. The object room copies that pattern with a GLB loader in place of the splat loader. That volume lists from VisionClaw's own server; reading a pod directly is new.
6. **The headset reads the pod as the member, or with a grant.** It signs each request (NIP-98) with a key the pod's access list admits. It never receives a workspace key, and a development bearer token is never sent to a Stratum gate.
7. **Publishing an object is a command, shipped as an add-on (D36).** A command writes the files and then the manifest with the content types set explicitly. Today the only pod write path is `stratum pod put`, signed with the member's key, which is kept outside an isolated workspace; how a workspace command gets authority to write is not decided (below). A skill calls the command; a skill never holds a signing key.

## The manifest

One JSON file per object version, at `objects/<object>/<version>/object.json`:

| Field | Meaning |
|---|---|
| `name`, `created`, `prompt` | What the member asked for, as sent |
| `tier` | `draft` or `refined` |
| `engine` | Name and version of what made it, for example `sculta 0.5.1` |
| `units`, `bounds` | So the room can place it at true size and offer a scale |
| `checks` | The engine's own report: closed, holes, pieces, volume |
| `files[]` | Path, media type, size and SHA-256 of each representation; exactly one is marked `display` and is a GLB |
| `source` | The script or model file, kept so the next change edits it instead of starting again |
| `previous` | The version this one replaced |

D38 replaces `tier` with a `standing` on each representation and makes `source` a representation kind; the schema follows D38.

The headset verifies size and digest before it loads anything, as it does for splats.

## Limits that shape the design

- **Pod bodies are capped.** A node accepts 16 MiB per write by default and at most 50 MiB by configuration. Draft objects are far below that; a detailed Blender export may not be. Large files are written in parts under the object, as that unpublished splat client does, or are left in the workspace with only a decimated display copy published.
- **The headset has a frame budget** of 100,000 triangles and 50 draw calls a frame for the graph layers; the scanned scene is accounted outside it. How a GLB is charged is VisionClaw's decision. The publishing command refuses a display GLB over a set triangle count and says how to decimate it.
- **These files are sent as `application/octet-stream` today.** The publisher sets `model/gltf-binary`, `model/step`, `model/stl` and `model/3mf` itself.
- **Latency.** Measured on one 72-thread machine: a Sculta evaluation in 6 ms (a four-hole bracket) to about 0.2 s (144 holes), and a Bob framing picture (320x180, 8 samples) in under a second. The assistant's own thinking and the pod round trip will dominate. The room shows "working" within a second of the utterance and does not promise more.

## What changes, and where

| Piece | Repository | New or changed |
|---|---|---|
| Object container convention and manifest schema | Stratum (this page, then a schema file) | New |
| `stratum-object` command: check, publish, list, withdraw | Stratum, `commands/` (D36) | New |
| `sculta` skill learns to publish, and to revise from `source` | Stratum, `skills/shapes` | Changed |
| CAD, printing and render skills learn to attach refined files to an existing object | Stratum, their modules | Changed |
| Object room volume, GLB loader, shelf of versions, scale and turn handles | VisionClaw, `xr-client` | New |
| Route from a sent utterance in the room to the member's assistant session | VisionClaw client; Stratum's session surface (D28, D31) | Changed |
| Pod access for the headset's key | Deployment | Configuration |

## Order of work

1. **Convention and publisher.** Schema, `stratum-object`, tests against a local pod. No headset needed. Until the write-authority question is settled, the publisher is run by the member with their own key, outside the workspace.
2. **Draft loop in a terminal.** The `sculta` skill publishes and revises. Proven by reading the pod back and checking digests.
3. **The room, read-only.** The headset lists a member's objects and shows the display GLB at true size. Needs a headset or the desktop OpenXR runtime to accept.
4. **Speech in the room.** The sent utterance reaches the session; the object refreshes when a new version's manifest appears.
5. **Refined tier attaches.** CAD, render and print results join an object on request.

Steps 1 and 2 are testable in this repository. Steps 3 and 4 are VisionClaw work and need a device. Step 5 depends on the CAD and printing modules being run for real, which they have not been in their published form.

## Not decided

- **How a workspace gets authority to write the member's pod.** Today a member writes their pod with their own key from outside the workspace. A workspace session has no pod write authority of its own. A job or sidecar writes only into granted containers through its lease. Whether `objects/` is such a grant by default is open.
- **Sharing.** Whether another member can be shown an object in a shared room, and under which access rule. This page covers a member's own objects only.
- **Whether the headset polls the container or is told.** Polling is simple and enough for one member; a notification needs a path that does not exist yet.
- **Bob.** Its binary is not verified against its source. It stays optional, and the room works without it.
- **Deleting.** Whether withdrawing an object removes its files or only its manifest.

## Proposed amendment of 28 December 2026: guided lessons

**Proposed. Not accepted and not built.** The owner asked that guided lessons from the [`visualize`](../../skills/visualize/README.md) module feed this room. [D38](physical-objects.md#proposed-amendment-of-28-december-2026-a-lesson-as-a-representation) states the proposal: a `lesson` as one more representation of an object, listed in `files[]` like the others and never the one marked `display`, with the fields the room would need to step a member round the object it shows. This room draws a GLB and a lesson is an HTML page, so nothing in the decision above changes and the room does not show a lesson. Since later the same day a lesson can be built from the GLB the room would draw: the module's command converts a self-contained GLB into geometry for the lesson's scene, and records that file's SHA-256 and the node each mesh came from. That makes the lesson and the `display` file two views of one mesh. It does not give the room anything to read: the copy in the page is inside a script, and the tie between a lesson's steps and the GLB's nodes is in the scene's code. No manifest schema, publisher or reader exists yet for any representation; the lesson skill writes nothing to a pod.

## Rejected

- **A voice-to-mesh service of its own.** It would be a second assistant with its own authority and no memory of the member's work. The member already has one.
- **Drawing STEP in the headset.** It needs a CAD kernel in the client. A display GLB made at export time costs nothing.
- **A sidecar for the modelling engines.** A sidecar receives no workspace, and a model is a file the member edits. Long renders and solves fit a job; the rest is workspace work.
- **Storing objects in the headset client's own server.** The member's pod is the place that already belongs to them, with access rules and quota.

## Evidence so far

Read on 25 December 2026, not run: the headset client's scanned-scene volume and its registration; the pod write path and its size limits in `stratum-node-cli`; an unpublished splat client's chunked pod writes. Run on the same day: both draft engines, at the versions the `shapes` module pins. No part of the room exists.
