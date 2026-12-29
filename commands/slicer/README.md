# Offline print preparation

The [cad-print workflow](../../skills/printing/cad-print/SKILL.md) uses a Linux workspace tool, `stratum-slice`, independent of any CAD engine. It accepts an existing mesh or a 3MF file. A member can inspect presets, prepare settings or slice in a workspace without printer access. Keep that workspace isolated from devices and networks. Only use reviewed profiles and trusted models. OrcaSlicer is a native application and printer instructions can be embedded in inputs.

## Provision a toolchain

Build the Rust command with `cargo build --locked --release` and include stratum-slice in the workspace PATH. The optional toolchain also needs `orca-slicer` on PATH with working runtime libraries, plus the full matching JSON vendor tree. The tested combination used the x86-64 Linux build of [OrcaSlicer 2.5.4](https://github.com/OrcaSlicer/OrcaSlicer/releases/tag/v2.5.4) and its [tagged source profiles](https://github.com/OrcaSlicer/OrcaSlicer/tree/v2.5.4/resources/profiles). The AppImage alone contains compressed vendor caches. The selector indexes JSON, so stage the profiles separately.

For a trusted toolchain build with GNU utilities, start in a new directory containing the reviewed release source checkout at OrcaSlicer and the release AppImage. The following checks the exact release inputs used for the integration test. The profile digest covers sorted relative paths and file contents.

```sh
set -eu
echo 'aea86c5739040cec064a9e39b60ed3ac2eaa9e8955d2f5a72a2dc021cb91f594  OrcaSlicer_Linux_AppImage_Ubuntu2404_V2.5.4.AppImage' | sha256sum --check
export ORCA_PROFILES="$PWD/OrcaSlicer/resources/profiles"
digest=$(cd "$ORCA_PROFILES" && find . -type f -name '*.json' -print0 |
  LC_ALL=C sort -z | xargs -0 sha256sum | sha256sum)
test "${digest%% *}" = 48f4b343f0c6c005da6e21f27ad260ac811670dde58fdf4fa612010c96188512
```

Install a working headless OrcaSlicer package or extract the verified AppImage on the image builder with `--appimage-extract` and supply its library dependencies, including WebKitGTK 4.1 and OpenGL. Check `orca-slicer --help` inside the intended runtime. For a Stratum workhorse toolchain image keep the executable closure within the imported paths and place the read-only vendor manifests and directories under /opt/stratum/bin/orca-profiles. The selector also accepts ORCA_PROFILES or one or more explicit `--profiles` directories. The first directory is the complete release tree. Do not add a member’s private overrides to the image. Keep upstream licence and source obligations with the chosen distribution.

## Build a print worker

Start with a workspace image you can already build ([deploy/README.md](../../deploy/README.md#workhorse-toolchain-images)) and the verified inputs above. Use GNU utilities, patchelf and a trusted x86-64 Linux library set. Prepare a private builder directory named by `ORCA_RUNTIME`.

| Directory | Contents |
|---|---|
| `squashfs-root/` | Extract the verified AppImage with `--appimage-extract`. Keep its original bin, resources and lib/orca-runtime trees intact. |
| `profiles/` | Copy the complete tagged resources/profiles tree. The stage selects only JSON files. |
| `lib/` | Supply reviewed runtime libraries under their loader names. Use regular shared library files or links into the Nix store. Include dependencies such as GTK 3, WebKitGTK 4.1 and the C++ runtime. |

Set `STRATUM_ORCA_LOADER` to the Nix glibc `lib/ld-linux-x86-64.so.2` for this runtime. Use its `--list` command on `squashfs-root/bin/orca-slicer` with `LD_LIBRARY_PATH="$ORCA_RUNTIME/squashfs-root/lib/orca-runtime:$ORCA_RUNTIME/lib"` to check dependencies. Supply libraries from approved packages on the builder. The stage checks the application and profile digests and copies the Nix closure. It writes no checksum list; record the staged files in your own release checksums. The operator is responsible for approving the extra libraries and retaining their notices.

From this directory, stage the print layer into the workspace image's build context (`$CONTEXT` below: the `--out` directory of `stratum-skills bundle`). The third argument is the `stratum-skills` binary, which lists the Nix closure to copy.

```sh
cargo build --locked --release
bash stage-worker.sh "$CONTEXT/orca" "$ORCA_RUNTIME" "$(command -v stratum-skills)"
```

The script checks the extracted application and the profile tree against the digests of the 2.5.4 release, copies the runtime closure and writes an `orca-slicer` launcher that alone sets the extra library paths. Append [`Dockerfile.worker`](Dockerfile.worker) to the workspace image's Dockerfile and build with `$CONTEXT` as the context; it runs with no network and fails unless `orca-slicer --help` reports 2.5.4. Put `stratum-slice` on the image's `PATH` as for any other command ([the builder page](../../docs/crates/stratum-skills.md#optional-workspace-commands)). The print layer is independent of the CAD layer and can be used with or without it.

## Verify the release

Run the checks in this directory with the release profiles available via ORCA_PROFILES.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked -- --include-ignored
```

The real slicer test uses a synthetic 40 × 20 × 6 mm plate (`tests/plate.stl`). It compares all effective settings with a direct [CLI](https://www.orcaslicer.com/wiki/cli/cli_mode) run, checks for 30 layers, rejects a mismatched process, protects existing output and checks a private process override. Plain `cargo test` runs the profile tests and compares plates in archives that it builds in memory; only the ignored test reads an archive that OrcaSlicer wrote. Version 0.1.2 has not been run with OrcaSlicer.

## Review the output

Run the commands in [the member guide](../../skills/printing/cad-print/SKILL.md). The selector follows parent and include chains to inspect declarations, refuses a name carried by two equally near files, and checks explicit material restrictions. It refuses unknown material conditions, missing compatibility declarations, printer connection fields and nonempty post-processing hooks. A process that declares only `compatible_printers_condition` is passed to OrcaSlicer without that condition being evaluated here. A duplicate name nearer the chosen printer's file, normally in its vendor directory, is selected without warning, so a private preset that reuses a release name is not selected: give it by JSON path. `orca-slicer` is found on the inherited `PATH` and inherits the environment apart from the home, display and session-bus settings, so nothing in this tool blocks the network; that rests on the offline workspace. Original system files and selected private overrides go to OrcaSlicer for native settings resolution. It runs with temporary configuration and a separate home.

Each job needs a fresh destination under an existing writable directory. The helper stages results beside that destination and publishes them only after the command succeeds. Printer, process and numbered filament JSON files are inspection copies of the declared fields. **settings.json is authoritative for the resolved settings.** The slicer also writes result.json. Review any warnings. With `--model` the command checks that each archived plate’s G-code matches its standalone file byte for byte. The output is for human review. No printer is selected or contacted by this tool.

The workflow and profile resolution logic derive from the MIT-licensed print skill of text-to-cad v0.11.8 (Thompson Labs LLC). The upstream notice is in LICENSE-UPSTREAM. The application and vendor profiles are separate build inputs.
