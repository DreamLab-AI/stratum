---
name: paper-orchestra
description: Check citations, numerical claims and submission files in a local LaTeX manuscript with stratum-papers.
license: MIT
---

# Review a manuscript locally

Use a trusted, stable working copy. Keep the original and the evidence
outside the submission directory. The command can print names, addresses,
paths and unpublished text. Keep the terminal log and JSON reports private.

Install `stratum-papers` from `commands/papers` at a pinned Stratum revision. Run `stratum-papers --help` to check availability. The
checks below use the command alone. They do not compile TeX or submit files.

## Check a draft

From the parent of a `draft` directory containing `main.tex` and `refs.bib`,
run each check separately. Inspect its output before continuing.

```sh
stratum-papers orphan-cites draft/main.tex draft/refs.bib
stratum-papers anti-leakage draft/main.tex
stratum-papers claim-evidence --paper draft/main.tex --log experimental_log.md --out claims.json
```

1. Resolve every missing citation key. A matching key says nothing about
   whether the source supports the claim. Read the cited passage.
2. Review author and contact matches, including comments. Keep legitimate
   attribution. Check for unintended disclosures manually even on a clean run.
3. Compare each flagged number with the experimental record. Record the
   source, units and rounding. Leave unsupported results unresolved. For a
   results ledger use `--ledger ledger.json` in place of the log option.

Each of the three exits 2 when an `\input` or `\include` file is missing or cannot
be read, and names it. The findings then cover only the rest. Restore the file,
or comment out its line if it is not written yet, and run the check again. A file
outside the draft's directory is never read and only gives a warning: mark the
review incomplete.

For a new study, `stratum-papers init --out study` creates a workspace.
Fill in `study/inputs/idea.md` and `study/inputs/experimental_log.md` before
running `stratum-papers validate-inputs --workspace study`.

## Check a submission copy

Run the following on the exact source set intended for distribution.
Keep the report outside that set.

```sh
stratum-papers arxiv-preflight --source draft --main main.tex --json preflight.json
```

Exit 2 indicates errors and exit 1 indicates warnings. Inspect all findings.
A file or directory that cannot be read is a warning (`unread`): it was not
checked. Make it readable or remove it, then run the command again.
Exit 0 covers only the implemented checks. Verify current venue requirements
and the rendered document separately. Record which files and checks were
skipped. Obtain an independent review before describing a draft as reviewed.

## Attribution

This workflow uses the method of Song et al.,
[PaperOrchestra](https://arxiv.org/abs/2604.05018), and the Rust port of
[Ar9av/PaperOrchestra](https://github.com/Ar9av/PaperOrchestra/tree/6a319132932ee031e2d759b0f7f5075cf77bd1cf).
Keep the [MIT licence](LICENSE-MIT) and [upstream notice](LICENSE-UPSTREAM).
The article's prompts and example outline are excluded.
