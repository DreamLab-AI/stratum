# Unreal Engine projects

Checked on 29 December 2026 against Epic's documentation for Unreal Engine 5.9. For another version, add it to an address, for example `?application_version=5.7`. **None of the commands here was run by the authors of this skill: no engine was available.** They are for the person to run, on a project they trust, with the engine version the project names.

## Which version

```sh
grep -n 'EngineAssociation' ./*.uproject
```

For a project made with a launcher build, [`EngineAssociation`](https://dev.epicgames.com/documentation/en-us/unreal-engine/managing-game-code-in-unreal-engine) is the version number. For one made with an engine built from source it is an identifier in braces that only means something on the machine that made it: ask which engine it is. If it is empty, the engine is probably in the directory above the project. The `.uproject` file is JSON, and also lists the project's modules and the plug-ins it turns on or off.

An older engine cannot open assets saved by a newer one, so [an upgrade cannot be undone](https://dev.epicgames.com/documentation/en-us/unreal-engine/updating-projects-to-newer-versions-of-unreal-engine). When the editor offers to convert, the safe answer is **Open a Copy**. Converting in place, or skipping the conversion, can lose data.

## What runs code when the project is opened or built

The usual places, not a complete list:

- Plug-ins under `Plugins/` in the project, [loaded when the engine or editor starts](https://dev.epicgames.com/documentation/en-us/unreal-engine/plugins-in-unreal-engine), and the project's own modules, including any compiled ones already in `Binaries/`.
- Python, if the plug-in is on: a file called [`init_unreal.py`](https://dev.epicgames.com/documentation/en-us/unreal-engine/scripting-the-unreal-editor-using-python) on a configured path, and the start-up scripts in the project settings, run by themselves.
- Building: `*.Build.cs` and `*.Target.cs` are C# that the build tool uses, and a target can name [steps to run before and after the build](https://dev.epicgames.com/documentation/en-us/unreal-engine/unreal-engine-build-tool-target-reference) (`PreBuildSteps`, `PostBuildSteps`). The [`.uproject`](https://dev.epicgames.com/documentation/en-us/unreal-engine/API/Runtime/Projects/FProjectDescriptor) and [`.uplugin`](https://dev.epicgames.com/documentation/en-us/unreal-engine/API/Runtime/Projects/FPluginDescriptor) files can hold steps of the same names: read them too.

## Commands

The editor program for command lines is `UnrealEditor-Cmd.exe` on Windows, under the engine's `Engine/Binaries/`. Use absolute paths.

```bat
UnrealEditor-Cmd.exe "C:\work\MyGame\MyGame.uproject" -ExecCmds="Automation RunTest MyGame.Dash;Quit" -ReportExportPath="C:\out\tests" -unattended -nullrhi -nosplash
```

It is put together from [running automation tests](https://dev.epicgames.com/documentation/en-us/unreal-engine/run-automation-tests-in-unreal-engine) and the [argument reference](https://dev.epicgames.com/documentation/en-us/unreal-engine/unreal-engine-command-line-arguments-reference). Epic does not print this exact line.

- `RunTest` takes test names joined with `+`, the start of a group of names, or `Group:NAME`.
- **Read the JSON report** in the `-ReportExportPath` directory, and check that it lists the tests you expected. The pages read do not define the exit status. They also differ on how to separate commands in `-ExecCmds`: the page on tests uses `;` as above, and the argument reference shows `,`. If nothing ran, look there first.
- `-nullrhi` runs without rendering. Leave it out for a test that compares screenshots. `-unattended` stops dialogs.
- `-UseFixedTimeStep` and `-FixedSeed`, or `-Deterministic` for both, help a run to repeat.

For a packaged build, Epic recommends making a Custom Launch Profile in the Project Launcher and copying the [`RunUAT … BuildCookRun`](https://dev.epicgames.com/documentation/en-us/unreal-engine/build-operations-cooking-packaging-deploying-and-running-projects-in-unreal-engine) line it prints to the Output Log, because one written by hand is easy to get wrong. `RunUAT.bat` and `RunUAT.sh` are in `Engine/Build/BatchFiles`. Prefer the project's existing build script. Do not invent the arguments.

## Files

| Files | Treat as |
|---|---|
| `*.uasset`, `*.umap` | Binary. You cannot review or edit one as text, and Blueprints are among them: say so, and ask for the change to be made or shown in the editor. [Never move, copy or delete one on disk](https://dev.epicgames.com/documentation/en-us/unreal-engine/working-with-assets-in-unreal-engine) |
| `Intermediate/`, `Saved/` | [Generated](https://dev.epicgames.com/documentation/en-us/unreal-engine/unreal-engine-directory-structure), can be deleted and rebuilt. `Saved/` also holds logs, autosaves and, by default, local save games, so look before deleting |
| `Binaries/`, `DerivedDataCache/` | Made by compiling and by the editor. Do not edit. Some teams keep `Binaries/` in version control on purpose: ask |
| `Config/*.ini`, `Source/`, `*.uproject`, `*.uplugin` | Text, and yours to edit |

Binary assets cannot be merged. Teams lock a file before changing it, so ask how this team does it. With [One File Per Actor](https://dev.epicgames.com/documentation/en-us/unreal-engine/one-file-per-actor-in-unreal-engine), a level's actors are separate files with encoded names: commit all of those that belong to the change.

## Traps

- **Renaming.** Moving or renaming an asset in the editor leaves a [redirector](https://dev.epicgames.com/documentation/en-us/unreal-engine/asset-redirectors-in-unreal-engine) at the old place. Commit it, and have redirectors fixed up in the editor as a step of its own. Renaming a C++ class, property or function that assets use loses their data unless a [core redirect](https://dev.epicgames.com/documentation/en-us/unreal-engine/core-redirects-in-unreal-engine) is added to `DefaultEngine.ini`.
- **Frame and physics.** The engine uses a [variable frame rate](https://dev.epicgames.com/documentation/en-us/unreal-engine/physics-substepping-in-unreal-engine), and physics follows it unless sub-stepping or [asynchronous physics](https://dev.epicgames.com/documentation/en-us/unreal-engine/physics-settings-in-the-unreal-engine-project-settings) is on. Multiply by `DeltaTime` in `Tick`, and test at several frame rates.
- **Saves.** A `USaveGame` object goes to a named slot. Epic recommends [`AsyncSaveGameToSlot`](https://dev.epicgames.com/documentation/en-us/unreal-engine/saving-and-loading-your-game-in-unreal-engine), which avoids a hitch. Act on the success value it hands back, and do not let the game quit before it arrives.
- **Playing in the editor is not a build.** Content is cooked for a packaged game, and the [Shipping configuration](https://dev.epicgames.com/documentation/en-us/unreal-engine/packaging-your-project) has no console commands. Test a packaged build before saying a change is finished.
