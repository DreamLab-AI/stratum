# D38 · One record for things that are made, simulated and touched

[Decision register](ADR.md) · [Object room (D37)](object-room.md) · [Add-ons (D36)](addons.md) · [Skill modules (D29)](skill-modules.md) · [Extensions (D20, D21)](extensions.md)

**Accepted by the owner on 25 December 2026. Not built.** Six pieces of work, started separately, describe the same thing from different sides. This page proposes the one contract they share and says plainly what stays separate.

## The six pieces

| Piece | What it does to an object | Where it runs | State |
|---|---|---|---|
| Shapes (Sculta, Bob) | Makes a draft shape in milliseconds and a picture in seconds | Workspace command | Published |
| CAD (six skills) | Exact geometry, drawings, stress checks, circuit boards, robot descriptions | Workspace image layer | Published, not yet run in published form |
| Printing | Turns a mesh into a reviewed print job | Workspace image layer | Published; its slicer not yet run in published form |
| Physics (Isaac Sim) | Runs two fixed tests (a fall and a pendulum) on a GPU; returns motion with a receipt | Operator provider, one short container per job | Motion-review skill published (module `media`); the provider is in the consuming project, not yet published here |
| Object room (D37) | Shows an object at true size in the headset; takes spoken requests | Headset client | Proposed |
| VisionTouch | Lets a hand feel and move an object through a haptic arm | Its own host, at the arm | Stalled on force calibration |

Isaac Sim here is an operator provider that runs finite jobs, not a sidecar: it accepts no member scripts or models today.

## Do they look like one thing?

**Yes, as data. No, as a runtime.**

Every piece takes an object in and adds one more fact about it: a shape, an exact model, a description of its joints, how it moves, how it prints, how it looks, how it feels. Each already writes that fact as files with a note saying how far to trust it. The physics skill's motion export carries `simulated: true or false` and a receipt with hashes. The shapes command refuses a picture when two engines disagree. The CAD skills snapshot what they checked. D37's manifest lists files with digests and names the engine. These are four spellings of one idea.

They do not share a runtime, and should not. A millisecond evaluator belongs in the workspace. A GPU simulator is run by the operator as finite jobs. A headset draws at 90 frames a second. A haptic arm needs a loop near a kilohertz beside the hardware. Forcing these into one service would give the slowest one's latency and the riskiest one's authority to all of them.

## Decision

1. **One object record.** D37's manifest becomes the record for all six. An object is a named thing in the member's pod with versions; each version lists representations.
2. **Representations are typed, and the list is closed until extended by decision:**

   | Kind | Typical file | Made by |
   |---|---|---|
   | `display` | GLB | Any modelling engine |
   | `source` | Sculta script, Python model | Shapes, CAD |
   | `exact` | STEP | CAD |
   | `drawing` | DXF, PDF | CAD |
   | `board` | KiCad project | CAD |
   | `articulation` | URDF, SRDF, MuJoCo XML | CAD robot skill |
   | `motion` | The motion export (`motion.json`, `states.jsonl`, `contacts.jsonl`) | Physics |
   | `picture` | PNG | Bob, Blender |
   | `print` | Sliced job and its settings | Printing |
   | `scan` | Splat scene | Capture |

3. **Every representation states its standing**, one of four, never inferred from the file type:
   - `draft`: made quickly, self-checked only.
   - `engineered`: made by an exact tool and passed that tool's checks.
   - `simulated`: produced by a physics run, with a receipt naming the solver, seed and inputs.
   - `measured`: taken from the real thing (a scan, a force reading, a printed part's dimensions), with who measured it.

   A surface shows the standing. Nothing promotes itself: a draft becomes engineered only by an engineered tool rebuilding it.
4. **One set of conventions at the boundary.** Metres, right-handed, Z up, quaternions w, x, y, z: the physics contract's existing rule. Each engine converts on the way in and out and records the conversion. This matters now: Sculta is Z up in metres by default but is commonly switched to millimetres (as in its skill's example), GLB is Y up in metres, and the motion export is Z up in metres.
5. **Engines stay where they are and join by writing a representation.** No engine calls another. The assistant, on the member's request, moves an object from one to the next.
6. **Surfaces read the record and never write geometry.** The room and the haptic arm present an object and send requests to the member's assistant session. A surface may write `measured` facts it took itself (a pose, a force trace).
7. **Slow and privileged engines are jobs with receipts.** Physics runs stay operator jobs. No member object reaches a simulator today. If a later decision allows it, it will be as a checked `articulation` or `display`, never as a script.

## What this changes for each piece

- **Shapes, CAD, printing.** Each gains one step: attach what it made to an object, with its standing. The shapes command's two-engine check and the CAD snapshots become the evidence behind `draft` and `engineered`.
- **Physics.** The provider is to be published as an add-on, after D36's gate and security review, with its two fixed tests. Accepting a member's `articulation` is a later, separate decision with its own intake checks; this page does not grant it.
- **Object room.** Unchanged from D37, except that it can play a `motion` on the object it shows, and labels standing.
- **VisionTouch.** This is where the convergence pays first:
  1. Describe the arm as an `articulation` (the CAD robot skill writes URDF and MuJoCo files).
  2. Simulate it, with its spring, motor constant and encoder steps, and run the real force guard against the simulated arm in tests. As its record states, both faults found at the bench in October (a speed interlock tripping on encoder noise; a release timer cutting every move short) are of the kind this catches without anyone present.
  3. Reduce calibration to one attended session that confirms or corrects the simulated arm's constants, recorded as `measured`.
  4. Then the arm is a second surface on the object room: it reads the `display` mesh as a collision shape and lets a hand push the object. It runs on its own host at its own rate and shares only the record.
- **Vehicle stacks (nixpilot was examined).** Not adopted. It is a car driver-assistance build, not general robot control, and it changes vehicle safety firmware. Its habits are adopted where they fit: recorded runs replayed through the real control code as build checks, emulated hardware in the test gate, and a safety layer tested on its own.

## Order of work

1. D37 steps 1 and 2: the record and its publisher, with the standing field and the conventions from this page.
2. Shapes, CAD and printing attach to it.
3. The arm's `articulation` and a simulated-arm test in the VisionTouch repository. MuJoCo on a processor is enough; no GPU job is needed for a three-joint arm.
4. The physics provider published as an add-on after D36's gate and security review, fixed tests only.
5. The room (D37 steps 3 to 5), then motion playback.
6. The arm as a surface, after its attended session.

Steps 1 to 3 need no headset, no GPU and no bench.

## Not decided

- Whether a member's `articulation` may ever reach the operator's simulator, and what intake would make that safe.
- Whether `measured` facts need a signature, or a named member is enough.
- Whether one object may contain others (an assembly), or assemblies are objects that refer to objects.
- Whether the haptic arm's host is a Stratum node, a peer, or a device a member's session reaches.
- Force limits when a hand pushes a simulated object: whose rule wins, the arm's guard or the scene's. The proposal is the arm's guard, always.

## Rejected

- **One simulation-and-modelling service.** Different latencies, different authority, different hosts.
- **Universal Scene Description as the record.** It can hold all of this, but only the simulator reads it here, and it would put a large dependency in the headset and the workspace for no gain today. A `usd` representation can be added later as one more kind.
- **Letting the fastest engine's output stand in for the exact one.** The standing field exists to prevent this.

## Proposed amendment of 28 December 2026: a lesson as a representation

**Proposed. Not accepted and not built.** The owner asked on 28 December 2026 that guided lessons feed the object room. The representation list above is closed until extended by decision, so this section states the extension and what it would need; it changes nothing above.

**What exists.** The [`visualize`](../../skills/visualize/README.md) module (D36) builds a lesson with a third party's tool. A lesson is three files in one folder: a page (one offline HTML file with a Three.js scene, steps, controls and an evidence panel), its specification (JSON: the model, the steps, the claims and their sources) and, for a custom picture, its scene (JavaScript). The tool loads no mesh and cannot export its scene as GLB.

*Added later on 28 December 2026.* The module's command now reads one: `stratum-visualize glb convert` turns a self-contained GLB, as the `cad` and `sculta` skills export one, into a JavaScript module of geometry that the lesson's scene imports ([the command's README](../../commands/visualize/README.md#a-part-from-a-glb)). A lesson can therefore show the same mesh an object's `display` file holds, where before the scene was redrawn by hand from the object's source and measurements; a part with no GLB is still redrawn. The direction is one way. The page holds a copy of the triangles in its own script, with base colours and without textures, material extensions or motion, and is not itself a `display`. The module records the GLB's name, length and SHA-256 and, for each mesh, the number and name of the node it came from. It converts to metres with Y up, which is glTF's convention and not this page's Z up. Nothing of the record below is built, and the command writes nothing to a pod.

**The proposal.** One more kind:

| Kind | Typical file | Made by |
|---|---|---|
| `lesson` | The page (HTML), its specification (JSON) and its scene (JavaScript): how the thing works, step by step | The `visualize` skill |

Its standing is `draft` and stays `draft`: a lesson is written and self-checked, and a second reader's review of it is recorded in the lesson's own review file, not as a standing. A lesson about a draft shape says the shape is a draft.

**What a surface can do with one today.** A browser opens the page. The room cannot: it draws a GLB (D37), and a lesson is not one. A lesson built from a converted part has that GLB beside it in its folder, which is the file the room would draw, without the lesson's steps.

**What the room would need from a lesson** to walk a member round the object it already shows. The first four are in the specification now; the rest are not:

| Field | In the specification today | Missing |
|---|---|---|
| Steps in order, each with a short title and its caption | `steps[].tab`, `title`, `narration` | Nothing |
| What to highlight at each step | `steps[].focus`, a list of entity ids | A map from each entity id to a node of the object's `display` GLB, as data. For a lesson built from a converted GLB the map exists only as code: the scene registers an entity on a mesh it finds by node name. An entity id may hold letters, digits, `_` and `-`, so a node name such as `arm/head/pin_1` cannot serve as one unchanged |
| Labels to place | `steps[].callouts[]`, each a target entity and a label | The same map |
| Controls the member may move, with ranges, and the readouts that follow | `parameters[]`, `model.equations[]` as expressions | An evaluator in the room for those expressions, or readouts computed ahead for a set of values |
| A viewpoint at each step | A camera name that the scene's code defines | A position and a target in this page's convention (metres, Z up). Scenes use units of their own |
| Narration audio | None: the module publishes no narration | Recorded audio per step, if narration is ever published |
| What the lesson is about | Nothing in the specification. A lesson built from a converted GLB has that file's SHA-256 in its geometry module and in the built page | The object and the version; and the digest stated where a reader of the record would look, not inside a script |

**Until this is decided** the skill writes nothing to a pod and invents no manifest. It keeps a lesson's files together and lists each with its path, media type, size and SHA-256, the four facts D37 asks of a file.

**Not decided, in addition to the list above.**

- Whether the list is extended at all, or a lesson stays outside the record as a document about an object.
- Whether a lesson belongs to one object. Many lessons explain an idea and have no object.
- Whether the room should instead show the page on a panel beside the object, which needs a web view in the headset client and none of the fields above.
- Who writes the map from entities to nodes: the modelling skill when it names parts, or the lesson's author afterwards. The converter could write it beside the module if the specification gained a field for it; the tool's schema is upstream's.
- Whether a lesson built from a GLB must name the exact `display` file of an object version, so that the room can refuse to pair a lesson with a mesh it was not made from.

*Evidence for this section.* Read and run on 28 December 2026: the tool at its pinned commit, one lesson built from a hand-written specification, and the page read for what it embeds. For the paragraph added later that day: the converter's tests, its module run under Node with the tool's Three.js, and one draft lesson built round a Sculta bracket; no CAD export was available to convert. Not run: any page in a browser or a headset. Read, not run: the `cad`, `cad-render` and `cad-print` skills as published. Run with a Sculta older than the one the `shapes` module pins: the `sculta` skill's example, for its report and exports.

## Evidence so far

Read on 25 December 2026: the physics provider's README, its skill and motion contract in the consuming project; the six CAD skills as published; VisionTouch's recorded state from October and November (its checkout was not available on this node); nixpilot's README, notices, architecture notes and tree. Run: the shapes engines only. Nothing on this page is built.
