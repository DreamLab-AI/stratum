# Visualize

One command and one staging script for the [visualize](../../skills/visualize/visualize/SKILL.md) skill.

| File | Does |
|---|---|
| `stratum-visualize` | Starts a fixed list of the scripts of a staged Visualize tree, after hashing every file of the tree against the pinned digest and checking that Node is new enough. Reads a binary glTF file and writes its geometry as a module a lesson's scene imports. Lists a lesson folder's files with their digests |
| `stage.sh` | Fetches the pinned source archive, checks its SHA-256, unpacks it without the gallery but for two pictures a tool reads, installs the tool's locked packages and checks the tree that results, file for file |
| `pins.toml` | The release, commit, licence and the three digests: of the archive, of the lock file and of the staged tree |
| `third-party/` | Licence texts that three installed packages and the esbuild program lack |

[Visualize](https://github.com/Aaryan1524/Visualize) 5.0.0 (MIT, Copyright (c) 2026 Aaryan) is an agent skill and a set of Node scripts over Three.js. An assistant writes a lesson as a specification and, for a custom picture, a scene file; the scripts validate it, assemble one offline HTML page and check that page in a headless browser. It is not in this repository, nothing of it is copied here and no file of it is changed: this package starts it as a separate program. The one thing the command does itself is [read a GLB](#a-part-from-a-glb), which the tool cannot.

The pin is the commit that tag `v5.0.0` names, `7acb74bc8aa800a1290f4f4fcf1f7b352c13e29b`, which was also the head of `main` on 26 December 2026.

## What is staged, and what is not

`stage.sh OUT` writes `OUT/lib/visualize` and `OUT/share/doc/visualize/{LICENSE,SOURCE,MANIFEST,third-party/}`.

Sizes are the sum of the files' lengths, in MB of 1,000,000 bytes; a file system will report a little more.

| | Size (MB) | Files | Staged |
|---|---|---|---|
| Source archive, compressed | 136.0 | 1 | Fetched once, checked, not kept |
| Source archive, unpacked | 199.7 | 854 | In part, as the next four rows say |
| `gallery/` (nine published lessons, ten films, the site) and `.github/` (pictures), but for the next row | 83.0 | 115 | No: no tool offered here reads them |
| `gallery/previews/turbofan-studio.webp` and `multiagent-orchestration.webp` | 0.1 | 2 | Yes: `critique look` sets one of them on its sheets as the standard to compare with, and stops without it |
| The tool: scripts, sources, manuals, tests | 4.8 | 526 | Yes |
| `examples/`, which `new-lesson` copies from; almost all of it the recorded narration of the upstream examples | 111.8 | 211 | Yes, unchanged |
| The 32 packages `npm ci --omit=dev` installs on Linux x86-64 | 94.7 | 4,533 | Yes, each checked by npm against the hash in the tool's `package-lock.json` |
| The staged tree: the four rows above | 211.4 | 5,272 | |
| The narrator: the 95 development packages of the lock file, `kokoro-js` 1.2.1 among them, and the voice model | about 450 by the tool's own account, not measured | | No (below) |
| A browser | | | No (below) |

The tree holds native programs for Linux x86-64 (`esbuild`, and the TypeScript compiler the tool depends on). On another architecture npm installs other packages, the tree's digest differs, and `stage.sh` stops: a second pin would be needed, and none was taken.

The packages a lesson page is built from are `three` 0.187.0 and `katex` 0.19.1 (MIT), bundled by `esbuild` 0.28.2 (MIT). The checks use `puppeteer-core` 25.19.0 (Apache-2.0), which drives a browser already installed and downloads none. The other packages are theirs and `typescript` 7.0.2 (Apache-2.0). Every licence in the installed set is MIT, ISC, BSD-3-Clause or Apache-2.0.

Twenty-nine of the 32 packages hold their own licence file under `node_modules`. Three do not: `puppeteer-core` and `@puppeteer/browsers` (Apache-2.0) and `@esbuild/linux-x64` (MIT, whose text is in the `esbuild` package beside it). `puppeteer-core` also contains four libraries of other projects in `lib/third_party`: rxjs (Apache-2.0), mitt, parsel-js and urlpattern-polyfill (MIT); each of those files begins with its own licence and copyright lines. The `esbuild` program is built with Go 1.26.5 and contains Go's runtime and library (BSD-3-Clause), whose notice esbuild's packages do not carry. [`third-party/`](third-party/README.md) holds the texts the packages lack, Go's among them, each fetched from its project's own publication and checked, with where it came from. `stage.sh` copies them to `OUT/share/doc/visualize/third-party/` and `stratum-visualize notices tree` prints them with esbuild's. Whoever passes the tree on passes those on with it.

## Stage it

```sh
sh stage.sh "$OUT"
sh stage.sh "$OUT" /path/to/visualize-archive.tar.gz   # an archive fetched earlier
cargo build --release --locked
```

`stage.sh` needs `curl`, `tar`, `sha256sum`, `awk`, `find`, `sort`, `node` and `npm`, and stops below Node 24 unless `VISUALIZE_UNSUPPORTED_NODE=1` is set. It contacts `codeload.github.com` for the archive and `registry.npmjs.org` for the packages, at build time only, over HTTPS and following redirects only to HTTPS. It runs no package's install script. It works with umask 022 in a folder inside `OUT`, npm's cache included, and moves the tree into place only when everything has been checked: a run that fails removes that folder and leaves `OUT` as it found it (a tree with the wrong digest leaves only its manifest, as `OUT/MANIFEST.refused`, to compare; a later run that succeeds removes it), and nothing is written outside `OUT`. It refuses an `OUT` that already holds a tree.

**What is checked, and when.** `stage.sh` writes `MANIFEST`: one line for each of the tree's 5,272 files with its SHA-256, in byte order of path, then one for each of its four symbolic links (npm's `node_modules/.bin`) with its target. So that each line reads one way only, a name with a backslash, a line feed or a carriage return, and a link whose target has two spaces together, stop both `stage.sh` and the launcher; the pinned tree has none. The SHA-256 of that list is `tree_sha256` in `pins.toml`, and `stage.sh` stops if the tree it made has another. npm's own record `node_modules/.package-lock.json` is removed first, so that the tree does not depend on npm's version; thirteen stagings here and two by a reader agreed file for file (the present pin differs from the first only by the two pictures). One further run did not: npm had left out `@esbuild/linux-x64`, an optional package, without reporting an error, and the check stopped it. npm treats a failed fetch of an optional package that way (whether that was the cause was not established), so a run that stops here with lines missing from `MANIFEST.refused` is to be repeated. The launcher has the digest compiled in. Before `notices`, `manual` and every tool, and in `info`, it walks the tree, hashes every file and compares: a changed, added or missing file or link anywhere, `node_modules` included, is refused, and nothing of the tree is run or printed. That costs about one second a run (1.0 to 1.1 s here for the 211 MB, against 0.2 s for the script alone). Not covered: file modes, empty folders, Node itself and the browser, and any change made after the check while a tool runs. So keep the tree read-only all the same; [below](#what-it-reaches-and-what-it-writes) says what else the command does about writes, and what it cannot.

Put the command on the workspace image's `PATH` and the tree beside it:

```sh
stratum-skills bundle --binary target/release/stratum-visualize ...
```

```dockerfile
COPY visualize /usr/local/lib/visualize
```

The command looks for the tree at `../lib/visualize` relative to its own real path, so that line suits a command in `/usr/local/bin`. For any other place set `VISUALIZE_HOME` in the image. Keep the tree read-only. Run as intended the tools write nothing into it, and the command refuses every place to write that it can read from the arguments and finds inside the tree; it cannot stop the code of a lesson from writing there, so the file system has to. [The builder page](../../docs/crates/stratum-skills.md#optional-workspace-commands) has the rest of the `bundle` command.

**The image must also have Node 24 or newer.** Visualize declares it and runs TypeScript through Node directly. The command refuses an older Node. It starts `node` from `PATH`, or the program `VISUALIZE_NODE` names; that variable chooses the program and is trusted as the caller's own choice. `VISUALIZE_UNSUPPORTED_NODE=1` lets one try, with a warning on every run; that is how the check below was made, on Node 22.23.3, and it is not a supported way to run a workspace.

**A browser is the administrator's choice.** The tool's `critique` and `check-studio` start Chrome or Chromium through `puppeteer-core`, from `CHROME_PATH` or one of `/usr/bin/google-chrome`, `/usr/bin/google-chrome-stable`, `/usr/bin/chromium` and `/usr/bin/chromium-browser`. Nothing here installs one. Without one, pages still build and the static check runs; the two browser tools stop with the tool's own message, and a lesson with a hand-written scene can be built only as a preview, because `--strict-visual` waits for a record that its picture was looked at. Whether headless Chromium starts inside a hardened workspace container was not tested.

**Narration is not published.** It is held on three points, each for the owner to decide:

1. *A download at run time.* `studio-voice.mjs` calls `KokoroTTS.from_pretrained("onnx-community/Kokoro-82M-v1.0-ONNX", { dtype: "q8" })`, which fetches the model from `huggingface.co` on first use at whatever the repository's `main` then is: `onnx/model_quantized.onnx`, 92,361,116 bytes, SHA-256 `fbae9257e1e05ffc727e951ef9b9c98418e6d79f1c9b6b13bd59f5c9028a1478` at revision `1939ad2a8e416c0acfeecc08a694d14ef25f2231` on 28 December 2026. Nothing may be fetched at run time from a third party without the member's choice, and staging the model at a pinned revision would need a change to how the tool loads it.
2. *A licence label that is not the whole story.* The model card and `kokoro-js` say Apache-2.0. `kokoro-js` depends on `phonemizer` 1.2.1, labelled Apache-2.0, whose package is a build of eSpeak NG, which is GPL-3.0-or-later; the package carries no GPL text and no source. That may be distributable with the source provided, as Sculta is here, but nobody has done that work.
3. *An install script.* `onnxruntime-node` 1.21.0 has one. The tool installs with scripts off and the narrator was not run here in that state.

The model was not downloaded. A member who already has a `voice.json` can pass it to `spec build --voice`; that path was not run either.

## Use

```sh
stratum-visualize info
stratum-visualize spec build lessons/winch/winch.spec.json --strict-visual --out lessons/winch/lesson.html
stratum-visualize files lessons/winch
stratum-visualize glb convert lessons/winch/drum.glb --out lessons/winch/drum.part.mjs
```

| Form | Does |
|---|---|
| `info` | Prints the pin, where the tree is, the Node version, whether a browser was found, and the tools. Exits 1 when the tree or Node is unusable |
| `TOOL [ARGUMENTS]` | Starts `scripts/TOOL.mjs` of the staged tree with Node, in the current directory, and becomes it: the exit status and output are the tool's. Node inherits the caller's environment except five variables, which are removed: `NODE_OPTIONS` and `NODE_PATH` (they load modules the caller names), `NODE_COMPILE_CACHE` (Node writes compiled code to that folder and later runs it from there), `NODE_V8_COVERAGE` and `NODE_REDIRECT_WARNINGS` (they write files where they say) |
| `manual [NAME]` | Lists the upstream manuals in the tree (`SKILL`, `references/*`, `docs/*`), or prints one |
| `notices` | Prints the licence texts that go with a lesson: Visualize, Three.js, KaTeX and the five bundled fonts (SIL Open Font License 1.1) |
| `notices tree` | Prints the licence texts that go with the staged tree and that its packages lack |
| `files FOLDER` | Prints, as JSON, each regular file directly in a lesson folder with its path, media type, size and SHA-256. Hidden files, links and subfolders are left out. A `.glb` is listed as `model/gltf-binary` |
| `glb inspect FILE.glb` | Prints, as JSON, what a binary glTF file holds: size, triangles, each placed mesh, each material, what would be dropped. Writes nothing. [Below](#a-part-from-a-glb) |
| `glb convert FILE.glb --out NAME.part.mjs` | Prints the same report and writes the file's geometry as a JavaScript module for a lesson's scene |

The tools are `inspect-lesson` (with `--topic` only), `new-lesson` (with `--dir` only), `spec`, `evidence-sources`, `export-check`, `critique`, `check-studio` and `studio-review`. Their arguments are the upstream scripts' own.

| Not started | Why |
|---|---|
| `setup` | It runs `npm ci` at run time. Staging does that once, when the image is built |
| `studio-voice`, `voice`, `check-voice` | Narration, above |
| `publish`, `check-commons`, `build-site` | They prepare or open a pull request against the upstream repository with the member's GitHub login |
| `live`, `check-live` | They start a web server on the loopback address and open a browser |
| `mcp-server` | A read-only server over the tool's lesson catalogue. That catalogue reads `gallery/catalog/`, which is not staged (of the gallery only two pictures under `gallery/previews/` are), and the tool's own `dist/`, which a read-only tree does not have |
| `studio-usage` | It reads another assistant's session logs under the home directory and prices them at one provider's rates |
| Every other script | Not part of making a lesson: the pull-request map, the plain Studio scaffold, the older drawing tools, the project's own release checks |

`new-lesson` without `--dir` would write into the tree; `inspect-lesson` without `--topic` would read the missing catalogue. For these two tools the command reads the arguments as the scripts' own parser does (Node's `parseArgs`) and refuses, before the tree is looked at and before Node starts, anything it cannot be sure of:

- `new-lesson` with a name needs `--dir FOLDER` or `--dir=FOLDER`, with a folder that is not empty text; the last `--dir` counts, as it does upstream. With no name, or with `--help`, the script lists its examples and writes nothing, and is passed on.
- `inspect-lesson` needs `--topic QUESTION` or `--topic=QUESTION`, and takes no lesson id and no `--include-dist`.
- `--` is refused for both. Upstream reads what follows it as names, so `-- --dir` would not be the option; rather than judge what follows, the command does not accept it.
- A value written apart from its option may not begin with `-` (upstream's parser refuses that too); write `--dir=-odd` for one that does. Options the script does not have are refused.

The other tools' arguments are not parsed, but every place a tool is told to write to is looked at once the tree is found, and the tool is not started when one of them is refused:

| Tool | Places checked |
|---|---|
| `new-lesson` | `--dir` |
| `spec` | `--out` (`build` and `edit` write there; the other subcommands, `review` among them, print) |
| `critique` | `--out` (`look` writes its rounds there; `judge` reads) |
| `check-studio` | `--shots` |
| `studio-review` | `--out` (the script writes nothing; its brief names this as where the reviewer writes) |
| `evidence-sources` | the file after `--ready`, `--recheck` or `--picture`, because the script writes its record back into that file |
| `export-check`, `inspect-lesson` | none: they write nothing |
| every tool | `TMPDIR`, `TMP` and `TEMP`, where Node and a browser put temporary files |

Every `--NAME VALUE` and `--NAME=VALUE` on the line counts, wherever it stands, which is wider than the scripts' own parsers. A place is refused when:

- it contains a `..` component. Node removes `..` from the text of a path while the file system follows links first, so the two can disagree about where such a path leads; a reader showed that with `--dir nonexist/../../…`. Write the path without it;
- made absolute from the current directory, with the links in its existing part followed, it lies inside the tree's real path;
- part of it is a link that leads nowhere, since a write through such a link creates its target;
- it is a file that already exists under more than one name. A hard link has no target to follow, so the command cannot tell whether its other name is in the tree, and refuses every such file; copy it first;
- it is not valid UTF-8, since Node would read it as another name. That one is refused before the tree is looked for.

Reading from the tree is not restricted: `spec build` on one of its `examples/specs/` with `--out` elsewhere is the ordinary case.

**What this cannot bound.** A lesson's scene file and the expressions in its specification are code that the tools run under Node, and a browser runs the page: such code can write wherever the member can, whatever the arguments say. The checks are also made before the tool starts, so a path can be changed between the check and the write. And the command knows the tree by one real path: a second path to the same files, such as a bind mount or another alias of the folder, cannot be detected, and a place named through it is not refused. Those are the reasons the tree must be read-only in the image; the checks stop mistakes and the cases above, not a hostile lesson.

## A part from a GLB

Visualize loads no mesh. A scene is code that builds Three.js objects, and the tool's bundler (`src/spec/compile.mjs`, `sceneBundle`) takes the scene file, the files it imports from its own folder, the tool's engine and the staged packages. It sets no loader for any other kind of file, so a scene that imports a `.glb` stops the build with esbuild's `No loader is configured for ".glb" files`, and upstream has no hook for outside geometry at the pinned commit, which was still the head of its `main` on 28 December 2026. Until this change a lesson about a part made by the `cad` or `sculta` skill was redrawn by hand.

`stratum-visualize glb` does the reading in this command and leaves the tool as it is:

```sh
stratum-visualize glb inspect bracket.glb
stratum-visualize glb convert bracket.glb --out bracket.part.mjs [--file-unit m|mm] [--file-up y|z] [--large]
```

`convert` writes one JavaScript module beside the scene. It holds the part as data, with each mesh's positions, normals and triangle indices as base64 text that becomes typed arrays when the module loads, and one function, `build`, that makes a `THREE.Group` of them. The scene imports it as it imports any file of its own:

```js
import part, { build } from "./bracket.part.mjs";
const model = build({ size: 4 });
```

The tool's bundler then puts that text into the page with the rest of the scene. No loader runs in the page, nothing is fetched when it opens, the content security policy is unchanged, and no file of the staged tree is touched or added to. The module imports seven names from `three`, which the bundler resolves to the staged copy the scene itself uses, so the page still holds one Three.js.

**Why not Three.js's own loader.** The staged tree does hold `three/examples/jsm/loaders/GLTFLoader.js` (0.187.0, MIT, under the licence file the package already carries), and a scene could embed a GLB as text and parse it there. That was not chosen. The loader works asynchronously, and the tool compares a scene's parts with the specification as soon as `mount` returns. By its source it reads textures through `blob:` addresses with a fetch, which the page's `connect-src 'none'` is there to forbid; that was read, not tried. Draco and meshopt files would need decoders the page cannot load. And a file from anywhere would be parsed in the reader's browser, where nothing can refuse it, instead of here, where a bad file ends in a message before any lesson is built.

**How a file is read.** In four steps, each of which can refuse the file.

1. The container is split by this command: the twelve-byte header (the mark `glTF`, version 2, a length of at least 12 and at most the file's), then each chunk's length against what is left. The first chunk must be JSON; a second of binary data is the buffer; any other is skipped, as the format says.
2. The JSON is walked once without being kept, and counted against the ceilings below. Only then is it handed on. The parser that follows builds a structure for every entry, many times the size of the text that asked for it: twenty-one million empty nodes in 63 MB took 4.5 GB before this step existed, and 63 MB now, which is the file.
3. The `gltf` crate (1.4.1, MIT or Apache-2.0; built without its `import` feature, so it reads no address and decodes no image, and with `extras`, so that an `extras` of any JSON type is read past; the same feature makes custom vertex attributes whose names start with `_` readable, and they are reported as "other vertex attributes" and not carried) parses the JSON and validates it.
4. The vertex data is read by this command with checked arithmetic.

The crate panics on two kinds of bad file, and neither reaches it now. Its container reader (`gltf` 1.4.1, `src/binary.rs` line 252) subtracts 12 from the header's length field unchecked, so a length below 12 panics in a build with overflow checks; that reader is no longer used, which is why step 1 is here. And `gltf-json` 1.4.1 (`src/mesh.rs` line 151) indexes the accessors with a primitive's `POSITION` before checking it; that index is checked first. Two is enough to stop trusting the rest one at a time, so there are two more defences. `glb::read` runs the whole reading inside `std::panic::catch_unwind` and turns a panic into a refusal that says the reader failed and asks for the file. The panic's own line (`thread 'main' panicked at …`) still reaches standard error first, from Rust's default hook, with the refusal after it; what it borrows is the file's bytes and what it returns is owned, so nothing is left half-changed. The command is not built to abort on a panic, which would defeat this. And a test damages two good files six thousand ways from a fixed seed (header words, chunk lengths, places in the JSON given other values, removed, doubled or swapped) and fails if any answer is that refusal; with the `POSITION` check taken out, it fails on its eighty-fifth file. A second test shortens a good file to every length, alters every byte of its JSON and replaces every number in it by a huge one.

| | Carried | Not carried |
|---|---|---|
| Geometry | Triangles; normals where the file has them, turned with the part; each node's placement applied to the vertices, a mirrored one with its triangles turned back outward | Lines, points, strips and fans; tangents; morph targets (the base shape is carried); vertices are not merged and nothing is made coarser |
| Names | Each node's name as the mesh's id, or `node-N`; the node's number; material names; all in a safe alphabet ([below](#names)) | The tree itself: an assembly arrives assembled and flat. Any character of a name outside that alphabet |
| Looks | Base colour factor (linear), metalness, roughness, opacity for a blended material, double-sidedness. A factor outside glTF's range of 0 to 1 is brought to the nearer end, and the report says so | Every texture and texture coordinate, vertex colours, emission, the alpha cut-off of a `MASK` material (drawn opaque), and every material extension: transmission, clear coat, index of refraction, anisotropy. Glass arrives opaque |
| Motion | The pose the nodes are written in | Animations, the CAD toolchain's configuration sequences among them, and skins |
| Scene | | Cameras and lights |

**Refused**, with the reason and nothing written: a file that is not a GLB container (a `.gltf` with files beside it is not self-contained); any buffer with a URI, a data URI included, and any image at an address; `KHR_draco_mesh_compression`, `EXT_meshopt_compression`, `KHR_meshopt_compression` and `KHR_mesh_quantization`, used or required; any other required extension that is not one of looks or lights; positions or normals that are not 32-bit floats; a sparse accessor; a skinned mesh; an accessor, view or buffer that points outside the file's data; an index past the vertices; a coordinate or a material factor that is not a finite number; nodes that are not a tree; a scene with no triangle, and then the message says what the file does hold (strips, fans, lines or points).

**Ceilings.** Every one is a field of `glb::Limits`, and a file over any of them is refused with the figure.

| What | Most | Why that figure |
|---|---|---|
| The file | 64 MiB | A million triangles with normals and no shared vertices are 36 MB |
| Its JSON chunk | 16 MiB | Sculta's two-part scene has 1,808 bytes of JSON, 770 for the second part; 2,000 parts at several times that are a few megabytes. No CAD export was measured |
| Values in the JSON, of any kind and at any depth | 1,000,000 | A placed mesh with its node, accessors and views is some sixty values, so 2,000 are about 120,000 |
| Nodes | 20,000 | Ten for each mesh that can be carried |
| Mesh definitions, and primitives over all of them | 20,000 each | The same |
| Materials | 2,000 | One for each mesh that can be carried; each is listed in the report |
| Accessors, and buffer views | 50,000 each | Three for each primitive, and two for each animation sampler, which are read past |
| Triangles carried | 1,000,000, and three vertices for each | Counted before anything is copied, so that one mesh placed many times cannot grow past them |
| Placed meshes carried | 2,000 | Each is a draw call in the page |

Each mesh definition is sorted once into the primitives that are carried and those that are not, so a node costs nothing for the second kind, and every primitive taken from a node ends in a mesh or in a refusal. Before that, every node walked every primitive of its mesh: 30,000 nodes sharing 30,000 point primitives, a 1.7 MB file, took 64 seconds. That file is now refused for its node count in 0.01 s, and the same shape at the ceilings (a test) is answered at once. One bounded slow path remains. Every placed mesh walks all the attributes of its primitive (`src/glb.rs`, lines 1044 to 1055) to say which kinds are dropped, so a file made for it, 11.9 MB with 2,000 nodes sharing one primitive of 600,000 `TEXCOORD_n` attributes, takes about 32 seconds in a release build. The ceilings bound it: about 45 seconds at a full 16 MiB of JSON, by proportion. Collecting the kinds once for each primitive when the mesh definitions are sorted would remove it; that is not done here. The report is bounded by these figures too: at most 2,000 meshes and 2,000 materials are listed, a name is cut at 96 characters, twelve extensions are named and the rest counted, and a message that quotes the file is cut at 120. With the ceilings in place the worst peak found, over fifteen files made to sit just under them, was 106 MB; a million triangles peak at 171 MB and take 0.4 s.

The module itself is held to 2 MiB (2,097,152 bytes) unless `--large` is given, then to 32 MiB. The lower figure is the tool's: `lessonFiles` in its `src/evidence/picture.mjs` leaves a lesson file over 2 MiB out of the mark that ties "somebody looked at this picture" to the files it was a picture of, so a larger geometry file could change without that record going stale. The Sculta example below is 45 bytes of module for each triangle, so 2 MiB is about 45,000 triangles of that kind. There is no decimation. Making a mesh coarser changes the part, and no crate was evaluated for it in this change, so a part that is too heavy is exported again, coarser, by the skill that made it. Sculta's segment counts allow that. The `cad` exporter's default mesh is already its coarsest (its options only make a file finer), so a CAD model over the ceiling at the default mesh is converted with `--large`, or the lesson is made about a smaller model. The report gives a hint over 100,000 triangles, the frame budget [D37](../../docs/design/object-room.md) states for the headset.

**Units and axes.** glTF states metres, Y up, right-handed, and Three.js is Y up as well, so a conforming file is carried as it is and the module is always in metres with Y up. CAD here works in millimetres with Z up; the conversion is the exporter's, and both exporters make it: the `cad` skill's reference says its GLB is "glTF 2.0, Y up, in metres", and Sculta's example bracket, written in millimetres with Z up, came out 0.06 by 0.005 by 0.04 with its thickness on Y. The command cannot tell a wrong file from a small part, so it guesses nothing. `--file-unit mm` and `--file-up z` are for a writer that did not convert; the report prints `size_mm` for comparison with the known size, and says so when the longest side is 5 m or more.

**Where it writes.** One file, `--out`, which must end in `.mjs`, must not exist, may be given once, and is checked against the staged tree as every other place to write is ([below](#use)) when a tree is found. `glb` needs neither the tree nor Node, and does not hash the tree, because it runs nothing of it. The module records the GLB's name without its folder, its length and its SHA-256.

<a id="names"></a>**Names.** A node's name, a material's, the file's `generator` and the GLB's own file name are the only text of the file that enters the module, and each is first reduced: letters and digits of any script, the space and `-`, `_`, `.`, `/` are kept, every other character becomes `_`, and the name is cut at 96 characters. A mesh's id is its node's name so reduced, or `node-N`; a mesh with several primitives adds `.P`; an id already taken adds `-nN`, the node's number, and after that a count. The same file always gives the same names, and the report lists every name that was changed under `renamed`, with what the file had. The alphabet is about text, not meaning: ids such as `__proto__`, `constructor`, `..` and `/` pass it. They are harmless as the string values they are in the module, but a scene that uses ids as the keys of a plain object should use a `Map`. The reason is the tool's bundler, not this command's output. The module writes its strings as JSON with `<` escaped, but esbuild prints every string again in its own way, with `<` restored, and escapes only `</script`. A node named `<!--<script>` therefore left the page's one script never closed: a dead page, though nothing of the name ran, and `export-check` did not notice. The first version of this text said no name could end a script, which was true of the module and not of the page. Reducing the names at the source does not depend on what any later printer escapes. A test builds a lesson with such names in the staged tool and reads the page's script elements as the HTML standard's tokenizer does; a second reading of that page with the `parse5` parser, by hand, found one script, closed, and no parse error.

**A sample.** The `sculta` skill's example bracket (604 triangles, 592 vertices) is an 18,900-byte GLB and, converted under the name `bracket.glb`, a 27,192-byte module (the file's name is in the module, so another name gives a few bytes more or fewer). A lesson scaffolded from the tool's `zipper` example with its scene replaced by one that shows the bracket built, as a draft, to one page of 1,095,050 bytes; the same scaffold with the scene it came with is 1,117,147. Under Node with the staged Three.js the module's `build` gave a part of 11,622.761 cubic millimetres where Sculta reports 11,622.762, with every normal facing the way its triangle is wound.

**Not done, and not checked.** No converted part has been seen rendered. This node has no browser, and the one browser its tools can drive runs on another machine and cannot open a file here (`net::ERR_FILE_NOT_FOUND`); the page was not served or sent anywhere to get round that. A lesson with a hand-written scene builds only as a draft without a browser, so the tool's `export-check` reports that page offline-safe, privacy-clean and of the right digest, gives one warning, `MISSING_EVIDENCE`, which the draft scaffold earns by embedding no evidence block, and refuses the page with one error, `SPEC_PREVIEW`: it is a draft. CI runs no `cargo deny` or other audit over this package's lock file; run by hand on 28 December 2026 with cargo-deny 0.22.3 and the repository's own `deny.toml`, it answered `advisories ok, bans ok, licenses ok, sources ok`. No GLB from the published CAD toolchain was available: what that exporter writes is taken from its skill's reference, and whether it lists its material extensions as required was not seen (they would be accepted, and dropped, either way). The Sculta used was 0.4.8-dev, older than the 0.5.1 the `shapes` module pins. `--file-up z` and `--file-unit mm` were tried on test files only. The module's code assumes a little-endian machine and stops with a message on any other.

## What it reaches and what it writes

The command opens no socket. The scripts it starts were read for network use: apart from the refused ones, none makes a request, and the browser tools load the page from its file. A browser is its own program and may make requests of its own; that was not observed, for want of one. The tool has no telemetry and no update check. `new-lesson` also writes `.studio-timer.json` in the lesson folder, a start time for the usage receipt that is not offered here.

A scene file and the expressions in a specification are code. The tool bundles the scene into the page and evaluates the model under Node, with the member's permissions. This command adds no sandbox.

The tool's output still speaks of its own layout: after a build it suggests `studio-voice.mjs`, which is refused here, and `new-lesson` prints `node …/scripts/spec.mjs` lines and points at the upstream `SKILL.md`. The skill tells the assistant what to run instead.

A built page was read for what it loads: no `src` or `href` to another origin, no stylesheet import, no `fetch`, worker or socket, fonts as data, and a content security policy of `default-src 'none'` with `connect-src 'none'`. That policy stops loading and fetching; it does not stop a script from navigating the window to another address, so a scene from someone else is to be read before it is built. It does not carry the licence notices of what it embeds, which is why `notices` exists.

## Tests

```sh
cargo test --locked                                               # needs neither the tree nor Node
VISUALIZE_HOME="$OUT/lib/visualize" cargo test --locked -- --include-ignored   # also drives the staged tool: needs Node 24
```

The second line needs Node 24 or newer on `PATH`; with an older one add `VISUALIZE_UNSUPPORTED_NODE=1`, which is how it was run here. Twelve tests need the staged tree and Node and are marked ignored, so CI reports them as not run. One of them copies the tree to a temporary folder and changes the copy, and in an unoptimised build the twelve take about six minutes, most of it hashing. CI builds, lints and runs the other 52 and one documentation example; it does not stage Visualize.

The GLB tests make their own files: the JSON is written in the test and wrapped in a container by the `gltf` crate, and no model of anyone else's is in the repository. They cover a plate read with its size, name and colour; placements down a tree, a mirrored one included; a file in millimetres or with Z up; thirty-two kinds of file that are refused, each with its reason; the ceilings; what is dropped and said to be; the module decoded back to the same numbers; names that try to end a script, a string or a comment, and what becomes of them; a container whose lengths are wrong; a damaged file at every length, and six thousand damaged another way; many nodes sharing many primitives, within a time; each ceiling on the JSON; a material with factors out of range or not finite; strips, fans, lines and points; and where `convert` may write. The three ignored ones run the written module under Node with the staged Three.js and measure the part it makes, build a draft lesson round it, after which the tree must still verify, and build a lesson whose names would have broken the page.

The tests cover the two faults a reader found in the first version: every shape in which `--dir` or `--topic` is on the line without being the option (after `--`, without a value, with a flag as its value, overridden by a later empty one), and a tree that is not the pinned one (a made-up folder with the right layout; a copy with a script edited, a file added, a package file edited, a script missing, a script replaced by a link to the same bytes). They also cover what a second reader found: a folder named through `..` behind one that does not exist, absolute and relative, and each tool's place to write named inside the tree, after which the tree must still verify; and what a third found, a second name (hard link) for a file of the tree.

**Checked by hand on 28 December 2026**, Linux 7.3 x86-64, Node 22.23.3 with `VISUALIZE_UNSUPPORTED_NODE=1`, no browser:

- `stage.sh` twice into fresh folders, once from a saved archive and once downloading: the two results were identical file for file, with the pinned digest. Its refusals: Node too old, a wrong archive (nothing left behind), an `OUT` that holds a tree, a tree with another digest (only `MANIFEST.refused` left, and removed by the next good run).
- All thirty-three tests, the nine ignored ones included; the tree had the same digest afterwards.
- The upstream project's own tests on the whole archive with the staged packages: 1,322 tests, 1,320 passed, and the two that failed stopped at "Chrome or Chromium not found".
- A hand-written two-step lesson on a hand winch's gears, built twice from separately unpacked trees to the same 1,034,727 bytes; `export-check` reported no error; the page was read for outside references and had none.
- `new-lesson` into a fresh folder and a draft build of the result.

**Checked later that day, for the GLB reading** (version 0.2.0), same machine, Node and lack of a browser: all 64 tests and the documentation example, the twelve ignored ones included, with the tree at the pinned digest afterwards; the sample above; and the scene lines the skill gives, run under Node with the staged Three.js on a two-part Sculta scene. It was read once by someone else, who found two blockers, both in how a bad file is survived (the container panic and the time taken by shared primitives above), and whose 1,493 made files, 763 fuzzed ones and thirteen files made to exhaust time or memory were run again afterwards: none ends in a panic or in the reader's own refusal, and the times and peaks are those given above. A second reading, of the answers, found no blocker, and measured peaks of 103 MB and 170 MB where 106 and 171 are given above; what it noted is among the open points in [the add-ons design](../../docs/design/addons.md).

**Not checked:** Node 24; any page seen in a browser; `critique`, `check-studio` and `studio-review` beyond their refusal to start without a browser; a finished build of a lesson with a hand-written scene; a workspace image; aarch64; `stage.sh` with any npm but 10.9.9. The tool's 526 files were not read in full: the scripts were searched for network, subprocess and home-directory use, and the ones offered were run.

**Read by someone else** three times on 28 December 2026. The first reading found four faults (the two above, the licence files three packages lack, and wording in the skill that followed the tool's manual) and they were corrected the same day. The second confirmed the tree check, the licence texts and the rewritten wording, and found one further way past the `new-lesson` folder check (`..` behind a folder that does not exist) and one sentence here that claimed more than was checked; both were corrected. The third found no blocker. It tried each tool's place to write (in the tree, through links, through `..`, with the option repeated, from a working directory inside the tree) and the temporary-folder variables, all refused with the tree still verifying; it staged twice to the pinned digest, compared Go's licence with its source and looked at the two staged pictures. Its notes, the hard-link case among them, are answered in this change together with a rebase, which the same reader then checked in a fourth pass (the hard-link refusal tried on every checked option, a fresh staging to the pinned digest, the counts against the tree) and found no blocker.

Preparing the second correction also showed that `critique look` reads two pictures from `gallery/previews/`, which was not staged; those two now are. `critique` has still not been run, for want of a browser.

## Licence

`AGPL-3.0-only`. See `NOTICE` for Visualize's licence and how it is obtained.
