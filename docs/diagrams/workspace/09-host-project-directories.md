---
id: WS-09
title: Host project directories
area: workspace
governing:
  - docs/guides/project-mounts.md
  - docs/guides/multi-repo-workspaces.md
  - docs/expectations/project-mounts.md
  - docs/design/ADR.md
adrs: [D17]
sources:
  - crates/stratum-runner/src/projects.rs
  - crates/stratum-runner/src/workspaces.rs
  - crates/stratum-runner/src/cli.rs
  - crates/stratum-runner/src/profile.rs
  - crates/stratum-runner/src/docker.rs
  - crates/stratum-runner/src/backend.rs
  - deploy/tenant-compose.projects.yml
  - deploy/tenant-compose.defaults.yml
  - deploy/examples/project-mounts.example.toml
  - docs/guides/project-mounts.md
  - docs/guides/multi-repo-workspaces.md
  - docs/expectations/project-mounts.md
  - docs/design/ADR.md
verified_commit: 824f6011d187cff99b78a2a066db4f7e9701128a
---
## For developers

D17 lets a host operator bind existing directories from the host into one named member's interactive `workspace/1` container (`docs/design/ADR.md:115`). The list is a TOML file that root writes on the host and the runner reads once at start (`crates/stratum-runner/src/projects.rs:553`). It is in neither node policy nor the admin API, and no member request reaches it (`docs/guides/project-mounts.md:9`). Each entry becomes one bind that is private and non-recursive, read-only unless the entry says `rw` (`crates/stratum-runner/src/projects.rs:154`).

Three properties carry the design. First, the runner never runs on part of a file: `ProjectMounts` is built only by `parse`, which returns the first fault, so a value of the type has passed every check (`crates/stratum-runner/src/projects.rs:595`). Second, the checks are split by what each process can see. The runner, in its container, judges path form and relations as text. Existence, directory-ness and symlinks need the host filesystem, so they belong to `stratum-runner check-project-mounts` run as root on the host (`crates/stratum-runner/src/cli.rs:787`). Third, revocation is a start-time sweep: a worker whose project binds differ from the file is force-removed before the runner serves (`crates/stratum-runner/src/workspaces.rs:247`).

This topic does not cover how a workspace container is hardened or how its slot is assigned (WK-04), nor the projected harness files inside it (WS-02). The guide's run on a host covers PM22 to PM24 and PM31 only (`docs/guides/project-mounts.md:5`); PM20, the host check itself, and PM14, a second member receiving none of another's entries, were not run there. `docs/guides/multi-repo-workspaces.md` describes the `meta` tool, which is a different feature from project mounts. Diagram WS-09.6 draws both only where they meet in a workspace.

## For the business

A node operator can give one member's workspace a view of project folders that already live on the node's host machine, without copying them into the member's storage. The folders appear at the same path as on the host, so tools that record absolute paths, such as git worktrees, keep working. By default the member can read but not change them. The operator can allow writing per folder.

The decision is deliberately the operator's alone. A member, an administrator signed in to the web console, and the node's controller cannot add or widen a folder, because the list is a file that only the host's root can edit. If the file is wrong the node's runner will not start at all, and it says which entry is at fault. Taking a folder away, or narrowing it from writable to read-only, takes effect when the runner is restarted. The member's running workspace is removed then, even if nobody opens it, and a new one is made the next time the member opens it.

The cost is that a writable folder is real access to the host's files. Anything a member, or an AI assistant acting for them, writes there can later run on the host as whoever next uses that checkout. The guide says to prefer read-only and to review a writable checkout before using it on the host.

## WS-09.1 From grant file to bind mounts

```mermaid
flowchart TB
    OP["host operator, root<br/>writes the file<br/>deploy/examples/project-mounts.example.toml:29"]
    CF["tenant-compose.projects.yml<br/>binds the file read-only into the runner<br/>deploy/tenant-compose.projects.yml:42"]
    DF["tenant-compose.defaults.yml<br/>passes the file and its host path as flags<br/>deploy/tenant-compose.defaults.yml:99"]
    FL["ServeArgs.project_mounts<br/>no flag means no mounts<br/>crates/stratum-runner/src/cli.rs:594"]
    LD["ProjectMounts.load<br/>crates/stratum-runner/src/projects.rs:553"]
    PA["ProjectMounts.parse<br/>every entry checked, first fault returned<br/>crates/stratum-runner/src/projects.rs:595"]
    ST["settle_project_mounts<br/>data root check then sweep<br/>crates/stratum-runner/src/cli.rs:930"]
    EN["ensure_workspace<br/>crates/stratum-runner/src/workspaces.rs:406"]
    SK["workspace_sockets<br/>takes only this owner's entries<br/>crates/stratum-runner/src/workspaces.rs:691"]
    WS["workspace_spec<br/>project binds appended last<br/>crates/stratum-runner/src/profile.rs:677"]
    BO["bind_options<br/>private and non-recursive<br/>crates/stratum-runner/src/docker.rs:223"]
    OP --> CF
    CF --> DF
    DF --> FL
    FL --> LD
    LD --> PA
    PA --> ST
    ST --> EN
    EN --> SK
    SK --> WS
    WS --> BO
```

**What it shows.** The path of one grant from the operator's file to the create body sent to the tenant daemon. The file reaches the runner as one read-only bind, and the runner never mounts the project directories itself. It only names each host path to the daemon when it creates that member's workspace (`deploy/tenant-compose.projects.yml:42`).

**Why it is this way.** D17 keeps the list out of node policy and the admin API so that a compromised administrator session or controller cannot widen what the tenant daemon binds (`docs/design/ADR.md:115`). `bind_mounts` selects entries by member, so another member's workspace gets none of them (`crates/stratum-runner/src/projects.rs:673`). The only runtime callers are the start sweep and `workspace_sockets` (`crates/stratum-runner/src/workspaces.rs:261`), and the job spec builders do not call it.

**Invariant:** a `ProjectMounts` value holds only checked entries, because the only struct literal built from file text is the one `parse` returns after every entry has passed `check_entry` and `check_against` (`crates/stratum-runner/src/projects.rs:639`).

**Invariant:** each entry is mounted read-only unless its mode is `rw`, because the bind's flag is computed from the mode (`crates/stratum-runner/src/projects.rs:158`).

## WS-09.2 What the file is refused for

```mermaid
flowchart TB
    subgraph FILE["the file in load, then the shape in parse"]
        F1["symlink, not regular, over 64 KiB<br/>crates/stratum-runner/src/projects.rs:731"]
        F2["writable by group or others<br/>crates/stratum-runner/src/projects.rs:740"]
        F3["unknown key or version other than 1<br/>crates/stratum-runner/src/projects.rs:609"]
    end
    subgraph ENT["one entry, in file order"]
        E1["member must be did:nostr and 64 hex digits, mode ro or rw<br/>crates/stratum-runner/src/projects.rs:913"]
        E2["source form, top level, home itself, system tree, dot component<br/>crates/stratum-runner/src/projects.rs:985"]
        E3["source clear of every path the runner uses<br/>crates/stratum-runner/src/projects.rs:1005"]
        E4["destination clear of the reserved paths<br/>crates/stratum-runner/src/projects.rs:1018"]
        E5["16 per member by default, configurable from 1 to 32<br/>crates/stratum-runner/src/projects.rs:612<br/>crates/stratum-runner/src/projects.rs:633"]
    end
    subgraph REL["against earlier entries"]
        R1["same or nested destination, same source, one member<br/>crates/stratum-runner/src/projects.rs:1036"]
        R2["nested source, any member<br/>crates/stratum-runner/src/projects.rs:1049"]
        R3["same source for two members when either is rw<br/>crates/stratum-runner/src/projects.rs:1055"]
    end
    subgraph OWN["after parse, at serve"]
        F4["owner as seen may be host root<br/>crates/stratum-runner/src/cli.rs:626"]
    end
    subgraph HOST["only on the host, by check-project-mounts"]
        H1["owner is uid 0, ancestors root's alone to write<br/>crates/stratum-runner/src/cli.rs:789"]
        H2["each source exists, is a directory, has no symlink, is canonical<br/>crates/stratum-runner/src/projects.rs:1066"]
    end
    FILE --> ENT --> REL --> OWN --> HOST
```

**What it shows.** The refusal ladder in the order the runner applies it: the file's metadata in `load` (`crates/stratum-runner/src/projects.rs:731`), then `parse`'s shape, entry and relation checks (`crates/stratum-runner/src/projects.rs:595`), then the owner as seen (`crates/stratum-runner/src/cli.rs:626`), then the host-only checks the runner cannot make. A file with a bad entry and a non-root owner is therefore refused for the entry first. Source system roots number 17 (`crates/stratum-runner/src/projects.rs:64`) and reserved destinations 20 (`crates/stratum-runner/src/projects.rs:72`). The owner rule accepts uid 0 only where the uid map is the identity map, and otherwise only the overflow uid, which is how host root shows under a rootless daemon (`crates/stratum-runner/src/projects.rs:808`), and that rule is applied by the caller after `parse` has returned.

**Why it is this way.** A source that lies inside another's, for any member, is refused because through a writable outer mount a member could swap a component of the inner path for a link and redirect the inner bind at its next creation (`crates/stratum-runner/src/projects.rs:1046`). A source shared between members is refused when either entry is `rw`, because either member could plant a git hook that runs in the other's workspace (`crates/stratum-runner/src/projects.rs:1052`). The host check exists because the runner's container cannot see host paths, and the runner says so in its start log (`crates/stratum-runner/src/cli.rs:1159`).

The guide states two limits of these rules as deliberate. The rules compare sources as text, so one directory reachable under two paths through a host bind mount defeats the nesting and shared-`rw` rules, and the operator must keep each source under one path (`docs/guides/project-mounts.md:58`, `crates/stratum-runner/src/projects.rs:1032`). The runner protects the tenant user's home only when its data root sits at the rootless default beneath it, a heuristic its own comment calls its only view of the home (`crates/stratum-runner/src/projects.rs:232`, `crates/stratum-runner/src/projects.rs:252`, `docs/guides/project-mounts.md:45`). The host check's `--tenant-home` is the reliable route (`crates/stratum-runner/src/cli.rs:748`).

## WS-09.3 Revocation at start

```mermaid
sequenceDiagram
    autonumber
    participant SE as settle_project_mounts<br/>crates/stratum-runner/src/cli.rs
    participant RN as remove_stale_workspaces<br/>crates/stratum-runner/src/workspaces.rs
    participant DM as tenant daemon
    participant HD as hold
    SE->>DM: ask for the data root (crates/stratum-runner/src/cli.rs:937)
    DM-->>SE: root or no answer, no answer stops the start (crates/stratum-runner/src/cli.rs:939)
    SE->>SE: refuse any source on that root (crates/stratum-runner/src/cli.rs:941)
    SE->>RN: sweep before serving (crates/stratum-runner/src/cli.rs:948)
    RN->>DM: list this node's workspace workers (crates/stratum-runner/src/workspaces.rs:250)
    DM-->>RN: workers, a failed list refuses the start (crates/stratum-runner/src/workspaces.rs:252)
    loop each worker that is this node's workspace role
        RN->>RN: compare its project binds with the file (crates/stratum-runner/src/workspaces.rs:263)
        alt binds match
            RN->>RN: leave it (crates/stratum-runner/src/workspaces.rs:264)
        else binds differ or the worker will not inspect
            RN->>DM: force remove (crates/stratum-runner/src/workspaces.rs:282)
            opt the daemon will not remove it and it names an owner
                RN->>HD: hold the owner, ensure and attach refused (crates/stratum-runner/src/workspaces.rs:293)
            end
        end
    end
    Note over RN,DM: an attach or ensure that finds other mounts removes the worker too,<br/>crates/stratum-runner/src/workspaces.rs:489 and crates/stratum-runner/src/workspaces.rs:754
```

**What it shows.** The start sequence from the daemon's data root to the sweep. Only workers labelled with this node and the workspace role are touched, so jobs and other nodes' containers are never listed or inspected: the daemon is asked only for containers carrying both labels (`crates/stratum-runner/src/docker.rs:533`) and each is checked again (`crates/stratum-runner/src/workspaces.rs:257`). The comparison reads each worker's binds that carry bind options, which only project mounts do. A bind that was `ro` and is now `rw` is counted as added, anything else that differs as revoked (`crates/stratum-runner/src/profile.rs:940`).

**Why it is this way.** A revoked entry ends when the runner is recreated, not at the member's next attach (`crates/stratum-runner/src/cli.rs:948`). A worker the daemon will not remove does not stop the start, because refusing the whole node would not end that worker's access and would stop every other member's service. It is logged and its owner is held (`crates/stratum-runner/src/workspaces.rs:286`). `release_held` retries the removal at the owner's next ensure or attach (`crates/stratum-runner/src/workspaces.rs:360`). The sweep compares project binds only, since fixed mounts depend on the slot, which a start does not check (`crates/stratum-runner/src/workspaces.rs:229`). The next ensure compares every mount and returns `reused: true` only when nothing differs (`crates/stratum-runner/src/workspaces.rs:471`). An attach that finds differing mounts removes the worker and answers 409 with field `mounts` (`crates/stratum-runner/src/workspaces.rs:756`).

**Debt:** a worker whose inspect fails is removed as if its mounts could not be shown to be granted, so a transient daemon failure at start can remove a current worker and end its sessions: the listing turns every failed inspect into an unreadable worker (`crates/stratum-runner/src/docker.rs:556`), the sweep removes it (`crates/stratum-runner/src/workspaces.rs:270`), and the contract names it follow-up FU1 (`docs/expectations/project-mounts.md:97`).

**Debt:** one listed container whose ID does not parse fails the whole list and so refuses the start: the listing returns an error for an ID that does not parse (`crates/stratum-runner/src/docker.rs:550`), the sweep maps any list error to a refused start (`crates/stratum-runner/src/workspaces.rs:252`), and the contract names it FU3 (`docs/expectations/project-mounts.md:98`).

## WS-09.4 Who is trusted with the file

```mermaid
flowchart TB
    subgraph NOT["cannot reach the list"]
        N1["member request<br/>docs/guides/project-mounts.md:9"]
        N2["node policy and the admin API<br/>docs/design/ADR.md:115"]
        N3["a job or another member's workspace<br/>crates/stratum-runner/src/workspaces.rs:691"]
    end
    subgraph ROOT["root on the host"]
        R1["file owned by root, directories above it root's alone<br/>crates/stratum-runner/src/projects.rs:866"]
        R2["file not writable by group or others<br/>crates/stratum-runner/src/projects.rs:740"]
    end
    subgraph RUN["the runner at start"]
        U1["owner as seen may be host root<br/>crates/stratum-runner/src/cli.rs:626"]
        U2["no source may contain the file or its directory<br/>crates/stratum-runner/src/projects.rs:209"]
        U3["needs the file's host path or refuses<br/>crates/stratum-runner/src/cli.rs:598"]
    end
    subgraph TRUSTED["trusted beyond the list"]
        T1["controller: names the owner on ensure<br/>docs/guides/project-mounts.md:170"]
    end
    ROOT --> RUN
    NOT -. no path .-> ROOT
    TRUSTED --> RUN
```

**What it shows.** Who can change the grant and what the runner does to notice tampering. The file's host path is a required flag, and `serve` refuses without it, so that no source can contain the file or its directory. Through a writable bind of either, a member could rewrite the list the next start reads (`crates/stratum-runner/src/projects.rs:198`). The runner's owner check is deliberately weaker than the host's: it refuses only an owner host root cannot show as (`crates/stratum-runner/src/projects.rs:807`), and the host check is the authority (`crates/stratum-runner/src/cli.rs:789`).

**Why it is this way.** D17 weighed node policy or an admin route and rejected both: a compromised administrator session or the controller could then widen what the tenant daemon binds (`docs/design/ADR.md:115`). The cost is that two checks live outside the running node. The guide states the controller's remaining reach: it is already trusted with slot assignment and now also reaches host directories through the owner an ensure names (`docs/guides/project-mounts.md:170`).

**Invariant:** the runner reads the file once and keeps the checked list in memory, because the serve path has one caller of `project_mounts`, in `run` (`crates/stratum-runner/src/cli.rs:1059`), and that calls `load` once (`crates/stratum-runner/src/cli.rs:611`).

## WS-09.5 What `rw` gives the workspace

```mermaid
flowchart TB
    RW["entry with mode rw<br/>crates/stratum-runner/src/projects.rs:102"]
    BIND["writable bind, propagation and recursion options only<br/>crates/stratum-runner/src/docker.rs:226"]
    SB["inside the workspace<br/>no capabilities, no-new-privileges, no network<br/>crates/stratum-runner/src/profile.rs:555"]
    PL["planted by code in the workspace<br/>git hooks, git config, build scripts, links<br/>docs/guides/project-mounts.md:144"]
    HO["run on the host<br/>as whoever next uses the checkout<br/>docs/guides/project-mounts.md:144"]
    SH["two members share one rw source<br/>refused<br/>crates/stratum-runner/src/projects.rs:1059"]
    RO["ro entry<br/>mount's own read-only flag<br/>crates/stratum-runner/src/projects.rs:158"]
    RW --> BIND
    BIND --> PL
    SB -. does not cover the host side .-> PL
    PL --> HO
    SH -. closes the member to member route .-> PL
    RO -. no write route .-> BIND
```

**What it shows.** The risk the workspace's hardening does not close. The container drops every capability, sets `no-new-privileges` and has no network (`crates/stratum-runner/src/profile.rs:555`). None of that stops a write through a writable bind from being run later by a host user, and the guide lists the routes: `.git/config`, `.git/hooks`, build scripts and planted links (`docs/guides/project-mounts.md:144`).

**Why it is this way.** D17 records as a cost that the Engine API offers neither `nosuid` nor `nodev` for a bind (`docs/design/ADR.md:115`), so `bind_options` sets only propagation and recursion (`crates/stratum-runner/src/docker.rs:226`). The guide says `no-new-privileges` covers what `nosuid` would, and that nothing covers `nodev` (`docs/guides/project-mounts.md:68`). The runner closes only the route between members, by refusing a shared source when either entry is `rw` (`crates/stratum-runner/src/projects.rs:1055`). The guide states a second limit as deliberate: a re-granted source still holds what an earlier `rw` grantee left, and the runner refuses only a concurrent share (`docs/guides/project-mounts.md:59`).

## WS-09.6 Repositories, worktrees and the workspace layout

```mermaid
flowchart TB
    subgraph HOST["host directories, one per entry"]
        H1["repository, rw<br/>deploy/examples/project-mounts.example.toml:37"]
        H2["linked worktree, a sibling, rw<br/>deploy/examples/project-mounts.example.toml:42"]
        H3["reference material, ro, other destination<br/>deploy/examples/project-mounts.example.toml:48"]
    end
    subgraph WSC["inside one member's workspace"]
        W1["/workspace, the slot<br/>reserved destination<br/>crates/stratum-runner/src/projects.rs:73"]
        W2["each source at its own path by default<br/>crates/stratum-runner/src/projects.rs:921"]
        W3["meta sets under /workspace/meta-sets<br/>docs/guides/multi-repo-workspaces.md:34"]
    end
    NEST["a source inside another's is refused,<br/>so worktree and repository stay siblings<br/>crates/stratum-runner/src/projects.rs:1049"]
    H1 --> W2
    H2 --> W2
    H3 --> W2
    H1 -.-> NEST
    H2 -.-> NEST
    W1 --- W3
```

**What it shows.** How a multi-repository checkout fits the layout. A linked worktree's `.git` file names the repository's `.git/worktrees/` by host path, so both are mounted at their own paths read-write, as siblings (`docs/guides/project-mounts.md:132`). The destination defaults to the source for that reason (`crates/stratum-runner/src/projects.rs:921`). The slot at `/workspace` stays the member's own storage, and a destination at or around it is refused (`crates/stratum-runner/src/projects.rs:73`). The `meta` tool's worktree sets live inside that slot, not in a project mount (`docs/guides/multi-repo-workspaces.md:34`).

**Why it is this way.** Project directories are not part of the slot, so the slot's wipe and reassignment never touch them and they follow the member, not the slot (`docs/guides/project-mounts.md:10`). Nested sources are refused for every member so that a worktree under its repository is impossible. The guide therefore asks for siblings (`docs/guides/project-mounts.md:135`). Git inside the workspace then needs `safe.directory`, since files owned by the operator show as an unmapped uid there (`docs/guides/project-mounts.md:137`).
