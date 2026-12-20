---
id: ES-06
title: The design-record system
area: estate
governing: [docs/design/PRD.md, docs/design/ADR.md, docs/design/DDD.md, docs/design/roadmap.md, docs/design/agentbox-retirement.md, docs/design/archive/diagram-review.md]
adrs: [D13, D22, D23]
sources:
  - docs/status.md
  - docs/expectations/step-1.md
  - docs/expectations/step-5.md
  - docs/evidence/step-3/design-facts.md
  - docs/design/PRD.md
  - docs/design/ADR.md
  - docs/design/DDD.md
  - docs/design/roadmap.md
  - docs/design/agentbox-retirement.md
  - docs/design/archive/diagram-review.md
  - docs/expectations/step-1-design-review.md
  - docs/reviews/2026-12-05-triage.md
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

The repository keeps its reasoning in files beside the code, and each kind of file has one job. Requirements are in the PRD, decisions in the ADR, the domain model in the DDD, delivery order in the roadmap, per-step contracts under `docs/expectations/`, research and run records under `docs/evidence/`, review records under `docs/reviews/` and `docs/reviews/`, and a ledger of what has run on a real host in `docs/status.md`. This topic maps how they relate and how a claim moves from proposed to accepted. It reads these files as a system and does not treat them as evidence of how the code behaves; the other topics do that against the code.

D13 records which Agentbox capabilities Stratum takes or leaves (`docs/design/ADR.md:44`), and D22 and D23 plan the transfer and retirement of that fleet (`docs/design/agentbox-retirement.md:7`, `docs/design/agentbox-retirement.md:59`). It did not read the evidence directories beyond the files named in its sources.

## For the business

The project writes down what it intends, what it decided and why, what it built, and what has actually been shown to work on a real machine, and keeps those apart. A feature is only called done when it has been run on the real host, not when its tests pass. A running ledger records, release by release, what was run and what was not. When an independent reviewer checks a plan, the findings and what was done about each are kept in the same place as the plan.

## ES-06.1 The record hierarchy

```mermaid
flowchart TB
    PRD["PRD: people, journeys, release requirements R01 onward<br/>docs/design/PRD.md:23"]
    ADR["ADR: one decision per row, D01 onward<br/>docs/design/ADR.md:23"]
    DDD["DDD: contexts, aggregates, lifecycles<br/>docs/design/DDD.md:7"]
    ROAD["roadmap: steps ticked only after a host run<br/>docs/design/roadmap.md:3"]
    EXP["expectations: one contract per step<br/>docs/expectations/step-1.md:3"]
    EVI["evidence: research, build notes, host runs<br/>docs/evidence/step-3/design-facts.md:1"]
    REV["reviews: design and code, cross-vendor<br/>docs/expectations/step-1-design-review.md:3"]
    STAT["status ledger: release by release<br/>docs/status.md:17"]
    EXT["extensions and Agentbox retirement: D20 to D23<br/>docs/design/agentbox-retirement.md:7"]
    PRD --> ADR
    ADR --> DDD
    ADR --> EXP
    PRD --> ROAD
    ROAD --> EXP
    EXP --> EVI
    EXP --> REV
    EVI --> STAT
    ADR --> EXT
    REV --> EXP
```

**What it shows.** Requirements feed decisions, decisions feed the domain model and the per-step contracts, and a contract is checked against evidence and reviews. The ledger records what ran. Each contract names its source requirements and decisions in its first paragraph (`docs/expectations/step-1.md:3`), and the ADR's decision guide groups the decisions by the question a reader brings (`docs/design/ADR.md:7-13`).

**Why it is this way.** The ADR header says each decision records the intended behaviour and that host evidence determines which parts are accepted (`docs/design/ADR.md:3`). The ledger was moved out of the README on 14 December 2026 so that the README became a short tour (`docs/status.md:3`).

**Tension:** the PRD still says its implementation choices are proposed (`docs/design/PRD.md:5`), while the ledger lists release 0.1.0-alpha.30 as the latest published pre-release (`docs/status.md:7`).

## ES-06.2 The life of a decision, proposed to accepted on host

```mermaid
stateDiagram-v2
    [*] --> Proposed
    Proposed --> Built: code and tests land in a release
    Built --> Accepted: acceptance run on the target host
    Built --> Partly: host run passes some rows only
    Partly --> Accepted: remaining rows run on a host
    Accepted --> Amended: later decision or contract changes a rule
    Amended --> Built: tests moved
    note right of Proposed
        Dated and marked proposed in the ADR row
        docs/design/ADR.md:75
    end note
    note right of Built
        Rows marked tests or e2e or host
        docs/expectations/step-5.md:13
    end note
    note right of Accepted
        Step ticked only after the host run
        docs/design/roadmap.md:3
    end note
    note right of Partly
        Ledger entry marked Partly with a Not yet list
        docs/status.md:39
    end note
```

**What it shows.** A decision is proposed on a date, built in a named release, and accepted only on a host run. The Step 5 contract marks each case as a unit test, an end-to-end test against the stand-in container engine, or a host case that needs a real host run, and records that its host rows were run once on a throwaway pair of nodes (`docs/expectations/step-5.md:13`). The ledger marks partial runs and lists what was not run (`docs/status.md:39`).

**Why it is this way.** The roadmap states the rule once: each step ends with an acceptance run on the target host and is ticked only after it (`docs/design/roadmap.md:3`). D15 and D17 repeat it in their own wording (`docs/design/ADR.md:75`, `docs/design/ADR.md:119`).

**Open:** Steps 4b and 4c are unticked while slices of each are released and host-run; the roadmap records per slice what was run and what is still open (`docs/design/roadmap.md:24`, `docs/design/roadmap.md:25`), but ticks only whole steps (`docs/design/roadmap.md:3`), so no slice carries an accepted mark of its own.

## ES-06.3 Anatomy of an expectation contract

```mermaid
flowchart TB
    SRC["opening paragraph: source requirements and decisions<br/>docs/expectations/step-1.md:3"]
    REVN["revision note: what review changed<br/>docs/expectations/step-1.md:5"]
    STA["status: who resolves a conflict inside the contract<br/>docs/expectations/step-1.md:7"]
    TRU["trust boundary: what the step defends against<br/>docs/expectations/step-1.md:11"]
    SCP["scope: crate by crate, published or not<br/>docs/expectations/step-1.md:15"]
    FIX["fixed design choices<br/>docs/expectations/step-1.md:28"]
    EXPC["expectations: the numbered cases<br/>docs/expectations/step-1.md:39"]
    HTTP["interface contract: routes and wire shapes<br/>docs/expectations/step-1.md:62"]
    RULES["rules for every crate<br/>docs/expectations/step-1.md:81"]
    CHG["contract changes: what changed and why<br/>docs/expectations/step-1.md:89"]
    DEC["decision record: numbered questions Q1 onward<br/>docs/expectations/step-5.md:15"]
    DIFF["where this differs from the design<br/>docs/expectations/step-5.md:108"]
    SRC --> REVN --> STA --> TRU --> SCP --> FIX --> EXPC --> HTTP --> RULES --> CHG
    EXPC -.-> DEC
    CHG -.-> DIFF
```

**What it shows.** A contract is a fixed set of sections. It begins by naming the requirements and decisions it is built from, states its trust boundary, and lists numbered cases. Later contracts add a decision record of numbered questions and a section for where the contract differs from the design (`docs/expectations/step-5.md:15`, `docs/expectations/step-5.md:108`).

**Why it is this way.** A conflict inside the contract is resolved by the build lead using the trust boundary and the simpler mechanism, with the text changed and the change logged, while irreversible or owner-level choices go back to the owner (`docs/expectations/step-1.md:9`).

**Tension:** the Step 1 contract calls itself a working draft that the build is distilling (`docs/expectations/step-1.md:9`), yet the roadmap ticks Step 1 as complete (`docs/design/roadmap.md:15`).

## ES-06.4 Review rounds and triage

```mermaid
flowchart TB
    DRAFT["contract drafted by one model family<br/>docs/expectations/step-1-design-review.md:5"]
    DREV["cross-vendor design review before any code<br/>docs/expectations/step-1-design-review.md:3"]
    FIND["findings are hypotheses, each with its disposition<br/>docs/expectations/step-1-design-review.md:9"]
    REVN["contract revision records the review<br/>docs/expectations/step-1.md:5"]
    CHG["contract changes table logs each change<br/>docs/expectations/step-1.md:89"]
    CODE["code reviews in docs/reviews and beside the contracts<br/>docs/design/archive/diagram-review.md:1"]
    TRI["triage of a diagram corpus, topics re-authored not edited<br/>docs/reviews/2026-12-05-triage.md:1"]
    DRAFT --> DREV --> FIND --> REVN --> CHG
    CHG --> CODE
    CODE --> CHG
    TRI -.-> CODE
```

**What it shows.** A contract is reviewed by a different model family before code is written. Findings are recorded with what was done about each, a clean item is not proof of correctness, and the contract's revision note and change table carry the result (`docs/expectations/step-1-design-review.md:9`). Code reviews follow the build and are filed beside the contracts and under `docs/reviews/`. A separate triage record lists diagram topics to re-author.

**Why it is this way.** The reviewer saw an abridged contract and its findings are hypotheses about a design, not demonstrated defects (`docs/expectations/step-1-design-review.md:9`).

**Debt:** the 5 December 2026 triage is titled 15 of 15 topics to re-author, and each entry in its re-author list carries the note that the model call failed and that unsure means yes, so the list rests on a fail-safe rule and not on a finding per topic (`docs/reviews/2026-12-05-triage.md:1`, `docs/reviews/2026-12-05-triage.md:7`).

**Open:** whether the design-review documents beside the contracts and the reviews under `docs/reviews/` follow one filing rule, since the Step 1 code reviews live in `docs/reviews/` while the Step 2 and Step 3 reviews sit in `docs/expectations/` (`docs/expectations/step-1-design-review.md:1`).

## ES-06.5 Documents by audience

```mermaid
flowchart TB
    subgraph OP["Operator and product owner"]
        O1["status ledger: what ran on a real host<br/>docs/status.md:3"]
        O2["roadmap: what is ticked and what is not<br/>docs/design/roadmap.md:3"]
        O3["PRD: journeys for administrator and tenant<br/>docs/design/PRD.md:7"]
    end
    subgraph DV["Developer"]
        D1["ADR decision guide by question<br/>docs/design/ADR.md:7"]
        D2["DDD: central rule, three separate decisions<br/>docs/design/DDD.md:5"]
        D3["contracts: numbered cases to build against<br/>docs/expectations/step-5.md:13"]
    end
    subgraph RV["Reviewer"]
        R1["design facts: open questions, nothing resolved<br/>docs/evidence/step-3/design-facts.md:160"]
        R2["cross-vendor review records<br/>docs/expectations/step-1-design-review.md:1"]
    end
    O1 --> O2
    O3 --> D1
    D1 --> D2
    D1 --> D3
    D3 --> R2
    R1 --> D3
```

**What it shows.** Operators read the ledger and the roadmap, developers read the decision guide and the contracts, and reviewers read the fact sheets and review records. The research files state their own limits: the Step 3 design facts were prepared read-only and resolve nothing (`docs/evidence/step-3/design-facts.md:160-162`).

**Why it is this way.** The DDD states one central rule, that admitting a person, granting an application access to data and trusting a federation peer are three distinct decisions with different issuers (`docs/design/DDD.md:5`).

**Open:** the Step 3 facts mark questions as owner-level or irreversible with a star and leave them unresolved (`docs/evidence/step-3/design-facts.md:162`), and the summary of owner-level items is in a later section of the same file (`docs/evidence/step-3/design-facts.md:321`), so which of those the owner settled is recorded in the contract that followed and not in the facts file.

## ES-06.6 How the Agentbox retirement decisions relate to the code

```mermaid
flowchart TB
    D13["D13: capability disposition, no parity commitment<br/>docs/design/ADR.md:44"]
    D22["D22: transfer each capability to one owner<br/>docs/design/agentbox-retirement.md:7"]
    D23["D23: retire each host when its essential work is safe<br/>docs/design/agentbox-retirement.md:59"]
    AMD["amendment: D22 and D23 apply only to the Agentbox deployment<br/>docs/design/ADR.md:15"]
    R20["roadmap item R20, Agentbox estate only, unticked<br/>docs/design/roadmap.md:8"]
    PLAN["deployment plan, sequence awaits host trials<br/>docs/design/agentbox-retirement.md:5"]
    REVIEW["Agentbox diagram pack reviewed for features to carry<br/>docs/design/archive/diagram-review.md:1"]
    GEN["D20 and D21 apply to general Stratum<br/>docs/design/ADR.md:15"]
    D13 --> D22 --> D23
    AMD --> D22
    AMD --> D23
    D22 --> PLAN
    R20 --> PLAN
    REVIEW --> D13
    GEN -.-> D22
```

**What it shows.** D13 chooses what to carry, D22 moves each capability to one owner and D23 retires hosts once their essential work is safe. The ADR amendment restricts D22 and D23 to the Agentbox deployment, and the roadmap carries them as one unticked item (`docs/design/roadmap.md:8`). They describe a migration and name no Stratum crate or file that implements them.

**Why it is this way.** The operator chose native Stratum extensions and full retirement of the running fleet on 16 December 2026, and the plan's sequence and directory names await host trials (`docs/design/agentbox-retirement.md:5`).

**Open:** the plan has no code to catalogue yet, so nothing in the repository can show that D22 or D23 holds, and acceptance depends on host trials the plan describes as pending (`docs/design/agentbox-retirement.md:5`, `docs/design/roadmap.md:8`).
