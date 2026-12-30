# Project planning, benchmarks and provenance

The [planning skill](../../skills/engineering/bhil-methodology/SKILL.md) maintains numbered documents. The [experiment skill](../../skills/engineering/autoresearch/SKILL.md) records controlled benchmark runs. The [complexity review](../../skills/engineering/vanity-engineering-review/SKILL.md) helps assess whether the results justify the design. These are independent workspace workflows. They need no resident service or provider credentials.

## Build and install

Build on Linux from this directory with the adjacent project skills present. The compiler embeds the BHIL templates from the same checkout. Changing a template requires rebuilding the command and the skill store together. Use the workspace’s Rust toolchain and a provisioned Cargo cache for offline builds.

```sh
cargo fmt --check
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
cargo build --release --locked --bins
```

Include stratum-plan, stratum-experiment and stratum-provenance on the toolchain image PATH. Experiments also require Git, GNU timeout and the project's own benchmark program. The complexity review needs no command. Build the skill store with the [`engineering` module](../../skills/engineering/README.md) and run `stratum-skills check` in the workspace.

## Plan documents

See the [walkthrough](../../skills/engineering/bhil-methodology/SKILL.md) for an example. The planning root is dedicated to one project. Initialisation creates context, prompts, evaluation inputs, specs, decisions, sprint plans and progress directories. No hooks are installed. New documents use a directory lock and a fresh filename. A second invocation allocates another ID. The tool does not edit existing records or their backlinks.

`check` scans numbered Markdown files under the root. It validates YAML identities, dates, statuses, required references, task dependency order and selected sections. It emits JSON with the document count, task order and warnings on a structurally valid tree. Strict mode fails on warnings. Draft generation deliberately produces review work, including backlink updates. Check body text and approval evidence manually. The tool cannot infer completion from prose or verify deployment. Prompt evaluation templates require a project-specific provider and fixtures before use.

`check` and `new` refuse a planning file whose front matter is over 16 KiB, or has an alias (`*name`) of an anchor (`&name`), before they parse it. The message gives the file and the size or the name, and the exit status is 1, as for any bad file. Without this a file of a few kilobytes could take several gigabytes of memory. A `&name` and a `*name` with the same name count in a quoted text or a comment too. The body has no limit.

## Experiment records

Use a dedicated journal in a writable checkout. Each successful run stores a UTC timestamp, input digest, Git revision, label, individual samples and median. The journal header includes the configuration, working directory and command digest. Each call supplies its command explicitly. No command is executed from the journal. Keep the benchmark, fixtures and environment stable. Use a fresh journal for a changed contract.

The command runs once per sample. It must exit successfully and emit one small JSON object with the metric as a finite number. Standard error passes through for diagnostics. The runner compares the Git revision and declared file contents before and after the sample batch. Treat the benchmark as trusted code with the same permissions as the member. The runner provides no sandbox or source rollback.

A successful measurement updates the journal by atomic replacement under a directory lock. Use separate directories for simultaneous experiments. A failed invocation leaves earlier measurements intact. Record failures in the project test report. `status` and `stop` operate between measurements. A terminal journal cannot accept new trials. The stop rule uses the absolute previous best as denominator, so any strict gain from zero counts as substantial. The first run establishes the baseline and does not consume the iteration budget.

## Research provenance

Use [stratum-provenance](../../skills/engineering/provenance-tracking/SKILL.md) to bind a finished artefact to its claim ledger and source snapshots. A check compares the rendered Markdown and SHA-256 hashes without fetching URLs or executing inputs. Store records with the reviewed project revision.

## Template origins

The templates are those of the *BHIL AI-First Development Toolkit by Barry Hurd (barryhurd.com)*, MIT, with small changes to paths and tool names. Its licence is kept beside the templates, in [`skills/engineering/bhil-methodology/LICENSE`](../../skills/engineering/bhil-methodology/LICENSE). `stratum-plan` embeds those templates at build time, so a built binary carries them and the same notice applies to it. The Rust tools replace the toolkit's shell scripts and manual experiment journal.
