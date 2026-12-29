# Godot projects

Checked on 29 December 2026 against the documentation for Godot 4.8, the `stable` edition that day. For another version, change `stable` in an address to that version, for example `4.6`. Two of these addresses returned 404 for 4.0 to 4.3: the scene file format (also for 4.4) and the guide to physics interpolation. **None of the commands here was run by the authors of this skill: no engine was available.** They are for the person to run, on a project they trust, with the engine version the project names.

## Which version

```sh
grep -nE '^config_version|config/features' project.godot
godot --version
```

`config/features` lists the engine's major and minor version, for example `"4.7"`, beside features such as `"C#"`. The engine writes it ([source at the 4.8 tag](https://github.com/godotengine/godot/blob/4.8-stable/core/config/project_settings.cpp)). A project without that line may be older or may have been made by hand: ask. `.csproj` files mean C#, which needs the .NET edition of the editor. Read the [migration guides](https://docs.godotengine.org/en/stable/tutorials/migrating/index.html) before proposing a newer version, and upgrade only a copy or a clean branch.

## What runs code when the project is opened

The usual places, not a complete list:

- Scripts that begin with `@tool`, which [run inside the editor](https://docs.godotengine.org/en/stable/tutorials/plugins/running_code_in_the_editor.html). In C# the mark is `[Tool]`.
- [Editor plug-ins](https://docs.godotengine.org/en/stable/tutorials/plugins/editor/installing_plugins.html): folders under `addons/` with a `plugin.cfg`, enabled in `project.godot`.
- Native extensions: `.gdextension` files and the libraries they name.
- `--import`, and every `--export-…` command, because each starts the editor or implies `--import`.

`--recovery-mode` starts the editor without tool scripts, editor plug-ins and extension add-ons. It is there to get past a crash at start-up. It is not a sandbox, and running the game still runs its scripts.

## Commands

From the [command line reference](https://docs.godotengine.org/en/stable/tutorials/editor/command_line_tutorial.html). `godot` stands for the path to an editor build.

| To | Run |
|---|---|
| Import assets, needed once in a fresh checkout | `godot --headless --path PROJECT --import` |
| Check that one script parses | `godot --headless --path PROJECT --script res://player/dash.gd --check-only` |
| Run the main scene for 300 iterations and stop | `godot --headless --path PROJECT --quit-after 300` |
| Run one scene | `godot --headless --path PROJECT --scene res://levels/test_room.tscn --quit-after 300` |
| Run at a fixed 30 frames per second, without waiting for real time | add `--fixed-fps 30` |
| Export, with a preset from `export_presets.cfg` | `godot --headless --path PROJECT --export-release "Linux" /absolute/out/game.x86_64` |

Five things to know:

- **`--script`, with or without `--check-only`, compiles the script before the project's autoloads exist.** A correct script that uses an autoload by name is reported with `Identifier not found` ([open issue](https://github.com/godotengine/godot/issues/78587)). Do not change the code for that message alone: run a scene that uses the script.
- **An unknown argument is ignored without a warning.** A misspelt flag looks like a pass. Check the output for what you expected to see.
- A relative output path is taken from the project's directory, not from where you are, and the output directory must already exist. `.x86_64` is for Linux; use the ending your platform needs.
- Exporting needs the export templates installed for that exact version.
- A run that ends normally does not show that no script failed. Read the output for errors as well as the exit status.

**Tests.** `--test` runs the engine's own unit tests and needs a special build: it is not for games. Games use an add-on or a script of their own. Look in `addons/` and follow that add-on's page for the installed version:

- [GUT](https://gut.readthedocs.io/en/latest/Command-Line.html): `godot --headless --path PROJECT -s addons/gut/gut_cmdln.gd -gexit`. Without `-gexit` it does not close by itself.
- [gdUnit4](https://godot-gdunit-labs.github.io/gdUnit4/latest/advanced_testing/cmd/): set `GODOT_BIN` to the editor's path, then run `./addons/gdUnit4/runtest.sh -a TEST_DIRECTORY` (`runtest.cmd` on Windows) from the project.

With no add-on, a small script that calls the rules and ends with [`quit(1)`](https://docs.godotengine.org/en/stable/classes/class_scenetree.html) on failure is enough. `quit` takes effect at the end of the current iteration, so code after it still runs: follow it with `return`. Do not install a test add-on unasked.

## Files

| Files | Treat as |
|---|---|
| `.godot/` | Generated cache. [Not in version control](https://docs.godotengine.org/en/stable/tutorials/best_practices/version_control_systems.html); never edit it. `.godot/export_credentials.cfg` can hold passwords and keys: do not print or commit it |
| `*.import` beside an asset | Import settings. [Commit them](https://docs.godotengine.org/en/stable/tutorials/assets_pipeline/import_process.html) |
| `*.gd.uid`, `*.gdshader.uid` | Identifiers, [from 4.4](https://godotengine.org/article/uid-changes-coming-to-godot-4-4/). Commit them, and move each with its script. Never make one up |
| `*.tscn`, `*.tres`, `project.godot` | Text. Small edits are possible, but the [format](https://docs.godotengine.org/en/stable/engine_details/file_formats/tscn.html) ties sections together by identifiers, and the editor drops comments when it saves. Keep to one value or one node, and have the scene opened afterwards |
| `*.scn`, `*.res`, `*.translation` | Binary. Do not edit |

## Traps

- **Pause.** [`get_tree().paused = true`](https://docs.godotengine.org/en/stable/tutorials/scripting/pausing_games.html) stops physics and stops nodes according to their process mode. A pause menu left on the inherited mode freezes with the game. Signals still arrive at a stopped node and run its code.
- **Frame and physics.** `_process` follows the frame rate. `_physics_process` runs at a fixed rate, 60 per second unless the project changes it. At most [8 physics steps](https://docs.godotengine.org/en/stable/classes/class_projectsettings.html#class-projectsettings-property-physics-common-max-physics-steps-per-frame) are run for one drawn frame by default, so below 7.5 frames per second a game at 60 steps slows down even with correct code.
- **Moving a body.** [`move_and_slide()`](https://docs.godotengine.org/en/stable/classes/class_characterbody2d.html#class-characterbody2d-method-move-and-slide) reads `velocity`, in units per second, and applies the physics step itself: do not multiply by `delta`. [`move_and_collide()`](https://docs.godotengine.org/en/stable/classes/class_physicsbody2d.html#class-physicsbody2d-method-move-and-collide) takes a distance, so give it `velocity * delta`. An acceleration such as gravity is still multiplied by `delta` when it is added to `velocity`.
- **Physics interpolation**, if the project turns it on: move things in `_physics_process`, and call [`reset_physics_interpolation()`](https://docs.godotengine.org/en/stable/tutorials/physics/interpolation/physics_interpolation_quick_start_guide.html) after a teleport.
- **Saves.** Write to `user://`. Do not read a save with [`get_var(true)`](https://docs.godotengine.org/en/stable/classes/class_fileaccess.html#class-fileaccess-method-get-var): it can decode objects that contain code, and the documentation warns against it for untrusted data. Do not load a save as a `.tres` or `.res` resource either: such a file can hold a script, which can run when it is loaded ([open proposal for a safe way](https://github.com/godotengine/godot-proposals/issues/4925)). JSON holds data only, but not every engine type: a `Vector2` must be split into numbers.
- **Tool scripts change the project.** What a `@tool` script does to an open scene is permanent, with no undo. Guard game logic with `Engine.is_editor_hint()`.
- **Autoloads** stay alive when the scene changes. State kept in one survives a retry unless it is reset, and one must not be removed with `free()` or `queue_free()` [while running](https://docs.godotengine.org/en/stable/tutorials/scripting/singletons_autoload.html).
