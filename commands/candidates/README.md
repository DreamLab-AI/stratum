# Reviewed candidate comparison

Use the [tree search skill](../../skills/engineering/tree-search-coder/SKILL.md) when a member requests several implementations of one small Python function. The command supports offline comparison, and optional generation through a model application that grants the member `shared_chat`. This repository does not publish such an application, so on a node without one only the offline mode works. It never applies code to a project.

## Install and test

From this directory on Linux, run `cargo test --locked` with Python 3 and the adjacent examples present. The tests use a simulated member CLI. Build with `cargo build --release --locked --target x86_64-unknown-linux-musl`. Add the resulting `stratum-candidates` to the workspace image with `stratum-skills bundle --binary` ([the builder page](../../docs/crates/stratum-skills.md#optional-workspace-commands)). Scoring needs Python 3 on PATH. Generation requires the configured Stratum CLI, a member grant for `shared_chat` and a model suitable for short code completions.

## Offline example

Each run needs a new path in a private directory outside the checkout, for example `RUN=$(mktemp -d)/run`. From this directory, plan the packaged example.

```sh
stratum-candidates plan ../../skills/engineering/tree-search-coder/examples/local.json "$RUN"
```

Inspect `$RUN/plan.json` and the printed digest. Pass that digest as `PLAN_SHA256` after review.

```sh
stratum-candidates collect "$RUN" --approve "$PLAN_SHA256"
```

Inspect every solution, the expected values and the returned digest. Transfer the run directory privately to a disposable execution workspace if necessary. Verify the approved digest independently. Use `REVIEW_SHA256` only for code you trust.

```sh
stratum-candidates score "$RUN" --reviewed "$REVIEW_SHA256"
```

The first branch misses the negative input. The other two pass all three cases. Branch three wins on line count. Read `$RUN/result.json` for per-case outcomes. `trace.jsonl` records each completed branch and the decision. Branch numbers correspond to `review.json` in order, starting at one.

## Optional generation

This needs a model application on the node that grants the member `shared_chat`; none is published in this repository. Copy `examples/model.json` from the skill directory and replace the illustrative policy and billing values. The model sees a short prompt with the task and a different approach for each branch. Test inputs and expected outputs are omitted. Only send a task authorised for the selected data class. The CLI uses its configured member identity. No provider credentials are supplied by this command.

Use integer millionths of one US dollar. Set `cost_bound_microusd` to an operator-confirmed upper bound per request, including any provider charges. Set `cap_microusd` to the member’s approved total. The example requests three calls bounded at 200000 each. A cap of 500000 admits two. The run reserves the entire bound for each attempt and never refunds it. This is conservative admission accounting. Actual billing and member quotas remain with the provider. If no upper bound is known, use offline comparison.

A collector claims the run by exclusively creating `dispatch/`. It records each operation ID and cumulative reservation before invoking the CLI. A concurrent collector cannot claim that directory. This protection applies to one private run directory on a filesystem with atomic directory creation. Never clone or remove the claim to retry. After interruption, reconcile outstanding IDs with the operator. Keep start records even when the CLI times out.

## Limits and failure handling

- Use two to five candidates and one to 64 distinct JSON inputs. Keep individual sources within 16 KiB and the formatted specification below 256 KiB. Use standard JSON and the same number representation in expected and actual results.
- Each model call and each branch’s entire suite separately receive the configured 1–60 second deadline. Each test invokes a fresh isolated-mode Python process in a temporary directory with only PATH inherited. Python address space is limited to 256 MiB and file size to 64 KiB. This does **not** isolate the filesystem, network, process tree or identity. Execute reviewed pure functions only in a disposable environment without sensitive mounts or credentials.
- Exit 3 means collection halted at the spending limit or an uncertain response. Review any completed branches and resolve the uncertain operation before starting a new run. No automatic retry occurs.
- Exit 4 means no solution passed every case. A partial leader is diagnostic. With no passes the winner is null. A tie on pass count favours fewer errors, fewer lines and then the earlier branch. Equal counts warrant stronger tests.
- A digest detects changed bytes. It cannot vouch for code safety, the author or the quality of a test suite. A missing interpreter or a damaged run is an operational failure. Preserve partial records and start a fresh run after resolving it.

## Member helper library

The optional [Voyager skill](../../skills/engineering/voyager-skill-library/SKILL.md) uses this same binary. A helper consists of a pure Python `solve(x)` function, metadata, one to 32 independent JSON tests and an additional example. Names use up to 48 lowercase ASCII letters, digits and underscores starting with a letter. A serialised helper is limited to 24 KiB, including at most 16 KiB of code. Keep identifiers, descriptions and examples suitable for storage in the member’s private memory.

### Verification and approval

Use `helper winner` with a completed candidate run and a new example, or author the helper directly. Review the entire file. `helper verify` checks the reviewed SHA-256 before launching Python. The positive syntax and call lists exclude imports, dynamic calls, external state and arbitrary attribute access. The verifier runs the test cases followed by the example in fresh interpreter processes, sharing a 15-second deadline. A failed check writes only a rejection receipt with a digest, outcome, timestamp and pass count. Leave the destination absent before verification.

Inspect the receipt and use `helper publish` only with explicit permission to store the exact reviewed material. The command checks the receipt digest and age, rejects evidence dated in the future or older than one hour, and **reruns successful helpers** before opening a memory connection. Use trusted code and an appropriately restricted environment. Content hashes cannot authenticate an author or secure arbitrary Python execution.

### Private memory

The worker must have the member’s native Stratum memory MCP socket at `/run/memory/memory.sock`. The default worker account is 65532. Check that its mapped UID can traverse the parent directory and connect to the socket. A 0700 owner directory and 0600 socket work with matching ownership. Keep unrelated tenants out. For isolated testing only, `STRATUM_MEMBER_MEMORY_SOCKET` can point to an absolute private socket path. Never direct it to a shared corpus, a controller grant socket or another member. Command availability establishes local verification capability only.

- The command stores a code-free check record under the receipt digest in `helper-checks`. The activity records a verification, even if a subsequent write fails. Rejections approved for storage go to `rejected-helpers` without the source.
- Accepted records use `verified-helpers` and the key `name:vN:sha256` over the serialised helper. The member’s store scopes ownership. The client reads back each new value and refuses conflicting bytes. Publication is repeatable for identical bytes. The writes are separate, so check the reported key after an interrupted publication.
- The native store uses full-text search. A search result is only a lead. The command retrieves each complete value and validates its key before returning a description or body. Use exact keys for reproducible work. If 50 results fill the search window, narrow the search or request a key. Two distinct bodies at the same highest version require explicit selection.
- Retrieval never executes a record. Review it again before use. There is no automatic migration, archival or cross-member sharing. Old versions persist until removed under the member’s retention policy.

### Two-member integration test

Provide two disposable MCP servers connected to separate empty native stores. Do not use live member accounts. The test writes synthetic helpers, a rejection and check records, verifies read-back and repeat publication, and checks that the other member cannot search or retrieve the first member’s helper.

```sh
STRATUM_TEST_MEMORY_A="$FIRST_SOCKET" STRATUM_TEST_MEMORY_B="$SECOND_SOCKET" \
  cargo test --locked --test members -- --ignored
```

## Lessons from completed runs

The [ExpeL skill](../../skills/engineering/expel-lesson-extractor/SKILL.md) uses the same binary and private MCP connection. It is opt-in at task completion. There is no global hook, transcript watcher or automatic memory injection. Extraction works locally without a server. The optional model request and the subsequent write each require separate approval.

### Evidence and extraction

Use `lesson plan SOURCE NEW_DIRECTORY` with a completed candidate comparison directory or an explicitly prepared [task summary](../../skills/engineering/expel-lesson-extractor/examples/task.json). For comparisons the command checks the review digest, source hashes, ordered trace, score counts, completion record and outcome. One branch counts as one observation. It reports the most severe status for each branch, starting with timeout and exception. It never forwards candidate source, values or assertions.

For other tasks, compute `run_sha256` over the retained original evidence. Provide one to 4096 consecutive numbered observations from a terminal run. The CLI checks the format and binds the summary to this identifier. It cannot independently attest that a supplied label describes the original evidence. Keep that evidence private for review. The sample digest is synthetic. Do not reuse it to describe a real run.

The privacy filter accepts only the documented labels, boolean outcome and numerical steps. Unknown fields or values fail closed. A task with fewer than three observations is skipped. The command retains the last ten for extraction. By default, each distinct negative tool outcome proposes a local precaution with confidence six tenths. A later passing observation of the same tool raises the starting value to eight tenths. That score is a ranking heuristic. It does not prove a particular fix caused the improvement.

`lesson plan SOURCE NEW_DIRECTORY --model POLICY.json` prepares exactly one signed `shared_chat` request. It needs the same unpublished model application as candidate generation; without one use the default local extractor. It includes the bounded observations and extraction instructions. The run digest stays local. Set the approved maximum charge in millionths of a US dollar and use `branches: 1`. The sole dispatch consumes that bound even on timeout. A dispatch receipt prevents a second invocation in the same directory. Check the operation with the provider before retrying elsewhere. The command never silently substitutes local advice for a failed model request.

Review the plan before `lesson distil` and the rendered records before `lesson publish`. Proposals must cite a distinct, observed negative step. The action must contain at least three words made of ASCII letters and spaces. Initial confidence must be six to ten tenths. At most five rules are allowed and each rendered rule has a 200-character limit. An empty result makes no memory calls. These mechanical checks cannot determine whether prose is sensitive or useful. Inspect every action before sharing it.

### Recall and conflicting evidence

Approved rules are immutable entries in `coding-lessons`. Their keys include the task identity, scope, outcome, observation and advice. Repeating the same publication preserves the original age and feedback. A partial batch can be reconciled by submitting the same approved draft.

`lesson find` retrieves complete values through the member service, checks identities and returns up to three active results. Rank is confidence multiplied by `exp(-age_in_days / 30)`. The memory service limits each query to 50 matches. Narrow broad queries or use `lesson get KEY`. Lookup is advisory and never invokes the model.

A reviewer can record counterexamples with `lesson contradict`. Its reviewed digest covers both the run identity and summarised observations. The reviewer must establish that the recommendation actually failed. The command checks for the same scope and tool outcome in a distinct run. Each run contributes at most one immutable entry per rule in `coding-contradictions`. Confidence is recomputed on read. Five contradictions trigger review while the rule remains active. Below three tenths the command writes an archive copy to `coding-lessons-archive` and excludes the original from search. If that write fails, the low score still suppresses the lesson. Repeat the same reviewed feedback to reconcile it. The original remains available by key for audit.

Use the disposable two-member test setup above with `cargo test --locked --test lessons -- --ignored` for the confidence, replay, archival and member isolation checks. The default tests cover offline extraction, changed records, input filtering and a simulated model CLI.
