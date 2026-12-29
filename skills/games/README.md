# Module: games

| Skill | Use it to | Needs |
|---|---|---|
| `game-dev` | Change a game made with Godot, Unity or Unreal Engine and show that the change works; size a prototype; check a release build | Nothing to read, plan or review. To run a test or a build, the project's own engine on the person's machine |

**What it does.** The guide starts from what the player does and what comes back, asks for one small loop that can be tested, and ends in a report that says what was checked and what was not. Six references are read only when needed: checks for a gameplay change, one page for each of the three engines, and scope and release. All of it is under 50 KB.

**The engine pages.** Each says how to find the project's engine version from its files, the usual places of code that runs when the project is opened, how to run tests and a build without the editor's window, which files are generated or binary, and a few traps. They favour what lasts and how to look things up over lists of functions, and link the publisher's page for each statement. They were checked on 29 December 2026 against Godot 4.8, Unity 6000.7 and Unreal Engine 5.9, and will go out of date.

**Safety.** Opening, importing, testing or building a game project can run its code. The guide names the usual places, says that its lists are not complete, and tells the assistant to read a project as text first, to open no project it was not asked to run, and to start no editor, install nothing and upload nothing unless the person asks.

**Why a module of its own.** No published module is about games. `media` is about recorded pictures and sound, and `engineering` is chosen by administrators who want tools for software repositories. A module is what an administrator accepts or leaves out, so this one can be left out by itself.

**What was left out.** The earlier skill for this slot was adapted from [Claude Code Game Studios](https://github.com/Donchitos/Claude-Code-Game-Studios) by Donchitos (MIT). At commit [`e289ce9`](https://github.com/Donchitos/Claude-Code-Game-Studios/tree/e289ce906fe56de47d4f8561c4b9d9fe43fd660c), the pin for a reader who wants the whole, that project has 48 agent files, 46 files of engine reference, 11 path rules, 36 skills, and worked session transcripts. It has grown since. None of it is carried here:

- the agent files and the studio of directors, leads and specialists they form, which belong to that project's way of working: a persona gives an assistant no tool and no fact about the game in front of it;
- the engine reference, which describes Godot 4.6, Unity 6.3 and Unreal Engine 5.7 and is not the newest for any of the three. Two of its statements on Unity 6 were compared with Unity's manual and did not agree;
- sprint, milestone and team procedures, and the transcripts.

A reader who wants a studio structure should use that project itself, from its own address. It is not affiliated with this one and has not reviewed this skill. The [notice](game-dev/NOTICE) gives the licence, the commits and ideas in common.

**Not run.** No engine was installed where this was written, so no engine command in the skill has been run by its authors, and the text says so on each engine page. No game has been changed or released with the method. Consoles, networking, virtual reality and engines other than the three are not covered beyond a line or two.

**Names.** Godot, Unity and Unreal Engine are named to say which product is meant. No affiliation or endorsement is claimed.

**Licence.** `AGPL-3.0-only`, as the repository. No third-party file is carried.
