---
id: WS-07
title: The model gateway
area: workspace
governing:
  - docs/design/agent-runtime.md
  - docs/design/ADR.md
  - docs/design/gateway-tools.md
adrs: [D13, D27]
sources:
  - crates/stratum-gateway/src/lib.rs
  - crates/stratum-gateway/src/main.rs
  - crates/stratum-gateway/src/config.rs
  - crates/stratum-gateway/src/gateway.rs
  - crates/stratum-gateway/src/server.rs
  - crates/stratum-gateway/src/server/mcp.rs
  - crates/stratum-gateway/src/consent.rs
  - crates/stratum-gateway/src/ledger.rs
  - crates/stratum-gateway/src/meter.rs
  - crates/stratum-gateway/src/upstream.rs
  - crates/stratum-gateway/src/socket.rs
  - crates/stratum-gateway/src/lock.rs
  - deploy/examples/gateway.example.toml
  - deploy/examples/gateway-consent.example.toml
  - deploy/gcpu/loom-routes.toml
  - deploy/gcpu/loom-tools.profile.inc.toml
  - deploy/workhorse/profile.toml
  - docs/design/agent-runtime.md
  - docs/design/ADR.md
  - docs/design/gateway-tools.md
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

`stratum-gateway` is a host daemon that holds the node's model API keys and gives each member a Unix socket with authorised routes and budgets (`crates/stratum-gateway/src/lib.rs:1`). The workspace has no network, so a harness reaches a model either under the member's own subscription login through the egress proxy, or through this gateway. The proxy confines a subscription route to its vendor's hosts only in its default, allowlist mode: on a single-operator node started with `--allow-any-public-host` those routes are no longer confined, and remain unmetered (`docs/design/ADR.md:17`). The gateway is the first kind of route D09 describes, the metered one (`docs/design/ADR.md:36`).

A chat request goes through six steps, in this order: who, which route, consent, budget, upstream, metering (`crates/stratum-gateway/src/lib.rs:13`). The member is the socket the request arrived on and nothing in the request is read for identity. The request's `model` selects a configured route and nothing else, and no request is passed to a destination the configuration does not name.

Since D27 a route may have a third wire format, `api = "mcp"`, which carries the tools of one MCP server instead of models (`crates/stratum-gateway/src/config.rs:244`, `docs/design/gateway-tools.md:19`). A tool request is `POST /mcp/<route>` on the member's socket (`crates/stratum-gateway/src/server.rs:546`). The route comes from the path, not from a model name, and only a route the operator granted this member, of the `mcp` API, answers (`crates/stratum-gateway/src/server.rs:666`). The body is one JSON-RPC message: four methods are forwarded, two notifications are answered by the gateway, and a `tools/call` must name a tool in the route's `tools` list before anything is reserved or sent (`crates/stratum-gateway/src/server/mcp.rs:22`, `crates/stratum-gateway/src/server/mcp.rs:136`). Each call is one request in the ledger under the tool's name, and a budget may cap requests (`crates/stratum-gateway/src/server.rs:752`, `crates/stratum-gateway/src/config.rs:433`). The route's key goes upstream and nothing of the member's but the checked body does (`crates/stratum-gateway/src/server.rs:1222`). The answer must be a JSON-RPC response to that request, and a `tools/list` answer is cut to the route's tools (`crates/stratum-gateway/src/server/mcp.rs:177`).

This topic does not cover TLS certificate handling beyond the dialer's address rule, the SQLite writer thread's batching, the per-provider request shaping in `shape`, or the Loom's own behaviour behind a tool route.

**Drift (D09 vs profile):** D09 says no shipped profile points a harness at the gateway (`docs/design/ADR.md:36`), while the workhorse profile carries a `model-gateway-opencode` feature that sets an OpenCode provider and default model against the member's gateway socket (`deploy/workhorse/profile.toml:231`).

**Drift (design vs code):** the runtime design describes cost-aware route selection by a nearest-neighbour selector as a sidecar (`docs/design/agent-runtime.md:50`), and this crate has no selection step: the route is the one the request's model name maps to (`crates/stratum-gateway/src/server.rs:638`), or, for a tool request, the one its path names (`crates/stratum-gateway/src/server.rs:666`).

**Open:** whether a stock MCP client (Claude Code, Codex, OpenCode, Antigravity) tolerates a gateway that closes each member connection after one request is untested, and no host has run a tool route (`docs/design/gateway-tools.md:47`).

## For the business

Members can use hosted AI models without ever holding the provider's key. The node's administrator decides which models each member may use, and sets a daily or monthly allowance in tokens, in money, or in number of requests. When an allowance is used up, the request is turned away with a clear message saying which allowance and when it resets.

The same door now carries the organisation's knowledge tools. The administrator names the exact tools a member's agents may use, such as browsing the knowledge graph or following a link between concepts, and the tool server's own credential stays with the node. A tool that is not on the list is declined in the agent's own terms, so it sees a plain "not available" and not a broken server. Each use of a tool is counted as one request against the member, so the node keeps a per-member record of who used what, which the tool server itself cannot give. A member with no request allowance covering the tools has no cap on them, and one expensive search type is held back from the shipped list until the tool server can bound it.

Using a model hosted outside the organisation needs a recorded consent from the member, tied to the specific provider and the class of data it will see. If the provider or the data class changes, the old consent no longer counts.

Models that run on the organisation's own machines need no consent and are held to staying on the private network. Prompts and answers are never stored by the gateway, only counts of use.

## WS-07.1 The gateway in the workspace picture

```mermaid
flowchart TB
    subgraph WSC["workspace container, no network"]
        direction TB
        HAR["harness, OpenCode in the shipped profile<br/>deploy/workhorse/profile.toml:231"]
        MCPC["harness MCP client, opt-in profile feature<br/>deploy/gcpu/loom-tools.profile.inc.toml:22"]
        BRG["bridge on loopback port 8119<br/>deploy/workhorse/profile.toml:212"]
    end
    subgraph HOST["host"]
        direction TB
        SOCK["one socket per member, in that member's own directory<br/>crates/stratum-gateway/src/lib.rs:7"]
        GW["stratum-gateway holds the route keys, root-owned files<br/>crates/stratum-gateway/src/lib.rs:7"]
        CNS["consent file, outside every workspace<br/>crates/stratum-gateway/src/consent.rs:1"]
        DB["usage database, counters only<br/>crates/stratum-gateway/src/lib.rs:45"]
        UP["upstream model, local or remote<br/>crates/stratum-gateway/src/upstream.rs:1"]
        TS["upstream tool server, an mcp route<br/>deploy/gcpu/loom-routes.toml:34"]
    end
    HAR --> BRG
    MCPC --> BRG
    BRG --> SOCK
    SOCK --> GW
    GW --> CNS
    GW --> DB
    GW --> UP
    GW --> TS
```

**What it shows.** The harness talks to a loopback address inside its container. A bridge carries that to the member's socket, and the host daemon does everything else. Chat and tool requests share the bridge, the socket and the ledger, and differ in the upstream they reach.

**Why it is this way.** The runner mounts a member's socket directory into that member's workspace alone (`crates/stratum-gateway/src/lib.rs:7`), and the key never enters the workspace. The profile sets a placeholder key because the gateway ignores whatever a harness sends as one (`deploy/workhorse/profile.toml:214`). The tool profile feature writes no header at all for the same reason (`deploy/gcpu/loom-tools.profile.inc.toml:16`). D27 chose the gateway over the MCP hub because the hub has no per-member grant, budget or ledger (`docs/design/gateway-tools.md:11`).

**Invariant:** a key appears in no log, error or answer: an upstream's 401 or 403 is replaced, and an answer that contains the route's key is withheld (`crates/stratum-gateway/src/lib.rs:43`, `crates/stratum-gateway/src/server.rs:1477`).

**Invariant:** nothing the member sends selects the destination or the credential: the request target is the route's own path prefix plus a fixed suffix, the connection goes to the route's host, a tool route forwards no header of the member's, and the key is the one read from the route's `key_file` (`crates/stratum-gateway/src/server.rs:1191`, `crates/stratum-gateway/src/server.rs:1328`, `crates/stratum-gateway/src/server.rs:1222`, `crates/stratum-gateway/src/config.rs:929`).

**Debt:** the model name `default` is a convention, not configuration. The operator's gateway must offer a model of that name on an OpenAI-style route, and a member not granted it gets a 404 from OpenCode until they set their own model (`deploy/workhorse/profile.toml:219`).

## WS-07.2 Request path

```mermaid
sequenceDiagram
    autonumber
    participant HR as harness
    participant SV as Call handle and forward<br/>crates/stratum-gateway/src/server.rs
    participant CN as Consents<br/>crates/stratum-gateway/src/consent.rs
    participant LG as Ledger<br/>crates/stratum-gateway/src/ledger.rs
    participant UP as upstream
    HR->>SV: POST on the member's socket (crates/stratum-gateway/src/server.rs:544)
    SV->>SV: select route by endpoint API and model name (crates/stratum-gateway/src/server.rs:913)
    Note over SV: no granted route offers the model, answer is 404 model_not_found,<br/>crates/stratum-gateway/src/server.rs:914
    SV->>CN: usable, remote routes only (crates/stratum-gateway/src/server.rs:597)
    CN-->>SV: Recorded, Missing or Unavailable (crates/stratum-gateway/src/consent.rs:130)
    SV->>SV: server-side tools refused unless the route allows them (crates/stratum-gateway/src/server.rs:926)
    SV->>LG: reserve the worst case against every covering budget (crates/stratum-gateway/src/server.rs:973)
    LG-->>SV: Hold, or a refusal with the budget, limit and reset time (crates/stratum-gateway/src/ledger.rs:483)
    SV->>UP: build request with the route's key (crates/stratum-gateway/src/server.rs:994)
    UP-->>SV: answer, whole or streamed
    SV->>LG: usage reported replaces the reservation (crates/stratum-gateway/src/ledger.rs:1038)
    SV-->>HR: answer forwarded
```

**What it shows.** This is a chat request. The checks are in a fixed order, and each refusal is a distinct error code: model not found, consent required, consent unavailable, and budget exhausted with status 429. The reservation is taken before the request is sent, and settled when the hold is dropped. A tool request takes the same slots and the same consent gate but a different path, drawn in WS-07.6.

**Why it is this way.** A member who asks for a model on a route not granted to them learns nothing about routes that are not theirs, so an ungranted model and a nonexistent one give the same answer (`crates/stratum-gateway/src/server.rs:913`). The budget check and the reservation are one step under one lock, so concurrent requests cannot both fit under the same remaining allowance (`crates/stratum-gateway/src/ledger.rs:483`). The body is taken within the member's byte permits, and the consent refusal is built in one place for both chat and tool requests (`crates/stratum-gateway/src/server.rs:790`, `crates/stratum-gateway/src/server.rs:834`).

**Invariant:** no request is ever passed through to a destination the configuration does not name (`crates/stratum-gateway/src/lib.rs:17`).

## WS-07.3 Consent states

```mermaid
stateDiagram-v2
    [*] --> Unavailable
    Unavailable --> Missing: file read, no matching record
    Unavailable --> Recorded: file read, record matches
    Missing --> Recorded: operator records consent
    Recorded --> Missing: route reclassified or repointed
    Recorded --> Unavailable: file unreadable or invalid
    Missing --> Unavailable: file unreadable or invalid
```

**What it shows.** Consent is a verdict, not a flag: recorded, missing, or unavailable when the file cannot be read, in which case no remote route is allowed. A record matches only while member, route, data class and upstream host all equal the current configuration.

**Why it is this way.** A route that is reclassified or pointed elsewhere needs a new consent (`crates/stratum-gateway/src/consent.rs:3`). The file is re-read whenever it changes (`crates/stratum-gateway/src/consent.rs:114`), and `readyz` reports not ready when it cannot be used (`crates/stratum-gateway/src/server.rs:581`).

**Tension (D09 text vs code):** D09 describes consent by a client-signed grant, while the gateway reads consent from an operator-written file, a difference the ADR itself records (`docs/design/ADR.md:36`, `crates/stratum-gateway/src/consent.rs:1`).

**Invariant:** a local route needs no consent and a remote route with no readable consent file is refused, for a tool route as for a chat route (`crates/stratum-gateway/src/server.rs:597`, `crates/stratum-gateway/src/server.rs:698`).

## WS-07.4 Ledger and meter

```mermaid
flowchart TB
    RSV["reserve: used plus held plus requested must fit every covering budget<br/>crates/stratum-gateway/src/ledger.rs:483"]
    CALL["a tool call asks for one request and no tokens, and only a requests limit can refuse it<br/>crates/stratum-gateway/src/ledger.rs:315"]
    HOLD["Hold: settled once, by release or by drop<br/>crates/stratum-gateway/src/ledger.rs:904"]
    NS["never sent upstream: charged nothing<br/>crates/stratum-gateway/src/ledger.rs:890"]
    END["answer ended properly: the upstream's reported output, else answer bytes<br/>crates/stratum-gateway/src/ledger.rs:985"]
    CUT["stream cut: larger of bytes received and last reported count<br/>crates/stratum-gateway/src/ledger.rs:985"]
    LOST["sent, no answer: the whole reserved output is charged<br/>crates/stratum-gateway/src/ledger.rs:985"]
    ONE["a tool call that was sent: one request, whatever was reported<br/>crates/stratum-gateway/src/ledger.rs:994"]
    CAP["any report capped at four times the reservation, plus an input allowance<br/>crates/stratum-gateway/src/ledger.rs:51"]
    MET["meter reads usage from a whole body or from the lines of a stream, and none from a tool route<br/>crates/stratum-gateway/src/meter.rs:60"]
    WR["writer thread adds each settled request to SQLite and syncs<br/>crates/stratum-gateway/src/ledger.rs:823"]
    RSV --> CALL
    RSV --> HOLD
    CALL --> HOLD
    HOLD --> NS
    HOLD --> END
    HOLD --> CUT
    HOLD --> LOST
    HOLD --> ONE
    END --> CAP
    MET --> END
    CAP --> WR
    ONE --> WR
```

**What it shows.** Every chat request reserves its worst case up front and is settled exactly once. What the upstream reports replaces the reservation, and a cut or silent answer is charged conservatively. A tool call reserves one request and no tokens, and is charged that one request if it was sent, however it ended.

**Why it is this way.** What an upstream reports is not trusted without bound, so a count is capped at a multiple of what the request reserved and the database is repaired at start if a counter is not a whole number (`crates/stratum-gateway/src/ledger.rs:13`). Usage is counted per member, UTC day, route and model, and for a tool route the model column holds the tool's name (`crates/stratum-gateway/src/server.rs:773`, `docs/design/gateway-tools.md:23`). A tool call is checked against a `requests` limit only, so a spent token or cost budget does not refuse it, and a member with no budget that covers a tool route has no cap on tool calls (`crates/stratum-gateway/src/ledger.rs:511`, `docs/design/gateway-tools.md:42`). A `requests` limit counts calls in flight and also chat requests on the routes the budget covers (`crates/stratum-gateway/src/ledger.rs:282`, `crates/stratum-gateway/src/config.rs:433`).

**Debt:** a request in flight when the process is killed is never settled and so is not counted, at most `max_in_flight_per_member` requests per member (`crates/stratum-gateway/src/ledger.rs:9`).

**Open:** a budget with no `routes` list covers every route, including one since removed from the configuration, so a budget's reach can outlive the route it was written for (`crates/stratum-gateway/src/config.rs:434`).

## WS-07.5 Configuration

```mermaid
flowchart TB
    CFG["Config, every table refuses unknown keys<br/>crates/stratum-gateway/src/config.rs:468"]
    LIM["Limits: body, in-flight bytes, timeouts, connections<br/>crates/stratum-gateway/src/config.rs:69"]
    RT["Route: name, API style, locality, data class, models or tools, key file<br/>crates/stratum-gateway/src/config.rs:376"]
    API["API style: openai, anthropic or mcp<br/>crates/stratum-gateway/src/config.rs:235"]
    KIND["mcp route offers tools and refuses models, prices and token fields<br/>crates/stratum-gateway/src/config.rs:980"]
    LOC["local resolves only to non-public addresses, remote only to public ones<br/>crates/stratum-gateway/src/upstream.rs:112"]
    MB["Member: id and granted routes<br/>crates/stratum-gateway/src/config.rs:447"]
    BG["Budget: day or month, tokens, cost or requests, optional route list<br/>crates/stratum-gateway/src/config.rs:426"]
    SOK["socket path at most 107 bytes, member key takes 64<br/>crates/stratum-gateway/src/config.rs:24"]
    LCK["two advisory locks, socket directory then state directory<br/>crates/stratum-gateway/src/lock.rs:1"]
    CFG --> LIM
    CFG --> RT
    CFG --> MB
    RT --> API
    API --> KIND
    RT --> LOC
    MB --> BG
    CFG --> SOK
    CFG --> LCK
```

**What it shows.** The host-only file defines routes, members and their budgets. It is checked as far as can be done without opening a connection, including the ownership and mode of every file it names. A route is either a model route or a tool route, and the file is refused if it mixes the two sets of keys.

**Why it is this way.** A lock answers whether another gateway is serving, because under the shipped unit root without `CAP_DAC_OVERRIDE` cannot connect to another user's 0600 socket, so a live socket looks dead (`crates/stratum-gateway/src/lock.rs:3`). The member's socket is created in a staging directory and then renamed into place, as the hub does (`crates/stratum-gateway/src/socket.rs:1`). A file that uses `api = "mcp"` or `tools` is refused whole by an older gateway, so a route is removed before a downgrade (`docs/design/gateway-tools.md:19`).

**Invariant:** a key is never sent in clear across the network: a route with `key_file` cannot set `plaintext_lan` (`crates/stratum-gateway/src/config.rs:899`), and plain http without `plaintext_lan` is accepted only to a loopback host (`crates/stratum-gateway/src/config.rs:885`).

## WS-07.6 A tool call, from the harness to the tool server

```mermaid
sequenceDiagram
    autonumber
    participant HR as harness
    participant BR as bridge<br/>deploy/gcpu/loom-tools.profile.inc.toml
    participant SV as tools<br/>crates/stratum-gateway/src/server.rs
    participant MC as read_message<br/>crates/stratum-gateway/src/server/mcp.rs
    participant LG as Ledger<br/>crates/stratum-gateway/src/ledger.rs
    participant UP as tool server
    HR->>BR: POST on loopback port 8119 at the route's path (deploy/gcpu/loom-tools.profile.inc.toml:24)
    BR->>SV: same request on the member's socket (crates/stratum-gateway/src/server.rs:546)
    SV->>SV: route from the path, granted and of the mcp API, else 404 route_not_found (crates/stratum-gateway/src/server.rs:666)
    SV->>SV: method gate, anything but POST is 405 with Allow POST (crates/stratum-gateway/src/server.rs:683)
    SV->>SV: an Origin header is 403, a non-JSON content-type is 415 (crates/stratum-gateway/src/server.rs:1639)
    SV->>SV: in-flight slot, the body within the byte permits, then consent for a remote route (crates/stratum-gateway/src/server.rs:690)
    SV->>MC: body and route (crates/stratum-gateway/src/server.rs:701)
    MC->>MC: method must be one of four, else 200 with error -32601 method_not_allowed (crates/stratum-gateway/src/server/mcp.rs:121)
    MC->>MC: allowlist check, tool must be in the route's tools, else -32601 tool_not_allowed (crates/stratum-gateway/src/server/mcp.rs:136)
    MC-->>SV: the body rebuilt from the fields that were read (crates/stratum-gateway/src/server/mcp.rs:144)
    SV->>LG: reserve one request under the tool's name (crates/stratum-gateway/src/server.rs:781)
    LG-->>SV: Hold, or 429 budget_exhausted naming the requests limit (crates/stratum-gateway/src/ledger.rs:511)
    SV->>SV: key from key_file as the bearer by default, no header of the member's (crates/stratum-gateway/src/server.rs:1245)
    SV->>UP: POST to the route's base_url, answer waited for (crates/stratum-gateway/src/server.rs:1345)
    UP-->>SV: one JSON answer
    SV->>SV: answer check, the key scan then JSON-RPC 2.0 with the same id (crates/stratum-gateway/src/server.rs:1477 and crates/stratum-gateway/src/server/mcp.rs:182)
    SV->>SV: tools/list answer cut to the route's tools (crates/stratum-gateway/src/server/mcp.rs:219)
    SV->>LG: Hold dropped, one request charged (crates/stratum-gateway/src/ledger.rs:994)
    SV-->>HR: answer forwarded, logged with method, tool and error code (crates/stratum-gateway/src/server.rs:1504)
```

**What it shows.** The gateway decides in a fixed order: which route, which method, where from, which JSON-RPC method, which tool, how many requests are left, and only then does the route's key go upstream. The key is sent as a bearer unless the route sets another `auth` style (`crates/stratum-gateway/src/config.rs:933`). The answer is checked on the way back as a response to the request that was sent. The handshake and the listing are authorised and logged but cost nothing, and only a `tools/call` takes a hold (`crates/stratum-gateway/src/server.rs:720`).

**Why it is this way.** Unknown, not granted and not an mcp route are one answer, given before the method gate and before any slot is taken, so probing for names costs nothing and teaches nothing (`crates/stratum-gateway/src/server.rs:653`). A method or tool the route does not carry gets HTTP 200 with a JSON-RPC error, which a stock client shows its model, where an HTTP error reads as a broken server (`crates/stratum-gateway/src/server/mcp.rs:72`). An upstream answer that is a 202 or not JSON is refused and still charged, because the request ran (`crates/stratum-gateway/src/server.rs:1409`). The HP allowlist leaves `loom.sparql` out on purpose: the Loom runs a SPARQL query with no deadline, and the gateway's timeout frees the member's slot without stopping the work (`docs/design/gateway-tools.md:41`, `deploy/gcpu/loom-routes.toml:37`). Decision D27, 18 December 2026.

**Invariant:** a tool outside the route's list is refused before anything is reserved or sent: `read_message` runs before `reserve_call` and before the upstream request is built (`crates/stratum-gateway/src/server/mcp.rs:136`, `crates/stratum-gateway/src/server.rs:701`, `crates/stratum-gateway/src/server.rs:723`).

**Debt:** the scan for a leaked key reads raw bytes, so a JSON-escaped copy of the key in an answer is not caught (`docs/design/gateway-tools.md:39`, `crates/stratum-gateway/src/server.rs:1316`).

**Debt:** the chat endpoints do not check `Origin`, which only a tool route does: `forward` never calls the refusal that `tools` does (`docs/design/gateway-tools.md:43`, `crates/stratum-gateway/src/server.rs:867`, `crates/stratum-gateway/src/server.rs:687`).

**Open:** nothing records when the Loom will evaluate a SPARQL query in a memory-limited child process, which is the stated condition for adding `loom.sparql` to the HP allowlist; its deadline, the earlier condition, exists (`docs/design/gateway-tools.md:43`, `deploy/gcpu/loom-routes.toml:37`).

## WS-07.7 What a tool route refuses, and what it charges

```mermaid
flowchart TB
    A["route not granted, not mcp or not a valid name: 404 route_not_found<br/>crates/stratum-gateway/src/server.rs:675"]
    B["method other than POST: 405<br/>crates/stratum-gateway/src/server.rs:685"]
    C["Origin header: 403, content type not JSON: 415<br/>crates/stratum-gateway/src/server.rs:1641"]
    D["no in-flight slot: 429 too_many_requests<br/>crates/stratum-gateway/src/server.rs:691"]
    D2["remote route without a usable consent: 403 or 503<br/>crates/stratum-gateway/src/server.rs:698"]
    E["batch, wrong jsonrpc version or bad id: 400 invalid_request<br/>crates/stratum-gateway/src/server/mcp.rs:89"]
    F["notification: 202 from the gateway, other notifications 400<br/>crates/stratum-gateway/src/server/mcp.rs:104"]
    G["method or tool not carried: 200 with error -32601<br/>crates/stratum-gateway/src/server/mcp.rs:72"]
    H["no requests left: 429 budget_exhausted<br/>crates/stratum-gateway/src/server.rs:782"]
    I["upstream 401 or 403: 502 upstream_auth_failed, charged nothing<br/>crates/stratum-gateway/src/server.rs:1380"]
    J["answer is a 202 or not JSON: 502, charged one request<br/>crates/stratum-gateway/src/server.rs:1409"]
    K["answer holds the key or is not a response to this request: 502<br/>crates/stratum-gateway/src/server.rs:1477"]
    A --> B
    B --> C
    C --> D
    D --> D2
    D2 --> E
    E --> F
    F --> G
    G --> H
    H --> I
    I --> J
    J --> K
```

**What it shows.** Refusals in the order a tool request meets them. Everything above the budget costs nothing, and from the moment a `tools/call` is sent it costs one request, except a failure to connect, an upstream's 401 or 403, its own non-2xx answer and a connection that closed without an answer (`crates/stratum-gateway/src/server.rs:1328`, `crates/stratum-gateway/src/server.rs:1351`, `crates/stratum-gateway/src/server.rs:1375`, `crates/stratum-gateway/src/server.rs:1439`).

**Why it is this way.** The order puts the cheapest checks first and the ledger last, so an agent that is wrong about a name or a tool is told so without using an allowance. The log line, not the ledger, keeps the JSON-RPC error code, so the schema stays at version 1 (`crates/stratum-gateway/src/server.rs:1281`, `docs/design/gateway-tools.md:23`).
