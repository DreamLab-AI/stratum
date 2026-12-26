# Shapes

One command and one staging script for the [sculta](../../skills/shapes/sculta/SKILL.md) skill.

| File | Does |
|---|---|
| `stratum-shape-render` | Renders a Sculta model with Bob's path tracer, in a sandbox, and only when both engines report the same named parts with the same measurements |
| `stage.sh` | Builds Sculta from its pinned commit and, when asked, downloads Bob's release binary and checks its digest |
| `pins.toml` | The version, commit and licence of each engine, and Bob's SHA-256 |

[Sculta](https://github.com/wrong-nebula/sculta) (GPL-3.0-or-later) is the modelling engine. [Bob](https://github.com/Bndrwe/bob) (MIT) reads the same script language and adds a renderer. Neither is in this repository and this package links neither: it starts them as separate programs.

## Why Bob runs in a sandbox

Bob is published as a binary. Rebuilding it from source needs Bazel and the Rattle compiler, which this project has not set up, so the binary is unverified against its source. `stratum-shape-render` therefore:

1. Runs Bob only when the file's SHA-256 is the one in `pins.toml`, which is compiled into the command.
2. Confines it with Landlock and seccomp before it starts:
   - It can execute its own file, and read and write one private temporary directory that holds a copy of the script. It can open nothing else: not the script's folder, not the output folder, not the project.
   - It cannot create a socket of any kind, trace or read another process, use io_uring, create System V or POSIX message objects, or change the mode, owner, times or extended attributes of any file.
   - Its environment is cleared apart from `PATH`, `LANG`, `TERM` and a `HOME` set to that private directory.
   - It is killed if the command that started it dies.
3. Asks Sculta to build the model first; a model Sculta rejects is never shown to Bob. Then it asks Bob, and compares the two reports. They must name the same parts, and each part must agree on closed or not, holes, pieces, volume within 1% and bounds within 1% of its largest side. Otherwise it writes no picture and exits 3.
4. Copies the finished picture out itself, as a regular file, replacing whatever is at the output path without following a symlink there.

**What the comparison does not catch.** It compares measurements, not surfaces. A change that keeps every part's volume within 1% and stays inside its bounds passes: a small internal void, for example. The picture is evidence of roughly the right shape, not of an exact one.

**What the sandbox does not hide.** A confined program can still ask whether a path exists and read its size, owner and times (`stat`). It also keeps any file descriptor the caller left open and inheritable, so start the command from a process that holds nothing Bob should not see. There are no CPU or memory limits beyond the timeout.

**The sandbox entry point is internal.** The command re-runs itself with a first argument of `__jail` to apply the box. That entry point starts only a file whose SHA-256 is the pinned Bob's and refuses anything else, so it is not a general way to run programs. A model file literally named `__jail` must be given as `./__jail`.

The box itself is the shared library [stratum-sandbox](../sandbox/README.md). If it cannot be applied in full, Bob is not started. That needs Linux 6.12 or newer with Landlock enabled, on x86-64 or aarch64.

Sculta is built from source and is not confined. The command runs it with `--no-fs`, so a model cannot read local files through `load()`.

## Stage the engines

```sh
sh stage.sh "$OUT"              # Sculta only
sh stage.sh "$OUT" --with-bob   # Sculta and Bob
```

This writes `$OUT/bin/sculta`, and with `--with-bob` also `$OUT/libexec/stratum-shapes/bob`, each with its licence and a `SOURCE` note under `$OUT/share/doc/`, and for Sculta a source archive. It needs `git`, `cargo`, `tar` and `sha256sum`, and `curl` for Bob. It contacts `github.com` and `crates.io`, and for Bob also GitHub's release download host and `raw.githubusercontent.com`.

Then build the command and put it and Sculta on the workspace image's `PATH`:

```sh
cargo build --release --locked
stratum-skills bundle --binary target/release/stratum-shape-render --binary "$OUT/bin/sculta" ...
```

**Bob never goes on `PATH`.** Nothing should be able to start it by name, outside the sandbox, not even to read its help. Unless `STRATUM_BOB` names it, the command looks for it in one place, `../libexec/stratum-shapes/bob` relative to its own real path (symlinks to the command are resolved), so with the command in `/usr/local/bin` add this line to the image's Dockerfile, with `$OUT/libexec/stratum-shapes/bob` copied into the build context as `bob`:

```dockerfile
COPY --chmod=0755 bob /usr/local/libexec/stratum-shapes/bob
```

To read Bob's language reference, run `stratum-shape-render --bob-reference`, which asks Bob for it inside the sandbox. That text is Bob's own and mentions `bob spec <topic>`, `bob eval` and `bob-live`: do not run them. For a topic, run `stratum-shape-render --bob-reference TOPIC` (`materials`, `scene`, `anim`, `rig`, `sculta`, `cli` or `all`).

[The builder page](../../docs/crates/stratum-skills.md#optional-workspace-commands) has the rest of the `bundle` command.

**If you pass the Sculta binary on**, for example inside an image others can pull, GPL-3.0 applies to it and you must also provide its complete corresponding source (section 6). `stage.sh` writes that beside the binary: `share/doc/sculta/sculta-source.tar.gz` holds the Sculta tree at the pinned commit and every crate in its lock file. Keep the whole `share/doc/sculta/` directory with the binary.

Sculta's build was run three times on one machine and gave the same binary each time (SHA-256 `0478b222…c85b347`). That is not a promise for other toolchains.

## Use

```sh
stratum-shape-render part.sculta shot.png --scene-file part.scene --size 1280x720 --spp 64
```

| Option | Meaning |
|---|---|
| `--scene-file FILE` | Lines for Bob alone (camera, lights, materials), appended to the model |
| `--size WxH` | Picture size, default `1280x720` |
| `--spp N` | Samples per pixel, default 64 |
| `--frames N`, `--fps F` | An animation, for a `.gif` or `.y4m` output |
| `--no-compare` | Skip Sculta and the comparison, and render whatever Bob builds |
| `--timeout SECONDS` | Limit for each engine run, default 900 |
| `--bob-reference [TOPIC]` | Print Bob's language reference, read from Bob inside the sandbox, and exit |

It finds Sculta as `sculta` on `PATH` or at the path in `STRATUM_SCULTA`. It finds Bob at the path in `STRATUM_BOB`, or else at `../libexec/stratum-shapes/bob` beside itself, and never on `PATH`. `--frames` and `--fps` need a `.gif` or `.y4m` output.

| Exit status | Meaning |
|---|---|
| 0 | Rendered; the path is printed |
| 2 | Bob cannot build the script |
| 3 | The engines disagree on a part, or one built a part the other did not; nothing written |
| 1 | Anything else: a usage error, no Bob, wrong digest, sandbox unavailable, Sculta rejects the model, timeout |

## Tests

```sh
cargo test --locked                                              # needs neither engine nor the sandbox
cargo test --locked -- --include-ignored                         # also drives both engines
cargo test --locked --features open-jail -- --include-ignored    # also probes the sandbox with a shell
```

Tests that need something absent are marked ignored, so a run without it says so instead of failing or passing silently. Six need the pinned `sculta` on `PATH`, `STRATUM_BOB` naming the pinned Bob, and Linux 6.12 or newer. Three more probe the sandbox with a shell: reading and writing outside it, signalling the parent, changing a file's mode and times, and a missing path. Those need the `open-jail` feature, which lets the internal entry point start any program; never install a build made with it. CI runs the first form. All three passed on 25 December 2026 on Linux 7.3 x86-64.

`tests/parts/` holds the twelve small models written for [the comparison](../../skills/shapes/sculta/references/provenance.md).

## Limits

- Not tested on aarch64, in a built workspace image or on a host deployment.
- The sandbox limits what Bob can reach. It does not make Bob's pictures trustworthy as evidence of anything but the shape that was checked.
- A newer Bob or Sculta needs a new pin, a repeat of [the comparison](../../skills/shapes/sculta/references/provenance.md) and a rebuild.

## Licence

`AGPL-3.0-only`. See `NOTICE` for the two engines' licences and how each is obtained.
