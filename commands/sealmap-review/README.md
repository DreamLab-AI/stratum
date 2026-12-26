# Independent diagram review

Install the optional Linux member command with `cargo install --locked --path .` here. Start with the [Sealmap review guide](../../skills/diagrams/sealmap-review/SKILL.md). Local semantic review uses the [diagram tools](../diagrams/README.md) and Git. For an external assessment use a `model-tools` installation, a model application that is not published in this repository, with an approved chat grant, HTTPS origin, configured member key and current Stratum CLI. The broker chooses the model and destination. Use a grant for text review, separate from spoken responses.

## Scope and cost

`prepare` runs offline. Supply individual Markdown topics or standalone `.mmd` and `.mermaid` files. A shell glob can select an area. Files are sorted by absolute path. The command accepts up to 256 files of 4 MiB each. Each topic must contain a complete fenced Mermaid block. Use plain top-level fences. Only the selected panels and fixed review prompt enter a provider request. Paths and full-file hashes remain in a local manifest. Diagram contents can themselves include sensitive text.

A preview groups whole panels within the 8,192-byte model input and 16 KiB CLI argument limits. Both lenses use identical batches. Split an oversized panel locally. Each lens costs one call per batch, with a default cap of eight calls per preview and an absolute cap of 128. The shared chat output budget allows one short finding. Cross-batch contradictions need a separate review of the relevant panels together.

## Evidence

The command creates a new private directory. Retain the original digest separately. `check DIR --digest HASH` rebuilds the preview against current source files. `send DIR --approve HASH` performs that check, creates a single-use run directory and invokes the signed member CLI for each approved call. The command supplies no direct provider credentials. The CLI uses its normal member configuration and the preview's HTTPS origin. Loopback overrides are disabled.

Each operation has a start receipt and, on success, a JSON reply. Invalid findings, unsupported quotations, changed inputs or failed invocations prevent a complete summary. Investigate the recorded operation before authorising a new preview. Keep partial runs for diagnosis. `check DIR --digest HASH --receipts` additionally reconciles the local records and rebuilds the findings. This checks internal consistency. It cannot attest to provider identity or prove an incident occurred.

Run `cargo test --locked` for offline integration tests with a simulated CLI. No remote account is required.

## Rotate local reviews

Install the matching diagram index and review commands. Give each trusted corpus a private ledger outside its checkout. Keep notes and queue output outside that ledger.

```sh
umask 077
mkdir -p "$HOME/.local/state/sealmap/orders"
ledger="$HOME/.local/state/sealmap/orders"
stratum-sealmap-review queue docs/diagrams "$ledger"
```

For a scheduled check, run just the queue command with absolute paths in the member workspace. Capture stdout privately and inspect stderr on failure. It rebuilds the index in check mode, reads the current files and prints a ranked JSON queue. It never advances the ledger or calls a model. Run strict citation checks and review the first topic against its evidence separately.

The queue hashes each topic, its declared sources and governing documents, including uncommitted edits. Changed topics come first. Every third slot goes to the oldest review, with unseen topics first. Ties use the topic path. Missing evidence stops the check. Add one `--allow-root /absolute/sibling` per approved sibling repository. Use workspace mounts to limit what the indexer can read. The root check applies to the review hashes and does not sandbox the indexer.

After reviewing the first topic, save your findings in a fresh private text file. Use the digest you reviewed and the same corpus and ledger.

```sh
stratum-sealmap-review queue docs/diagrams "$ledger" \
  --complete "$REVIEW_DIGEST" --outcome inconclusive --notes "$NOTES"
```

Choose confirmed, contradicted or inconclusive. All three record a review attempt. The command recomputes the selection and refuses stale or replayed digests. Each numbered receipt binds the previous receipt, file hashes, outcome and notes digest. Preserve the notes and returned receipt hash independently. Local records alone cannot establish reviewer identity or detect a rewritten ledger.

For offline replay, supply a trusted full JSON report from the current indexer in place of the directory. A saved report cannot discover new topics. Refresh it before recording work. Limits are 4,096 topics, 4 MiB per topic or notes file, 32 MiB per evidence file or index and 8 MiB per receipt.
