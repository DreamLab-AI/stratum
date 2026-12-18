---
id: OP-04
title: Guided deployment
area: operations
governing: [docs/expectations/guided-deployment.md, docs/guides/guided-setup.md, docs/crates/stratum-deploy.md, docs/design/ADR.md]
adrs: [D08]
sources:
  - docs/expectations/guided-deployment.md
  - crates/stratum-deploy/src/lib.rs
  - crates/stratum-deploy/src/main.rs
  - crates/stratum-deploy/src/stages.rs
  - crates/stratum-deploy/src/facts.rs
  - crates/stratum-deploy/src/exec.rs
  - crates/stratum-deploy/src/preflight.rs
  - crates/stratum-deploy/src/check.rs
  - crates/stratum-deploy/src/claim.rs
  - crates/stratum-deploy/src/images.rs
  - crates/stratum-deploy/src/instance.rs
  - crates/stratum-deploy/src/node.rs
  - crates/stratum-deploy/src/runner.rs
  - crates/stratum-deploy/src/state.rs
  - crates/stratum-deploy/src/ui.rs
  - crates/stratum-deploy/src/sanitize.rs
verified_commit: 131594a05271fee5127352597ceefc3213fb4328
---

## For developers

`stratum-deploy` is a root-only binary that prepares a host for a Stratum node one stage at a time. For each stage it checks whether the goal already holds, says what the stage does and why, shows every command, and runs them only after the operator answers. It drives the existing scripts (`stratum-instance`, `stratum-host.sh`) and reimplements none of them; it never opens a port, edits a firewall, starts a tunnel or takes a secret key (`crates/stratum-deploy/src/lib.rs:3`).

Everything the flow reads goes through the `Facts` trait, everything it runs through `Executor`, and everything it asks through `Prompter`, so a fake host can replace all three in tests (`crates/stratum-deploy/src/lib.rs:11`). The stages built are S1 inputs, S2 accounts, an optional download, S3 the node account's rootless Docker daemon, S4 host preparation and S5 images; the rest of the design is named in a constant, `NOT_BUILT`, that the flow prints at its end (`crates/stratum-deploy/src/stages.rs:122`). The host scripts it wraps are OP-06; the images it builds are OP-05; the later split claim steps (S6, S8, S9, S10) run only with `--claim`.

## For the business

Setting up a machine to host a Stratum node is a sequence of steps that change a real computer: creating an account, giving it a private container engine, preparing folders, building the software. The guided setup program walks an operator through those steps in order. Before each step it says what it will do and why, shows the exact commands, and waits for a yes. If the machine already has something in place, it says so and skips the step. If the machine has drifted from what was recorded earlier, it says so and asks again.

It will not run unless it is the machine's administrator, and it refuses to run inside a container. It never asks for a private key, never touches the firewall or a network tunnel, and refuses a request to fetch ready-made images, because none are published. A dry run shows everything and changes nothing.

## OP-04.1 Stage sequence

```mermaid
flowchart TB
    START["stratum-deploy as root<br/>main.rs:344 guard"]
    GUARD{"root, and not in a container?<br/>runner.rs:19"}
    SEC["refuse secret-shaped inputs, full profile with archives<br/>runner.rs:47-53"]
    REL["verify release scripts and state directory<br/>root-owned, no links, not nosuid<br/>runner.rs:65"]
    INST["validate instance files through the script<br/>runner.rs:66"]
    PRE["S0 preflight, read-only<br/>runner.rs:67"]
    PO{"preflight only?<br/>runner.rs:68"}
    IMG{"image source"}
    LOCK["take the state directory lock, unless dry run<br/>runner.rs:80"]
    S1["S1 inputs<br/>stages.rs:76"]
    S2["S2 accounts<br/>stages.rs:78"]
    DL["downloads, optional<br/>stages.rs:80"]
    S3["S3 node account daemon<br/>stages.rs:83"]
    S4["S4 host preparation, full profile only<br/>stages.rs:85"]
    S5["S5 images<br/>stages.rs:87"]
    END["print what is not built<br/>runner.rs:91"]
    EXIT["exit after preflight<br/>runner.rs:69"]
    REFUSED["refused"]
    START --> GUARD
    GUARD -- no --> REFUSED
    GUARD -- yes --> SEC --> REL --> INST --> PRE --> PO
    PO -- yes --> EXIT
    PO -- no --> IMG
    IMG -- pull --> REFUSED
    IMG -- build or archive --> LOCK --> S1 --> S2 --> DL --> S3 --> S4 --> S5 --> END
```

**What it shows.** The whole run from the guard to the closing text. Preflight and the release checks come before anything is executed or locked; the stages then run in a fixed order, and the pods-only profile skips S4.

**Why it is this way.** The release scripts run as root, so the script, the state directory and every directory above them must be safe from everyone else before root runs anything, and the flow checks this first (`crates/stratum-deploy/src/runner.rs:102`). `--images pull` is refused before anything is fetched because no image is published and the Compose files name images by an unqualified tag (`crates/stratum-deploy/src/runner.rs:361`). The pods-only profile has no tenant account, daemon or bridge directories, so S4 does not apply (`crates/stratum-deploy/src/stages.rs:104`).

**Invariant:** a dry run writes nothing and takes no lock (`crates/stratum-deploy/src/runner.rs:76-81`).

"Decision D1" in the code (`crates/stratum-deploy/src/runner.rs:358`, `crates/stratum-deploy/src/runner.rs:362`) is D1 of the guided-deployment contract, "Publish prebuilt images? Not at first" (`docs/expectations/guided-deployment.md:21`), not ADR D01.

## OP-04.2 One stage: check, show, ask, run

```mermaid
sequenceDiagram
    participant RN as run_stage<br/>runner.rs:219
    participant ST as Stage<br/>stages.rs:74
    participant UI as Ui<br/>ui.rs:83
    participant EX as Executor<br/>exec.rs:150
    participant SR as state record<br/>state.rs:52
    RN->>ST: check, read-only (runner.rs:240)
    alt goal already holds
        ST-->>RN: Done
        RN->>SR: record Done if not recorded and not a dry run (runner.rs:243)
    else check is Pending
        ST-->>RN: Pending with the failing fact
        Note over RN: recorded Done but Pending now is DRIFT,<br/>runner.rs:261
        RN->>UI: strict_yes_no, a person must answer (runner.rs:271)
        RN->>UI: show every command (runner.rs:266)
        RN->>UI: yes_no Run these commands (runner.rs:281)
        RN->>ST: confirm, stage-specific questions (runner.rs:286)
        RN->>ST: execute (runner.rs:291)
        ST->>EX: run each Command (stages.rs:600)
        EX-->>ST: Outcome with exit code
        RN->>SR: record Done or Failed, save (runner.rs:300)
    end
```

**What it shows.** What every stage goes through. The check is read-only. A stage whose goal holds is skipped. A stage recorded as done that no longer holds is reported as drift and needs a person's answer, which `--yes` does not give. A failed command is recorded as `Failed` and reported with a remedy.

**Why it is this way.** Checking every stage on every run is what makes the state file a record and not a trust anchor: the file is never believed over the host (`crates/stratum-deploy/src/state.rs:4`). `yes_no` is answered by `--yes` and stops the flow when there is no terminal; `strict_yes_no` and `typed` never are (`crates/stratum-deploy/src/ui.rs:174`, `crates/stratum-deploy/src/ui.rs:186`).

**Invariant:** a stage whose check cannot be read through the release's scripts is `Unknown`, offered on every run with no claim of drift (`crates/stratum-deploy/src/stages.rs:59`).

## OP-04.3 Facts versus executor

```mermaid
flowchart TB
    FL["flow: runner and stages"]
    subgraph READ["Reads, through Facts"]
        F1["euid, container, cgroup v2, arch, memory, disk<br/>facts.rs:67"]
        F2["file digests, listeners, account lookups<br/>facts.rs:88"]
        F3["untrusted_component: owner, mode and links on a path<br/>facts.rs:101"]
    end
    subgraph RUN["Runs, through Executor"]
        E1["Command: program and argument vector, never a shell string<br/>exec.rs:26"]
        E2["mutates flag: a dry run runs only the others<br/>exec.rs:35"]
        E3["bare programs allowed: useradd, curl, mv, rm, mkdir<br/>exec.rs:22"]
        E4["stratum-instance only by the checked script path<br/>exec.rs:179"]
        E5["run_secret: bounded read, zeroised buffer, own process group<br/>exec.rs:363"]
    end
    subgraph ASK["Asks, through Prompter"]
        A1["plain yes or no, strict yes or no, typed answer<br/>ui.rs:24"]
        A2["every printed line escaped<br/>sanitize.rs:1"]
    end
    FL --> F1
    FL --> F2
    FL --> F3
    FL --> E1
    E1 --> E2
    E1 --> E3
    E1 --> E4
    E1 --> E5
    FL --> A1
    A1 --> A2
```

**What it shows.** The three seams the flow passes through. Reads go through `Facts`, so a fake host can stand in. Commands are a program plus an argument vector, and the real executor refuses a bare program not on the allow-list before it spawns, so the flow cannot reach a firewall, a tunnel or a proxy tool even by mistake. Questions go through one writer that escapes host-controlled text.

**Why it is this way.** Root runs these commands, so no operator input is ever interpolated into a shell, and a hostile file name or command output cannot move the cursor or recolour the terminal (documented at `crates/stratum-deploy/src/exec.rs:1`, `crates/stratum-deploy/src/sanitize.rs:1`). In a dry run the executor itself refuses any command that mutates, as a second line of defence (`crates/stratum-deploy/src/exec.rs:280`).

**Invariant:** the real executor can run `stratum-instance` only for a path the runner has checked; the proof is a value only the runner can make (`crates/stratum-deploy/src/exec.rs:179`).

## OP-04.4 Resumable state

```mermaid
stateDiagram-v2
    [*] --> NoRecord: first run
    NoRecord --> Pending: check says Pending
    Pending --> Done: commands succeed
    Pending --> Failed: a command fails
    Failed --> Pending: next run checks again
    Done --> Done: check passes, already done
    Done --> Drifted: recorded Done, check now Pending
    Drifted --> Done: operator answers yes, stage re-runs
    Drifted --> [*]: operator answers no, flow stops
    note right of Done
        state.rs:21 stratum-deploy.state,
        root-owned 0600, replaced by rename
    end note
    note right of Pending
        state.rs:221 exclusive non-blocking
        lock, one run at a time
    end note
```

**What it shows.** What the state file records per stage and what a later run does with it. The file records `Done` or `Failed` per stage and the public inputs the operator gave; a later run always re-checks, treats a recorded `Done` that now fails as drift, and asks before redoing it.

**Why it is this way.** A host can change after the flow finishes (an account removed, a daemon stopped), so the record is advisory. The file holds no secret and can hold nothing but stage outcomes and public values (`crates/stratum-deploy/src/state.rs:4`). It is written to a temporary file created exclusively, synced, then renamed (`crates/stratum-deploy/src/state.rs:298`, `crates/stratum-deploy/src/state.rs:304`).

**Invariant:** a second run on the same state directory is refused while the lock is held (`crates/stratum-deploy/src/state.rs:250`).

## OP-04.5 Preflight checks

```mermaid
flowchart TB
    RUNPF["preflight run: findings list<br/>preflight.rs:184"]
    HOST["host: os, cgroup v2, arch, clock, memory, disk<br/>preflight.rs:184"]
    ARTS["artifacts: extras, slirp, digests, ELF machine<br/>preflight.rs:429"]
    TEN["tenant home: unset, exists, parent missing<br/>preflight.rs:184"]
    OVL["overlays: missing, unexpected, conflict with pods-only<br/>preflight.rs:60"]
    DOCK["docker: missing, version<br/>preflight.rs:184"]
    ACC["account exposure: sub-ID ranges<br/>preflight.rs:556"]
    SEV{"severity<br/>preflight.rs:130"}
    FAIL["Fail: the run does not go on<br/>runner.rs:199"]
    WARN["Warn: told, and acknowledged where a stage asks<br/>preflight.rs:133"]
    RUNPF --> HOST
    RUNPF --> ARTS
    RUNPF --> TEN
    RUNPF --> OVL
    RUNPF --> DOCK
    RUNPF --> ACC
    HOST --> SEV
    ARTS --> SEV
    TEN --> SEV
    OVL --> SEV
    DOCK --> SEV
    ACC --> SEV
    SEV -- Fail --> FAIL
    SEV -- Warn --> WARN
```

**What it shows.** The families of preflight finding and what a finding does. Each finding has a stable id, a severity, what was found, why it matters and a remedy. A `Fail` stops the run before any stage and prints the count; a `Warn` is shown and dealt with by the stage that names it.

**Why it is this way.** Reading the whole host first means no account or daemon is touched on a machine that cannot work. The pods-only profile cannot be layered with two overlays, and the reasons are stated beside each (`crates/stratum-deploy/src/preflight.rs:44`).

**Invariant:** preflight is read-only, and a failure prints "nothing was changed" (`crates/stratum-deploy/src/runner.rs:199`).

## OP-04.6 What it refuses to do

```mermaid
flowchart TB
    R1["inside a container<br/>runner.rs:20"]
    R2["not root<br/>runner.rs:25"]
    R3["a secret-shaped input: nsec, AGE-SECRET-KEY<br/>runner.rs:47"]
    R4["images pull: no image is published<br/>runner.rs:73"]
    R5["images archive with the full profile<br/>runner.rs:375"]
    R6["an untrusted release path, state directory or nosuid mount<br/>runner.rs:102"]
    R7["a command not on the allow-list<br/>exec.rs:268"]
    R8["a mutating command in a dry run<br/>exec.rs:280"]
    R9["no terminal for a question --yes cannot answer<br/>ui.rs:187"]
    EXIT1["exit 2: refused"]
    EXIT3["exit 3: stopped for want of an answer"]
    R1 --> EXIT1
    R2 --> EXIT1
    R3 --> EXIT1
    R4 --> EXIT1
    R5 --> EXIT1
    R6 --> EXIT1
    R7 --> EXIT1
    R8 --> EXIT1
    R9 --> EXIT3
```

**What it shows.** The refusals, with their exit statuses: 1 for a failed check or command, 2 for a refusal, 3 when the flow stopped for want of an answer (`crates/stratum-deploy/src/runner.rs:36`). The separate `check-node` command returns its own statuses, 10 and 11 for a refusal or a failure and 12 for bad arguments (`crates/stratum-deploy/src/main.rs:267`).

**Why it is this way.** The program runs as root on the host and so is narrow on purpose: it will not run in a container, will not take a secret, and will not do anything on a network the scripts do not already do. The secret refusal is checked before anything runs, from the option text alone (`crates/stratum-deploy/src/runner.rs:47`).

**Debt:** the closing text lists what is not built (`NOT_BUILT`: an undo for the node account's daemon, loading image archives into the tenant account's daemon, the work plane S7, the operator-machine stages S11 and S12, and the public name S13), so a run that finishes says "every stage built so far is done" while those remain manual (`crates/stratum-deploy/src/stages.rs:122`, `crates/stratum-deploy/src/runner.rs:91`).
