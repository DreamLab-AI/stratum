# Offline CAD for Stratum workspaces

Use this optional toolchain for project-owned Python models. The member runs trusted code in an isolated workspace. The engine can read anything accessible to that user, so it belongs in the workspace with the project. Do not share a server or cache across members or expose the local viewer. A toolchain installation gives no access to a machine, printer or other member’s files.

| Workflow | Example output |
|---|---|
| [CAD](../../skills/cad/cad/SKILL.md) | Parametric model, STEP, STL, GLB and inspection snapshot |
| [Drawings](../../skills/cad/cad-drawing/SKILL.md) | Dimensioned PDF derived from that model |
| [Structural analysis](../../skills/cad/cad-fea/SKILL.md) | CalculiX results, stress and displacement plots |
| [PCB](../../skills/cad/cad-pcb/SKILL.md) | KiCad design rule report |
| [Robotics](../../skills/cad/cad-robot/SKILL.md) | URDF, SRDF or MuJoCo model checks |
| [Rendering](../../skills/cad/cad-render/SKILL.md) | Headless Blender still using Cycles on CPU |

## Build a CAD worker

Start with a workspace image you can already build ([deploy/README.md](../../deploy/README.md#workhorse-toolchain-images)) and a trusted local directory containing the wheels in `wheels.lock.json`. On the x86-64 Linux builder select a coherent glibc Nix runtime. Set `STRATUM_CAD_PYTHON` to the CPython 3.13 executable and `STRATUM_CAD_XVFB` to Xvfb (defaults to the one on PATH). Set `STRATUM_CAD_LIBS` to colon-separated absolute Nix store `lib` directories for the GCC runtime, libglvnd, Mesa with DRI and GLX, X11, Xext, Xrender, Xfixes, Xi, SM, ICE, xkbcommon, Expat, zlib, Fontconfig and FreeType. Keep musl libraries out of this list. The Rust commands use the musl target.

From this directory, stage the CAD layer into a fresh build context. The third argument is the `stratum-skills` binary, which lists the Nix closure to copy.

```bash
./stage-worker.sh "$CONTEXT/cad" "$WHEEL_DIRECTORY" "$(command -v stratum-skills)"
```

The script checks every wheel against the manifest, copies the runtime closure, builds the two commands and writes a launcher. Append [`Dockerfile.worker`](Dockerfile.worker) to the workspace image's Dockerfile and build with `$CONTEXT` as the context. The CAD layer installs offline under `/opt/stratum/cad`. The launcher sets graphics library paths and limits CAD to four visible Python CPUs and two threads per maths or graphics pool. The six skills share the installation. Printer slicing needs separate software.

For the full exercise, prepare a disposable read-only fixture on the Docker host. The test runs as UID 65532 with no network and uses up to 12 GiB of memory. Use the same source revision as the worker, and set `IMAGE_ID` to the built image's `sha256:` id.

```bash
set -euo pipefail
out=$(mktemp -d)
mkdir -p "$out/fixture/tests"
cp -R tests/fixtures "$out/fixture/tests/"
chmod -R a+rX "$out/fixture"
fixture=$(cargo test --locked --release --target x86_64-unknown-linux-musl \
  --no-run --test offline --message-format=json-render-diagnostics |
  jq -er 'select(.target.name=="offline" and .executable) | .executable')
install -m 0755 "$fixture" "$out/fixture/test"
./probe-worker.sh "$IMAGE_ID" "$out/fixture"
rm -rf -- "$out"
```

## Build the optional toolchain

Use a trusted x86-64 Linux toolchain builder with glibc 2.39 or later, Rust, CPython 3.13 and uv. Include Python and its standard library, uv, Xvfb, Mesa with software GLX, the C++ runtime and the shared libraries required by the wheels in the target image. Keep their paths stable. For Nix supply the runtime closure and library search paths in the toolchain. Set LIBGL_DRIVERS_PATH to the Mesa driver directory and __GLX_VENDOR_LIBRARY_NAME to mesa where needed.

The wheel manifest pins text-to-cad 0.11.8 and 95 other wheels including its integrations. The six adapted skills retain Thompson Labs’ MIT notices. Review component licences before distributing a toolchain. The installer embeds the manifest and verifies every file’s size and SHA-256 before installing the server. It accepts an existing wheel directory. Only the explicit `--fetch` alternative uses curl to fetch the manifest URLs on the builder.

From this directory, in a fresh image build layer with /opt/stratum/bin already present, run the following. Use the final absolute installation path because the virtual environment embeds it. The toolchain image importer carries this directory into the workspace. Omit any old command named cad from the selected toolchain. The links must be fresh.

```sh
set -eu
export CARGO_TARGET_DIR="$PWD/target"
cargo build --release --locked --bins
prefix=/opt/stratum/bin/cad-runtime
target/release/stratum-cad-stage "$prefix" "$(command -v python3.13)" "$WHEEL_DIRECTORY"
ln -s cad-runtime/bin/cad /opt/stratum/bin/cad
ln -s cad-runtime/bin/stratum-cad /opt/stratum/bin/stratum-cad
```

The builder refuses an existing prefix. Discard a failed layer. Keep the prefix read-only in the final image and omit the staging binary. Ensure UID 65532 can execute the staged files and access its own writable /cache and /workspace. Build the skill store with the [`cad` module](../../skills/cad/README.md). No wheel archive or virtual environment belongs in the skill store. Use a separate minimal toolchain for workspaces which do not need CAD.

## Check the release

Run the following with the staged bin directory first on PATH in a disposable test workspace. Set CAD_TEST_OUTPUT to an unused absolute path with several GiB free. The test makes a new private cache there, copies the fixtures and stops its engine afterwards. The fixture board uses default rules. Its DRC check only tests the integration. The synthetic load case is a software check, with no physical design approval implied.

```sh
cad stratum-info
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
CAD_TEST_OUTPUT="$PWD/cad-test" cargo test --locked --test offline -- --ignored
```

Check the exported PDF and PNG files in the output directory. The test also checks STEP and GLB headers, mesh files, numerical solver output and a compiled MuJoCo model. If the solver cannot produce its two plots, the full integration test fails even if it computed valid numerical results.

## Within a member workspace

Run `stratum-skills check` and `cad stratum-info` before using CAD. The latter prints the release digest and cache path. The two command names use the same launcher. First use creates the necessary environments under /cache/cad, keyed by the wheel manifest. STRATUM_CAD_CACHE can select another private absolute directory. The launcher disables package indexes, automatic interpreter downloads, updates and telemetry. Missing dependencies require a reviewed image change. Workspace network isolation is still required because Python scripts can run arbitrary code.

Use `cad status` to see current work. Save required exports in the member’s project before `cad stop`. The engine chooses a local port and can emit token-bearing addresses. Keep those out of reports. Solver jobs use a temporary virtual display for plots. If Xvfb is absent check result.json and report missing plots. Use headless model checks instead of opening interactive services. For GPU work use a separately authorised deployment.
