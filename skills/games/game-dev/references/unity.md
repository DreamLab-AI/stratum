# Unity projects

Checked on 29 December 2026 against the Unity Manual for 6000.7 (Unity 6.7), and for 6000.0 and 6000.3 where a line says so. For Unity 6 versions, put the project's own in the address in place of `6000.7`; a few pages have moved. Older versions are at `https://docs.unity3d.com/2022.3/Documentation/Manual/`, with the project's version. Build profiles, and the build command below, need Unity 6. **None of the commands here was run by the authors of this skill: no engine was available.** They are for the person to run, on a project they trust, with the editor version the project names.

## Which version

```sh
cat ProjectSettings/ProjectVersion.txt
```

The line `m_EditorVersion:` has the exact version, for example `6000.0.69f1` in [a project Unity publishes](https://github.com/Unity-Technologies/InputSystem/blob/develop/ProjectSettings/ProjectVersion.txt). Do not edit the file to silence an upgrade prompt. Package versions are in `Packages/manifest.json`, and the resolved ones in `Packages/packages-lock.json`: a package such as Input System or Test Framework has its own version and its own documentation.

Unity recommends [upgrading one major version at a time, after a backup](https://docs.unity.com/en-us/engine/6000.7/manual/upgrade-guides/upgrade-project). Do not open a project in a newer editor to have a look.

## What runs code when the project is opened

The usual places, not a complete list:

- C# classes marked [`[InitializeOnLoad]`](https://docs.unity.com/en-us/engine/6000.7/script-reference/unityeditor/initializeonloadattribute) and similar attributes, which run when the editor starts and after scripts are compiled. Look for `Editor` folders, and for `InitializeOnLoad`, [`OnCodeInitializing`](https://docs.unity.com/en-us/engine/6000.7/script-reference/unity/scripting/lifecyclemanagement/oncodeinitializingattribute) and [`ScriptedImporter`](https://docs.unity.com/en-us/engine/6000.7/manual/assets-and-media/import-assets/scripted-importers), in `Assets/` and in packages, and for compiled [`.dll` files](https://docs.unity.com/en-us/engine/6000.7/manual/programming-environment/plug-ins).
- [Asset post-processors](https://docs.unity.com/en-us/engine/6000.7/script-reference/unityeditor/assetpostprocessor), which run while assets are imported.
- Packages in `Packages/`, and any the manifest fetches from a registry or a Git address.
- `-executeMethod`, which runs a named method of the project.

[Safe Mode](https://docs.unity.com/en-us/engine/6000.7/manual/programming-environment/script-compilation/safe-mode) runs no code from the project, but Unity only offers it when the project fails to compile. It is not a way to inspect a project you do not trust.

## Commands

From the [editor arguments](https://docs.unity.com/en-us/engine/6000.7/manual/unity-editor/command-line-arguments/editor) and the [Test Framework arguments](https://docs.unity.com/en-us/engine/6000.7/manual/programming-environment/test-framework-introduction/reference-command-line). `Unity` stands for the path to the editor of the right version. Close the project in the editor first: it cannot be open twice.

```sh
# Tests that need no Play mode, then tests in Play mode
Unity -batchmode -projectPath PROJECT -runTests -testPlatform EditMode \
  -testResults /absolute/out/editmode.xml -logFile /absolute/out/editmode.log
Unity -batchmode -projectPath PROJECT -runTests -testPlatform PlayMode \
  -testResults /absolute/out/playmode.xml -logFile /absolute/out/playmode.log

# A build, from a build profile saved in the project
Unity -batchmode -quit -projectPath PROJECT \
  -activeBuildProfile "Assets/Settings/Build Profiles/NAME.asset" \
  -build /absolute/out/game.x86_64 -logFile /absolute/out/build.log
```

- `.x86_64` is for Linux; use the ending your platform needs.
- **Do not add `-quit` to a test run.** The editor would close before the tests finish.
- **Read the results file, not the exit status alone.** Unity says there is no common definition of the exit codes. Check that the XML exists, is new, and counts the tests you expected.
- `-nographics` allows a machine with no GPU. It writes no log unless `-logFile` is given, and it cannot show anything about rendering.
- `-accept-apiupdate` lets Unity rewrite the project's scripts. Leave it out unless the person wants that. Without it, a batch run on obsolete code may fail to compile.
- Many projects build through their own method with `-executeMethod`. Prefer the project's existing command.

Running the editor needs an activated licence, which is the person's to arrange. Never ask for or print those credentials.

## Files

| Files | Treat as |
|---|---|
| `Library/` | [Generated cache](https://docs.unity.com/en-us/engine/6000.7/manual/get-started/project-configuration/default-directories). Not in version control, never edited. Deleting it is a last resort: everything is imported again |
| `Temp/`, `Logs/`, `UserSettings/` | Temporary files, logs and one person's own settings: do not commit |
| `*.meta` | [The asset's identity and its import settings](https://docs.unity.com/en-us/engine/6000.7/manual/assets-and-media/import-assets/asset-metadata). Commit each with its asset and move them together. If one is lost, every reference to the asset breaks. Never copy one or make one up: let Unity create it |
| `*.unity`, `*.prefab`, `*.asset` | Text when Asset Serialization is [Force Text](https://docs.unity.com/en-us/engine/6000.7/manual/unity-editor/editor-settings-reference/comp-manager-group/class-editor-manager), the default. A [subset of YAML](https://docs.unity.com/en-us/engine/6000.7/manual/working-with-scenes/text-scene-format/format-description) joined by file and object identifiers. Read them freely. Change at most one plain value by hand, and prefer the editor |
| `Packages/packages-lock.json` | [Commit it, do not edit it](https://docs.unity.com/en-us/engine/6000.7/manual/packages-list/dependencies-lp/upm-conflicts-auto) |

For a merge conflict in a scene or prefab, use the [UnityYAMLMerge](https://docs.unity.com/en-us/engine/6000.7/manual/get-started/project-configuration/version-control/smart-merge) tool that comes with the editor, not a hand-made merge.

## Traps

- **Static state between plays.** In the manuals for [6000.6](https://docs.unity.com/en-us/engine/6000.6/manual/programming-environment/code-reload-serialization/code-reload/code-reloading-editor/configurable-enter-play-mode) and 6000.7, the editor does **not** reload scripts on entering Play mode by default, so static fields and static event handlers keep what the last play left. In those for [6000.0](https://docs.unity.com/en-us/engine/6000.0/manual/programming-environment/code-reload-serialization/code-reloading-editor/configurable-enter-play-mode) and 6000.3 it does. A project can set either: read its setting. Reset static state in code, and play twice when testing.
- **Pause.** [`Time.timeScale = 0`](https://docs.unity.com/en-us/engine/6000.7/script-reference/unityengine/time/timescale) stops `FixedUpdate` and scaled waits, but `Update` is still called, with a `deltaTime` of zero. Code that counts frames or handles input there goes on. A pause menu needs `unscaledDeltaTime`.
- **Frame and physics.** `FixedUpdate` can run [several times in a frame or not at all](https://docs.unity.com/en-us/engine/6000.7/manual/scripting/managing-time-and-frame-rate/fixed-updates). After a long frame, reported time is [capped](https://docs.unity.com/en-us/engine/6000.7/manual/scripting/managing-time-and-frame-rate/time-handling-variations) at `Time.maximumDeltaTime`, 0.333 s by default, and game time falls behind real time.
- **Saves.** Files go under [`Application.persistentDataPath`](https://docs.unity.com/en-us/engine/6000.7/script-reference/unityengine/application/persistentdatapath). [`PlayerPrefs`](https://docs.unity.com/en-us/engine/6000.7/script-reference/unityengine/playerprefs) is for preferences and is not encrypted. Do not read a save with .NET's `BinaryFormatter`: Microsoft calls it [never safe with untrusted input](https://learn.microsoft.com/en-us/dotnet/standard/serialization/binaryformatter-security-guide). Prefer a format that holds data only, such as JSON.
- **Editor code in a build.** Scripts that use the `UnityEditor` namespace belong in an `Editor` folder or an editor-only assembly. [Such code is not available in a built player](https://docs.unity.com/en-us/engine/6000.7/manual/get-started/project-configuration/special-folders), so make a build before saying a change is finished.
