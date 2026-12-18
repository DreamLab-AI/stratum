---
id: FD-01
title: Relay transport and TLS
area: federation
governing: [docs/design/ADR.md, docs/expectations/step-4e.md]
adrs: [D07, D14]
sources:
  - crates/stratum-controller/src/federation.rs
  - crates/stratum-node-core/src/event.rs
  - crates/stratum-node-core/src/sessions.rs
  - crates/stratum-federation/src/lib.rs
  - crates/stratum-federation/src/client.rs
  - crates/stratum-federation/src/relay.rs
  - crates/stratum-federation/src/tls.rs
  - crates/stratum-federation/src/ws_io.rs
  - crates/stratum-federation/src/bin/stratum_relay.rs
  - crates/stratum-egress/src/bin/stratum_sidecar_relay.rs
  - docs/design/ADR.md
verified_commit: 131594a05271fee5127352597ceefc3213fb4328
---
## For developers

`stratum-federation` is the wire layer under node-to-node federation (D07): a Nostr relay client, a small in-memory relay for a LAN, a TLS 1.3 configuration that prefers a hybrid post-quantum key exchange (D14) and a hand-written WebSocket framer on top of the TLS stream. It carries events and nothing else. Who may send, which wraps are opened and what happens to an answer are decided in the controller (FD-02, written later), so this topic stops at the socket and says so where a question crosses that line.

The plan listed `crates/stratum-egress/src/bin/stratum_sidecar_relay.rs` as a source. Despite the name it is not a Nostr relay: it forwards Unix sockets to a fixed set of sidecar addresses for workspace containers with no network. It is described as the contrast in FD-01.6.

Not covered: the event verification in `stratum-node-core` (the relay and client call it, FD-02 owns what is done with the result) and the controller's reconnect policy.

## For the business

Two nodes that federate pass short sealed messages through a post office, called a relay, that both can reach. The post office sees only who a message is addressed to, never what it says. The link to the post office is encrypted with a method designed to resist future quantum computers, so a message recorded today cannot be read later. A small post office ships with the product for a trusted local network, and nodes may use another that speaks the same protocol.

The post office is deliberately simple. It keeps a bounded number of recent messages in memory, drops anyone who stops reading or goes quiet, and forgets everything when it restarts. A node that was offline learns what it missed only up to the point the post office remembers.

## FD-01.1 Client and relay roles

```mermaid
flowchart TB
    subgraph node["a node"]
        PE["publish_event: send one event, wait for OK<br/>crates/stratum-federation/src/client.rs:179"]
        SW["subscribe_wraps: one REQ for gift wraps to a recipient<br/>crates/stratum-federation/src/client.rs:235"]
    end
    subgraph wire["transport"]
        CW["connect_ws: TCP, TLS, WebSocket upgrade<br/>crates/stratum-federation/src/client.rs:153"]
        TL["tls client_config and server_config<br/>crates/stratum-federation/src/tls.rs:85"]
        WS["WsStream framing<br/>crates/stratum-federation/src/ws_io.rs:25"]
    end
    subgraph relay["a relay"]
        RS["RelayServer.start_with_limits<br/>crates/stratum-federation/src/relay.rs:259"]
        HC["handle_connection per client<br/>crates/stratum-federation/src/relay.rs:361"]
        ST["RelayState: 4096 events, subscriptions<br/>crates/stratum-federation/src/relay.rs:21"]
    end
    BIN["stratum-relay binary: listen, cert, key<br/>crates/stratum-federation/src/bin/stratum_relay.rs:28"]
    PE --> CW
    SW --> CW
    CW --> TL
    CW --> WS
    WS --> HC
    BIN --> RS --> HC --> ST
```

**What it shows.** The client side exposes two calls: publish one event, and hold a subscription for gift wraps addressed to one recipient. Both open the same connection. The relay side accepts connections, speaks the Nostr verbs `EVENT`, `REQ` and `CLOSE`, and keeps recent events in memory. The `stratum-relay` binary only reads three flags, builds a server TLS configuration and starts the server (`crates/stratum-federation/src/bin/stratum_relay.rs:40`).

**Why it is this way.** D07 fixes the transport as node to node over a relay and says public relays are not used (`docs/design/ADR.md:61`). The crate does not choose which relay URL to dial, because that is node configuration.

**Invariant:** relay URLs must start with `wss://` and contain no control or whitespace characters, so the client never speaks plaintext (`crates/stratum-federation/src/client.rs:42-52`).

## FD-01.2 Connect and TLS handshake

```mermaid
sequenceDiagram
    autonumber
    participant CL as client connect_ws<br/>crates/stratum-federation/src/client.rs:153
    participant TC as TlsConnector
    participant RS as relay handle_connection<br/>crates/stratum-federation/src/relay.rs:361
    participant WC as WsStream client<br/>crates/stratum-federation/src/ws_io.rs:35
    participant WS as WsStream server<br/>crates/stratum-federation/src/ws_io.rs:87
    CL->>TC: connect to host and port with a server name (client.rs:164)
    TC->>RS: TLS 1.3 ClientHello, X25519MLKEM768 offered first (tls.rs:68)
    RS->>RS: accept inside the handshake timeout, 10 s (relay.rs:371)
    RS-->>TC: certificate chain, no client certificate asked (tls.rs:129)
    TC-->>CL: HandshakeInfo with protocol and key exchange group (tls.rs:40)
    CL->>WC: client_handshake with host header and path (client.rs:168)
    WC->>WS: GET with a 16-byte random Sec-WebSocket-Key (ws_io.rs:41)
    WS->>WS: key must be a valid client key (ws_io.rs:107)
    WS-->>WC: HTTP 101 and the accept value
    WC->>WC: status must be 101 and accept value must match (ws_io.rs:61)
    Note over RS,WS: header block over 8 KiB is refused (ws_io.rs:209)
```

**What it shows.** Connection setup is TLS first, WebSocket second, each with its own bound. The client verifies the relay's certificate against a CA bundle from a PEM file and fails if the bundle is empty (`crates/stratum-federation/src/tls.rs:91`). The server presents one certificate chain and asks the client for none (`crates/stratum-federation/src/tls.rs:101`). Both configurations are TLS 1.3 only (`crates/stratum-federation/src/tls.rs:99`). The negotiated protocol and group are returned in `HandshakeInfo` and logged (`crates/stratum-federation/src/client.rs:243`).

**Why it is this way.** D14 says Stratum's own TLS uses `rustls` with `aws-lc-rs`, preferring `X25519MLKEM768` (`docs/design/ADR.md:58`). A provider's group list is rebuilt with the hybrid group first and every default group after it (`crates/stratum-federation/src/tls.rs:65`).

**Tension (ADR D14 vs code):** D14 states the relay link "runs over hybrid-key-exchange TLS" (`docs/design/ADR.md:61`), while the provider keeps the classical groups after the hybrid one, so a peer that offers only classical groups still completes a TLS 1.3 handshake (`crates/stratum-federation/src/tls.rs:69`). Nothing refuses a classical group: the client, the relay and the controller only log the negotiated group (`crates/stratum-federation/src/client.rs:249`, `crates/stratum-federation/src/relay.rs:377`, `crates/stratum-controller/src/federation.rs:568`).


## FD-01.3 WebSocket framing

```mermaid
flowchart TB
    S["send_frame<br/>crates/stratum-federation/src/ws_io.rs:166"] --> R{"role"}
    R -->|Client| M["random 4-byte mask on every frame<br/>crates/stratum-federation/src/ws_io.rs:168"]
    R -->|Server| N["no mask"]
    M --> E["encode_frame, write, flush"]
    N --> E
    RC["recv<br/>crates/stratum-federation/src/ws_io.rs:181"] --> D{"decode_frame for this role<br/>crates/stratum-federation/src/ws_io.rs:183"}
    D -->|"whole frame buffered"| F["Frame to the caller"]
    D -->|"incomplete"| RD["read 4 KiB more, EOF returns None"]
    D -->|"unmasked client frame, or over the size limit"| X["WsIoError.Frame, connection ends<br/>crates/stratum-federation/src/ws_io.rs:228"]
    RD --> D
    X2["oversized frame refused without waiting for the body<br/>crates/stratum-federation/src/ws_io.rs:241"]
```

**What it shows.** Frames are written by role: a client masks every frame and a server never does. Reading decodes from a buffer and asks for more bytes only when a frame is incomplete. The two refusals the tests pin are an unmasked frame from a client and a declared length above the relay's limit, which end the connection without reading the declared body.

**Why it is this way.** The framing is hand-written over the TLS stream, using the opcode and frame types of `stratum-node-core`, and not a WebSocket library. The tests pin the two refusals above (`crates/stratum-federation/src/ws_io.rs:228`, `crates/stratum-federation/src/ws_io.rs:241`).

**Invariant:** the server end refuses an unmasked client frame and a declared length above its limit, and neither waits for a body that may never arrive (`crates/stratum-node-core/src/sessions.rs:345-346`, `crates/stratum-node-core/src/sessions.rs:369-370`).

## FD-01.4 LAN relay

```mermaid
flowchart TB
    A["accept, try_acquire a permit<br/>crates/stratum-federation/src/relay.rs:289"] -->|"none left"| D1["client dropped, logged"]
    A --> H["TLS and WebSocket inside the handshake timeout<br/>crates/stratum-federation/src/relay.rs:371"]
    H --> L{"select loop<br/>crates/stratum-federation/src/relay.rs:361"}
    L -->|"ping tick, idle over 300 s"| X1["close: idle<br/>crates/stratum-federation/src/relay.rs:412"]
    L -->|"outbound queue overflowed"| X2["close: client not reading<br/>crates/stratum-federation/src/relay.rs:407"]
    L -->|"EVENT"| EV{"parse as SignedEvent<br/>crates/stratum-federation/src/relay.rs:497"}
    EV -->|ok| SF["store, fan out, reply OK true<br/>crates/stratum-federation/src/relay.rs:500"]
    EV -->|"does not verify"| NO["reply OK false with invalid, not stored<br/>crates/stratum-federation/src/relay.rs:514"]
    L -->|"REQ"| RQ{"more than 16 subscriptions?<br/>crates/stratum-federation/src/relay.rs:569"}
    RQ -->|yes| CL["reply CLOSED, error"]
    RQ -->|no| RP["register, replay stored events in batches of 32, then EOSE<br/>crates/stratum-federation/src/relay.rs:624"]
    SF --> FO["each matching subscriber: try_send, Full drops it<br/>crates/stratum-federation/src/relay.rs:201"]
```

**What it shows.** A relay connection is one select loop over shutdown, an overflow signal, a ping timer, the outbound queue and incoming frames. An `EVENT` is accepted only if it parses as a verified signed event, then stored and fanned out. A `REQ` registers a subscription, replays stored history in bounded batches and ends with `EOSE`. Defaults are 256 connections, a 10-second handshake, 300 seconds idle, 16 subscriptions per connection, a 256-event queue and 10-second writes (`crates/stratum-federation/src/relay.rs:68`).

**Why it is this way.** The relay must not be able to be made to grow. The store holds at most 4096 events and discards the oldest (`crates/stratum-federation/src/relay.rs:21`). A subscriber whose queue fills is closed rather than buffered (`crates/stratum-federation/src/relay.rs:201`). A replay step takes the lock afresh for at most 32 events so a non-reading client pins a bounded amount (`crates/stratum-federation/src/relay.rs:31`).

**Invariant:** an event with a bad signature is answered `OK false` and never stored (`crates/stratum-federation/src/relay.rs:497-510`, `crates/stratum-node-core/src/event.rs:286-290`).

**Debt:** the relay has no write authorisation, so any client that can complete TLS may publish any validly signed event, and storage is first in, first out across all senders (`crates/stratum-federation/src/relay.rs:500`, `crates/stratum-federation/src/relay.rs:188-191`, `crates/stratum-federation/src/tls.rs:128`).

## FD-01.5 Subscription lifetime and outage

```mermaid
stateDiagram-v2
    [*] --> Connecting
    Connecting --> Subscribed: handshake and REQ written
    Connecting --> Failed: connect or TLS timeout 10 s
    Subscribed --> Subscribed: wrap received, passed to the channel
    Subscribed --> Subscribed: ping answered with pong
    Subscribed --> Ended: shutdown requested, close sent
    Subscribed --> Ended: relay closed or channel dropped
    Subscribed --> Failed: no frame for 360 s
    Subscribed --> Failed: write over 10 s
    Failed --> [*]
    Ended --> [*]
```

**What it shows.** A subscription is a single call: connect within ten seconds, send one `REQ` for gift wraps tagged to the recipient under the id `stratum-in`, then loop until shutdown, a close or an error (`crates/stratum-federation/src/client.rs:243`, `crates/stratum-federation/src/client.rs:255`). Silence for 360 seconds ends it with a timeout (`crates/stratum-federation/src/client.rs:281`). A write that takes longer than ten seconds ends it (`crates/stratum-federation/src/client.rs:280`).

**Why it is this way.** The client's idle limit is longer than the relay's 300 seconds by design: a relay pings every quarter of its idle limit, so a live relay is heard from well inside 360 seconds (`crates/stratum-federation/src/client.rs:271`).

The function returns once; the controller's subscription task reconnects after a fixed 2 s, on a clean end or an error, until shutdown (`crates/stratum-controller/src/federation.rs:678-705`, `crates/stratum-controller/src/federation.rs:56`).

## FD-01.6 The sidecar relay is a different relay

```mermaid
flowchart TB
    W["workspace container, no network<br/>crates/stratum-egress/src/bin/stratum_sidecar_relay.rs:1"]
    U["Unix socket per sidecar port<br/>crates/stratum-egress/src/bin/stratum_sidecar_relay.rs:376"]
    P{"connection permit, 512 at once<br/>crates/stratum-egress/src/bin/stratum_sidecar_relay.rs:60"}
    P -->|none| X["client dropped"]
    T{"connect target<br/>crates/stratum-egress/src/bin/stratum_sidecar_relay.rs:405"}
    T -->|"TCP address"| TC["connect within 10 s"]
    T -->|"container loopback"| NS["look up PID, enter its network namespace<br/>crates/stratum-egress/src/bin/stratum_sidecar_relay.rs:565"]
    NS -->|"stale PID once"| NS
    TC --> TN["tunnel bytes, idle close<br/>crates/stratum-egress/src/bin/stratum_sidecar_relay.rs:396"]
    NS --> TN
    W --> U --> P --> T
```

**What it shows.** The sidecar relay copies bytes between a Unix socket and one configured target. The workspace can reach only the listed sidecars, and a container target is reached by connecting inside that container's network namespace, with a retry once if the process id has gone stale (`crates/stratum-egress/src/bin/stratum_sidecar_relay.rs:442`).

**Why it is this way.** A workspace with no network needs a controlled path to shared services, and the destination is fixed in a root-owned config so nothing a workspace sends can choose it (`crates/stratum-egress/src/bin/stratum_sidecar_relay.rs:1`).

**Open:** the plan placed this binary under federation transport, and the sources show no link between it and the Nostr relay of FD-01.4 beyond the name (`crates/stratum-egress/src/bin/stratum_sidecar_relay.rs:1`).
