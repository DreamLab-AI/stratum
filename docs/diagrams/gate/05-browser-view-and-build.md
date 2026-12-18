---
id: GT-05
title: The browser view and its build
area: gate
governing: [docs/guides/web-surface.md]
adrs: [D03]
sources:
  - crates/stratum-web/src/lib.rs
  - crates/stratum-web/src/app.rs
  - crates/stratum-web/src/net.rs
  - crates/stratum-web/src/nostr.rs
  - crates/stratum-web/src/view.rs
  - crates/stratum-web/src/dom.rs
  - crates/stratum-web-core/src/files.rs
  - crates/stratum-gate/src/web.rs
  - scripts/build-web.sh
  - .github/workflows/ci.yml
verified_commit: 131594a05271fee5127352597ceefc3213fb4328
---
## For developers

`stratum-web` is the thin shell around GT-04's pure core. It compiles to WebAssembly and has four jobs: perform the `Effect`s the core returns, build and send each `fetch`, hand events to the member's NIP-07 signing extension and draw the model into the page. It contains no decisions of its own, which is why the interesting logic is in GT-04 and this topic is mostly about the edges: what the browser is allowed to do, in what order, and how the bundle gets from source into the gate binary.

`scripts/build-web.sh` writes the five-file bundle into the gate crate's `web-dist/`, the gate embeds the bytes at compile time (`crates/stratum-gate/src/web.rs:75`) and a CI job rebuilds and compares (`.github/workflows/ci.yml:75`). `view.rs` and `dom.rs` are drawing code and are cited only for the rule that all page events become messages (`crates/stratum-web/src/dom.rs:117`). The plan listed `lib.rs`, `view.rs` and `dom.rs` as sources without a diagram of their own; none is drawn.

`.github/workflows/ci.yml` and `crates/stratum-gate/src/web.rs` are not in the plan's source list for this topic. They are added for the embed and drift diagrams.

## For the business

The page members use is built once, stored as part of the node's software and served from memory by the front door. It does not load anything from the internet, so what a member's browser runs is exactly what was reviewed and built. An automatic check on every change rebuilds the page from its source and fails if the stored copy differs by a single byte.

The page asks the member's own signing extension to approve each action that changes something. The member's secret key never enters the page. Hashing a large file before upload is done a slice at a time so the browser is never asked to hold the whole file.

## GT-05.1 Effects performed

```mermaid
flowchart TB
    D["dispatch msg<br/>crates/stratum-web/src/app.rs:200"] --> U["update returns effects<br/>crates/stratum-web/src/app.rs:208"]
    U --> P{"perform effect<br/>crates/stratum-web/src/app.rs:394"}
    P -->|WaitForExtension| W["poll for window.nostr up to 3 s<br/>crates/stratum-web/src/app.rs:396"]
    P -->|AskPublicKey| K["getPublicKey inside a signing turn<br/>crates/stratum-web/src/app.rs:411"]
    P -->|Send| S["fetch via net.perform<br/>crates/stratum-web/src/app.rs:483"]
    P -->|After| T["timer then dispatch the held msg"]
    P -->|HashChosenFile| H["slice hashing<br/>crates/stratum-web/src/app.rs:430"]
    P -->|SetRoute| R["set location hash, or dispatch if unchanged<br/>crates/stratum-web/src/app.rs:457"]
    P -->|ReplaceRoute| RR["history replaceState, no hashchange<br/>crates/stratum-web/src/app.rs:467"]
    P -->|"SaveBlob, ShowImage, ReadBlobText, DropBlob"| B["blob handling<br/>crates/stratum-web/src/app.rs:446"]
    P -->|Copy| C["clipboard write<br/>crates/stratum-web/src/app.rs:476"]
    W --> D
    K --> D
    S --> D
    T --> D
    H --> D
    U --> DR["draw unless the msg is quiet<br/>crates/stratum-web/src/app.rs:213"]
```

**What it shows.** Each `Effect` variant of the core has one arm in `perform`. Asynchronous arms run on the browser's task queue and finish by dispatching a message, which closes the loop of GT-04.1. The model borrow ends before any effect runs because an effect may dispatch (`crates/stratum-web/src/app.rs:208`).

**Why it is this way.** Keeping all browser access in one `match` means the pure core never imports a browser API. Typing into a field is a quiet message that does not redraw, so the caret stays put (`crates/stratum-web/src/app.rs:213`).

**Invariant:** `fetch` is made with credentials omitted, no caching, redirects as errors, same-origin mode and no referrer, so a page request cannot carry cookies or follow a redirect off the node (`crates/stratum-web/src/net.rs:55`, `crates/stratum-web/src/net.rs:57`, `crates/stratum-web/src/net.rs:58`).

## GT-05.2 NIP-07 signing handshake

```mermaid
sequenceDiagram
    autonumber
    participant NT as net perform<br/>crates/stratum-web/src/net.rs:38
    participant SG as sign<br/>crates/stratum-web/src/net.rs:84
    participant SQ as signing_turn<br/>crates/stratum-web/src/app.rs:187
    participant NX as nostr module<br/>crates/stratum-web/src/nostr.rs:77
    participant EXT as window.nostr extension
    participant CR as authorise in the core
    NT->>SG: request needs a signer (net.rs:47)
    SG->>SQ: wait for the single signing turn (net.rs:90)
    Note over SQ: one prompt at a time, the next waiter resumes on drop (app.rs:187)
    SG->>SG: read the clock now, after any wait (net.rs:97)
    SG->>NX: sign_event with the template as an object (nostr.rs:77)
    NX->>EXT: signEvent (nostr.rs:23)
    EXT-->>NX: signed event or a refusal text
    NX-->>SG: JSON string, or Locked or Declined (nostr.rs:57)
    SG->>CR: authorise template, expected key, signed JSON (net.rs:101)
    CR-->>SG: Nostr header or BadEvent
    SG-->>NT: Authorization header set on the request (net.rs:49)
```

**What it shows.** Signing is serialised: only one extension prompt is open at a time, and the timestamp is read after any wait so the 60-second window starts as late as it can. A refusal text containing "locked" is classed as a locked extension, anything else as declined (`crates/stratum-web/src/nostr.rs:57`).

**Why it is this way.** An extension shows one approval at a time, and a prompt that waits behind another would otherwise be signed with a stale `created_at`. The provider is looked up as `window.nostr` on every call and not cached, so an extension that appears later is found (`crates/stratum-web/src/nostr.rs:16`).

**Invariant:** extension error text is stripped of control characters and cut at 200 characters before the core sees it (`crates/stratum-web/src/nostr.rs:44`).

## GT-05.3 File hashing by slices

```mermaid
sequenceDiagram
    autonumber
    participant AP as hash_chosen_file<br/>crates/stratum-web/src/app.rs:495
    participant CH as chunk_ranges<br/>crates/stratum-web-core/src/files.rs:261
    participant FL as chosen File
    participant CO as core Model
    AP->>CH: ranges of the file size, 2 MiB each (files.rs:25)
    loop for each range
        AP->>FL: slice and read the array buffer (app.rs:499)
        FL-->>AP: bytes
        AP->>AP: length must equal the range, else the file changed (app.rs:506)
        AP->>AP: hasher.update (app.rs:509)
        AP->>AP: the held file must still be the same object (app.rs:510)
        AP->>CO: Msg.HashProgress end (app.rs:518)
    end
    AP->>CO: Msg.FileHashed with digest or none (app.rs:430)
    Note over AP: INVARIANT: no read, no change on disk, no digest (app.rs:506)
```

**What it shows.** The upload's SHA-256 is computed in the page, two megabytes at a time, so the file is never wholly in WebAssembly memory. Progress is reported after each slice. A short read or a replaced file ends hashing with no digest.

**Why it is this way.** A signed `PUT` commits to the body's digest, and the gate and the pod server check it (GT-04.3). The digest is therefore computed before the signing prompt, and the largest accepted upload is 50 MiB (`crates/stratum-web-core/src/files.rs:13`).

**Open:** the sources do not say whether the bytes sent by `fetch` are the bytes that were hashed if the file changes on disk between the end of hashing and the body being streamed (`crates/stratum-web/src/net.rs:63`).

## GT-05.4 Build and embed pipeline

```mermaid
flowchart TB
    T{"tools at pinned versions?<br/>scripts/build-web.sh:46"}
    T -->|"wasm-bindgen differs from Cargo.toml pin"| F1["fail"]
    T -->|"wasm-opt not version 132<br/>scripts/build-web.sh:51"| F1
    T --> RF["RUSTFLAGS remap build paths<br/>scripts/build-web.sh:66"]
    RF --> CB["cargo build --locked, web profile, wasm32<br/>scripts/build-web.sh:68"]
    CB --> WB["wasm-bindgen --target web<br/>scripts/build-web.sh:74"]
    WB --> WO["wasm-opt -Oz<br/>scripts/build-web.sh:78"]
    WO --> LK{"build path leaked into the output?<br/>scripts/build-web.sh:83"}
    LK -->|yes| F1
    LK --> CP["replace web-dist with exactly five files<br/>scripts/build-web.sh:98"]
    CP --> TK{"index.html still holds the assets token?<br/>scripts/build-web.sh:104"}
    TK -->|no| F1
    TK --> BG{"wasm at most 500 KiB?<br/>scripts/build-web.sh:129"}
    BG -->|no| F1
    BG --> EM["gate embeds the five files with include_bytes<br/>crates/stratum-gate/src/web.rs:75"]
    EM --> ID["build id from SHA-256 over the five files<br/>crates/stratum-gate/src/web.rs:284"]
```

**What it shows.** The script refuses a different wasm-bindgen or wasm-opt, remaps machine paths out of the output, replaces the whole bundle as a set, and checks the page template and the size budget. The gate then embeds the files and derives its build identifier from their hashes (GT-01.3).

**Why it is this way.** The bundle is committed so building the server needs no wasm toolchain, and the committed bytes must be reproducible from source so a reviewer can trust them (`scripts/build-web.sh:1`). The wasm-opt release is pinned at 132 because another release optimises differently (`scripts/build-web.sh:30`).

**Debt:** the script refuses a wrong wasm-bindgen or wasm-opt but only prints the compiler version (`scripts/build-web.sh:54`), so a bundle built with another rustc than CI uses can differ and be rejected by the CI job. The script's own header says so.

**Debt:** the committed wasm is 502,032 bytes against a budget of 512,000 (`scripts/build-web.sh:24`), leaving under 10 KB before the script fails.

## GT-05.5 CI drift check

```mermaid
flowchart TB
    PR["pull request or push"] --> J["job web-dist on x86-64<br/>.github/workflows/ci.yml:75"]
    J --> TC["toolchain with wasm target, wasm-bindgen 0.2.129 cached or installed"]
    TC --> BN["binaryen version 132 downloaded and SHA-256 checked<br/>.github/workflows/ci.yml:96"]
    BN --> RB["run scripts/build-web.sh<br/>.github/workflows/ci.yml:100"]
    RB --> DF{"git diff --exit-code on crates/stratum-gate/web-dist<br/>.github/workflows/ci.yml:101"}
    DF -->|"any byte differs"| X["job fails"]
    DF -->|identical| OK["committed bundle matches its source"]
    A["arm64 job skips web-dist<br/>.github/workflows/ci.yml:228"]
```

**What it shows.** CI rebuilds the bundle on one machine type and fails if the working tree then differs from the commit. The arm64 job does not repeat it, because the optimiser is pinned only as an x86-64 tarball (`.github/workflows/ci.yml:228`).

**Why it is this way.** The page runs in members' browsers beside their signing extension, so the committed binary is checked against the source instead of trusted (comment above `.github/workflows/ci.yml:75`).

**Invariant:** the committed bundle is accepted only when a clean rebuild leaves `crates/stratum-gate/web-dist` unchanged (`.github/workflows/ci.yml:101`).

**Open:** the sources do not say how the compiler version used by the CI job relates to the one recorded when the bundle was last built, beyond the comment that the toolchain action carries it (`.github/workflows/ci.yml:81`).
