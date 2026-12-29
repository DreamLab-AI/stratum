# Checking a release build

These checks say whether a build is ready to hand over. Passing them authorises nothing: signing, uploading, publishing and announcing are the person's to do or to ask for, one by one.

## The build

- Built from a clean checkout of a named revision, with the engine version the project names. Record both, with the platform, the build type and the date.
- Of the type that ships, not a development or debug build. Record the SHA-256 of each file delivered.
- Started from outside the project's directory, on a machine or account that has never had the project. This finds files that were only on the developer's disk.
- The version shown in the game matches the version being released.
- Debug menus, cheats, test levels, test accounts and verbose logs are out.
- No signing key, token, password or internal address is in the build or in the repository. Whatever ships can be read by whoever receives it.

## Playing it

On each platform, on the slowest supported device, from a fresh install:

1. Start, first run, settings, a new game, the first ten minutes.
2. Save, quit, start again, continue.
3. Update over the previous release with a save made in it.
4. The changed features, by the rows of [gameplay-change.md](gameplay-change.md) that apply.
5. Lose the network, unplug the controller, switch away and back, let the device sleep, fill the disk if the game saves often.
6. A long session: an hour or more, watching memory and frame time.
7. The ending, or as far as the build goes.

An automated run can do part of this. It cannot say that the game looks, sounds or feels right.

## Around the build

- **Rights.** A list of every engine, plug-in, library, font, sound, model and picture that is not the team's own, with its licence and the credit it asks for. Something with no recorded licence is a blocker.
- **Engine terms.** These change, and this skill does not summarise them. The person reads them at the source: [Godot](https://godotengine.org/license/), [Unity](https://unity.com/legal), and for Unreal Engine the licence agreement on Epic's own site, unrealengine.com.
- **Store and platform rules.** Read the store's current page on the day. Age rating, privacy, technical certification and required text are set there and by law, not here.
- **Data.** What the game sends, to whom, and whether the player was told and asked. If personal data or children are involved, it needs somebody qualified.
- **Text.** Every language checked in place for missing text, text that does not fit and missing glyphs.
- **Known problems.** A list, with who accepted each one.

## Going back

Before release, keep the previous build and its data, and know how to put it back. Test that a save from the new version does something sensible in the old one, even if that is a clear refusal. A server or database change that cannot be undone needs its own plan.

## Report

One table: check, result, evidence, who did it. Separate **failed**, **not run** and **does not apply**, each with a reason. Then the recommendation, and the decision left to the person.
