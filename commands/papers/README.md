# stratum-papers

Check a local LaTeX manuscript against its bibliography and experimental records.
This standalone Cargo workspace provides the `stratum-papers` command and the
`stratum_papers::paper_orchestra` library. Registry publication is disabled.

From this directory at a pinned Stratum revision, run

```sh
cargo test --locked
cargo install --locked --path .
stratum-papers init --out manuscript
stratum-papers --help
```

Use the `paper-orchestra` skill in the evidence module for a worked review.
Work on a stable, trusted copy of the manuscript. Keep reports and terminal
output private. They can include file names, addresses, quotations and
unpublished results. Allow one writer per review log. Commands neither
compile TeX nor submit a manuscript. Tests use synthetic files on Linux.
No live submission, independent scientific review or host deployment was tested. When the reader of standard output has gone away (`stratum-papers ... | head`), a command ends quietly with status 141. Any other failure to print is an error with a message.

`score-trajectory` exits with 1 for a regression or a plateau and with 3 when it
cannot judge or cannot write its report: no such directory, no score file in it, a file without the
six numeric scores, or a report that cannot be written. It makes up no score.
Before version 0.1.2 the first two and the last ended with 1.

## Source and licences

The Rust modules and CLI tests adapt DreamLab AI's Agentbox skill tools.
The first-party Rust work
retains [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE).
The Python tools ported to Rust are from
[Ar9av/PaperOrchestra](https://github.com/Ar9av/PaperOrchestra/tree/6a319132932ee031e2d759b0f7f5075cf77bd1cf).
Retain their [MIT notice](LICENSE-UPSTREAM) under either choice.
See `src/paper_orchestra/mod.rs` for the script mapping.

The method is described by Song et al. in
[PaperOrchestra](https://arxiv.org/abs/2604.05018).
This package omits the article excerpts, example outline and the critique
memory feature that depended on a separate similarity port. The standalone
version updates the command name, input checks, source path handling and
citation threshold calculation. Preflight rules are heuristics. Check the
submission service's current requirements separately.
