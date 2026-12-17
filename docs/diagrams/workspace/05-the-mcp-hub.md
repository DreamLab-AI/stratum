---
id: WS-05
title: The MCP hub
area: workspace
governing:
  - docs/design/ADR.md
  - docs/expectations/step-4b-profile.md
adrs: [D15]
sources:
  - crates/stratum-hub/src/lib.rs
  - crates/stratum-hub/src/main.rs
  - crates/stratum-hub/src/config.rs
  - crates/stratum-hub/src/hub.rs
  - crates/stratum-hub/src/resident.rs
  - crates/stratum-hub/src/per_connection.rs
  - crates/stratum-hub/src/proc.rs
  - crates/stratum-hub/src/http.rs
  - crates/stratum-hub/src/rpc.rs
  - crates/stratum-hub/src/socket.rs
  - deploy/examples/hub.example.toml
  - docs/design/ADR.md
  - docs/expectations/step-4b-profile.md
verified_commit: 131594a05271fee5127352597ceefc3213fb4328
---
## For developers

`stratum-hub` is tier 3 of D15 made concrete: a host daemon that runs stdio MCP servers on behalf of workspace containers and exposes them on Unix sockets, so the workspace holds no credentials and needs no network (`crates/stratum-hub/src/lib.rs:1`). Commands, arguments and credentials live in one host-only TOML file, and a request selects a configured name and nothing else (`crates/stratum-hub/src/lib.rs:29`).

There are two kinds of server. A `resident` server is one long-lived child shared by every client and served as MCP streamable HTTP on one listener. A `per_connection` server gets a socket of its own and a fresh child per connection, which suits stateful servers (`crates/stratum-hub/src/lib.rs:10`). The workspace profile reaches residents through `requires = ["hub:<name>"]` entries (`deploy/workhorse/profile.toml` is read in WS-01).

This topic does not cover the in-workspace bridge that turns a socket name into a host name, or any individual MCP server the hub runs.

**Tension (D15 scope vs deployment):** D15 says the hub is node-shared and meant for a single-operator node, with a hub per member waiting on the package contract (`docs/design/ADR.md:83`), yet a resident child is shared by every client that reaches the socket (`crates/stratum-hub/src/lib.rs:10`). On a node with several members, one member's call and another's reach the same process.

**Debt:** the example file says its address and name values are examples and each deployment must supply its own (`deploy/examples/hub.example.toml:8`).

## For the business

Some tools an assistant uses need a password or an API key, such as a research service or a code-review consultant. The hub keeps those keys on the host, in a file the member's workspace can never see, and lets the workspace use the tool without ever holding the key. If the workspace were compromised, the key would not be inside it.

The hub also limits what a caller can do. It cannot choose which program runs, only which of the administrator's listed tools to talk to, and it caps request sizes, times and numbers in flight so one busy or hostile caller cannot starve the others.

At present one hub serves the whole node, which suits a node run by a single operator. Separate hubs per member are planned, not built.

## WS-05.1 Where the hub sits

```mermaid
flowchart TB
    subgraph WSC["workspace container, no network"]
        direction TB
        BR["bridge maps a socket name to a host name<br/>crates/stratum-hub/src/lib.rs:12"]
        HR["harness calls http on the hub name<br/>deploy/examples/hub.example.toml:27"]
    end
    subgraph HOST["host, root-owned config"]
        direction TB
        SD["socket directory, bind-mounted into workspaces<br/>deploy/examples/hub.example.toml:12"]
        HUB["stratum-hub daemon<br/>crates/stratum-hub/src/hub.rs:65"]
        CFG["hub.toml: commands, arguments, env files<br/>crates/stratum-hub/src/config.rs:492"]
        CH["MCP child processes<br/>crates/stratum-hub/src/proc.rs:97"]
    end
    HR --> BR
    BR --> SD
    SD --> HUB
    HUB --> CFG
    HUB --> CH
```

**What it shows.** The workspace's only route to a tool is a socket in a shared directory. The hub reads the host-only config, starts children and answers on those sockets.

**Why it is this way.** A workspace is a container with `network_mode: none` and reaches host services only through sockets in a bind-mounted directory (`crates/stratum-hub/src/lib.rs:3`). D15 chose services outside the workspace over a general plugin API so no plugin gets write access to harness configuration (`docs/design/ADR.md:81`).

**Invariant:** the workspace is untrusted, and nothing it sends selects a command, argument, environment value, working directory or target (`crates/stratum-hub/src/lib.rs:29`).

## WS-05.2 Resident versus per-connection

```mermaid
flowchart TB
    CFG["each server entry names a kind<br/>crates/stratum-hub/src/config.rs:164"]
    RES["resident: one child, shared by every client<br/>crates/stratum-hub/src/resident.rs:340"]
    PCN["per_connection: one child per connection<br/>crates/stratum-hub/src/per_connection.rs:90"]
    RSOCK["one listener, path selects the server<br/>crates/stratum-hub/src/http.rs:174"]
    PSOCK["one socket per server, named after it<br/>crates/stratum-hub/src/lib.rs:22"]
    SL["stateless servers only<br/>crates/stratum-hub/src/lib.rs:15"]
    MAXC["max_connections bounds live children<br/>crates/stratum-hub/src/per_connection.rs:117"]
    NAME["a name that looks like name-port is refused<br/>crates/stratum-hub/src/config.rs:465"]
    CFG --> RES
    CFG --> PCN
    RES --> RSOCK
    RES --> SL
    PCN --> PSOCK
    PCN --> MAXC
    CFG --> NAME
```

**What it shows.** The kind decides the process model and the socket shape. Residents share one child and one listener, and per-connection servers pipe a socket straight to a fresh child until either side closes.

**Why it is this way.** A shared child cannot keep per-client state, so residents must be stateless and the hub answers `initialize` itself so a client's handshake never reaches the child (`crates/stratum-hub/src/lib.rs:15`). Names are checked because the bridge would mistake `name-8080` for a name and port (`crates/stratum-hub/src/lib.rs:84`).

**Invariant:** a per-connection child, and everything it started, is stopped when the connection closes (`crates/stratum-hub/src/per_connection.rs:4`).

## WS-05.3 Request path on a resident server

```mermaid
sequenceDiagram
    autonumber
    participant CL as workspace client
    participant HT as handle and post<br/>crates/stratum-hub/src/http.rs
    participant RP as rpc<br/>crates/stratum-hub/src/rpc.rs
    participant RS as Resident<br/>crates/stratum-hub/src/resident.rs
    CL->>HT: POST /name/mcp (crates/stratum-hub/src/http.rs:149)
    HT->>HT: unknown name is 404, body over the limit is 413 (crates/stratum-hub/src/http.rs:226)
    HT->>RP: parse body, batch bounded to 64 (crates/stratum-hub/src/rpc.rs:249)
    HT->>RS: try_admit, over the in-flight limit is 503 with Retry-After (crates/stratum-hub/src/http.rs:253)
    alt initialize
        HT->>RS: initialize_result from the cached child answer (crates/stratum-hub/src/http.rs:268)
    else client notification
        Note over HT: not forwarded, a shared child would cancel another client's call,<br/>crates/stratum-hub/src/http.rs:280
    else request
        HT->>RP: is_allowed_method (crates/stratum-hub/src/rpc.rs:34)
        RP-->>HT: not on the list gives error -32601 (crates/stratum-hub/src/http.rs:300)
        HT->>RS: request under a remapped id (crates/stratum-hub/src/resident.rs:399)
        RS-->>HT: answer, client id restored
    end
    HT-->>CL: JSON reply, or 202 when there is nothing to say
```

**What it shows.** A POST selects a configured resident by exact path, is bounded and parsed, takes a place among the requests in flight, and each message in it is handled by kind. Only an allowlisted set of methods reaches the child, and the reply comes back with the client's own id.

**Why it is this way.** The place among the requests in flight is taken only after the whole body is read, so slow bodies cannot hold every place (`crates/stratum-hub/src/http.rs:247`). Ids are rewritten because many clients share one child (`crates/stratum-hub/src/resident.rs:1`).

**Invariant:** only `tools/*`, `resources/list|read|templates/list`, `prompts/*`, `completion/complete` and `ping` reach a child, and any other method answers -32601 whatever its id (`crates/stratum-hub/src/rpc.rs:20`).

## WS-05.4 Child process environment and sockets

```mermaid
flowchart TB
    ENV0["start from nothing"]
    ENV1["PATH, HOME, LANG only<br/>crates/stratum-hub/src/proc.rs:21"]
    ENV2["then the server's env table, then its env_file<br/>crates/stratum-hub/src/proc.rs:97"]
    ENV3["env_file must be a regular file, no group or other bits, owned by root or the hub user<br/>crates/stratum-hub/src/config.rs:674"]
    USR["run as the server's own user and group when named<br/>crates/stratum-hub/src/lib.rs:32"]
    PG["one process group per child, stop leaves nothing behind<br/>crates/stratum-hub/src/proc.rs:1"]
    ERR["standard error is counted, not copied, unless stderr is journal<br/>crates/stratum-hub/src/lib.rs:36"]
    STG["socket made in a 0700 staging directory<br/>crates/stratum-hub/src/socket.rs:154"]
    OWN["mode then owner set there, then renamed into place<br/>crates/stratum-hub/src/socket.rs:178"]
    ENV0 --> ENV1
    ENV1 --> ENV2
    ENV3 --> ENV2
    ENV2 --> USR
    USR --> PG
    PG --> ERR
    STG --> OWN
```

**What it shows.** A child starts with an empty environment plus three names, the server's own table and the contents of its env file. Sockets are built so no other user can connect at any moment.

**Why it is this way.** A server left as root with the Docker socket reachable is host root, so the config advice is to name an unprivileged `user` for every server (`crates/stratum-hub/src/lib.rs:32`). The staging directory removes the instant between bind and `chmod` that a bind-then-chmod order leaves at the process's umask (`crates/stratum-hub/src/socket.rs:3`).

**Debt:** the shipped unit does not grant `CAP_FOWNER`, so the order of mode before owner in the binder is load-bearing and commented, not enforced by a type (`crates/stratum-hub/src/socket.rs:160`).

## WS-05.5 Resident lifecycle and restart

```mermaid
stateDiagram-v2
    [*] --> Cold
    Cold --> Starting: first request or warm-up
    Starting --> Running: initialised once
    Starting --> Backoff: start failed
    Running --> Backoff: child died before the stable time
    Running --> Cold: child died after the stable time, failures reset
    Running --> Restarting: three timeouts in a row and a ping unanswered
    Restarting --> Starting: stop signalled
    Backoff --> Starting: retry time reached
    Running --> Closed: hub shutting down
```

**What it shows.** A resident child is started on first use, initialised by the hub exactly once and restarted after it dies. A child that dies soon after starting is retried only after a growing delay, from 500 ms up to 30 seconds. Three timeouts in a row cause the hub to ping the child itself and restart it only if that ping also fails.

**Why it is this way.** Nothing a caller does can cancel a start, orphan a child or restart the child for the others (`crates/stratum-hub/src/resident.rs:1`). The stuck check is in `note_timeout` (`crates/stratum-hub/src/resident.rs:462`) and the delay in `backoff` (`crates/stratum-hub/src/resident.rs:330`), with the stable-time reset in `note_death` (`crates/stratum-hub/src/resident.rs:541`).

**Invariant:** concurrent first requests share one start, which no caller can cancel (`crates/stratum-hub/src/resident.rs:487`).

**Drift:** the example config says an env file is root-owned and mode 0600 (`deploy/examples/hub.example.toml:9`), while the code refuses only group or other permission bits and accepts an owner of root or the hub's own user (`crates/stratum-hub/src/config.rs:674`).

**Open:** the examples name a 30 second stable time as a default, and nothing in this topic's sources says how that figure was chosen (`deploy/examples/hub.example.toml:40`).
