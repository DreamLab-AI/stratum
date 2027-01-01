# Module: documents

| Skill | Use it to | Needs |
|---|---|---|
| `report-builder` | Write and typeset a white paper or research report, with every figure, citation and page checked | `stratum-reports`, `latexmk`, `pdflatex`, `biber`, `makeglossaries`, `makeindex`, Poppler |
| `latex-documents` | Write and compile LaTeX articles, mathematical documents and Beamer slides | `stratum-reports`, `latexmk`, `pdflatex`, `bibtex`, `biber`, Poppler |
| `book-publishing` | Turn a manuscript into a typeset book interior and check it for print | `stratum-reports`, `latexmk`, `xelatex`, `xdvipdfmx`, `biber`, Poppler |
| `wardley-maps` | Map a value chain against evolution and render it as SVG, TikZ and editable sources | `stratum-reports` |
| `prose-review` | Review, edit or co-write prose in UK English: purpose, structure, unsupported claims, stock phrases, spelling, story structure and a last checklist | nothing; optionally `slop-scan`, a separately published program |

The first four use `stratum-reports`, which is published in this repository, in [`commands/reports`](../../commands/reports/README.md). Map rendering needs only that binary. Typesetting needs a TeX distribution you install yourself; `stratum-reports preflight` stops at the first base executable it cannot find.

**Licence.** `AGPL-3.0-only`, as the repository, with two exceptions. In `prose-review`, `references/editing.md` and `references/review.md` are edited from Addy Osmani's `clarity` and are under its MIT licence, [`prose-review/LICENSE`](prose-review/LICENSE); the [notice](prose-review/NOTICE) lists the changes. And `latex-documents/themes/amurmaple/beamerthemeAmurmaple.sty` is the Amurmaple Beamer theme, copyright Maxime Chupin, under the LaTeX Project Public License 1.3 or later, as the notice in the file says. The file is the unmodified CTAN copy of version 1.3 (sha256 `23e3806b…`); do not edit it here, because that licence requires a changed file to say so.

Wardley mapping is Simon Wardley's work, which he shares under CC BY-SA 4.0. `wardley-maps` uses his terms for doctrine, climatic patterns and gameplay; the reference text is this project's own.

**Differences from the text these were taken from.** A link and mentions of unpublished skills are removed, along with a passage describing conversion stages the skill does not have.

## `prose-review`

**What it is.** An editing guide: settle the reader and the job, protect what is true, work from the point down to the spelling, report findings by weight, and finish with a checklist. It comments unless asked to edit, and it asks the writer for missing material instead of making it up.

**What it does not do.** It does not remove or alter metadata, content credentials, watermarks or document properties, hide that a model wrote something, or help a text past a detector, and it says so at the top. It treats a style finding as no evidence of who wrote a text. The disclosure rules of a publisher, employer or school stand.

**Which skill to use.** Whether a citation exists and a quotation matches its source is `citation-audit`, in the module `evidence`. Whether documentation agrees with its repository is `explainer` or `docs-alignment`, in `engineering`. Typesetting is the other skills here. This one is about the prose itself, in any format that can be read as text.

**The optional program.** `slop-scan` 0.1.9 lists stock phrases and American spellings by line. It is one program of the [`prose-sanitiser`](https://crates.io/crates/prose-sanitiser/0.1.9) package, published separately by the same organisation under `(MIT OR Apache-2.0) AND MIT`: its own work is under either licence, and parts from other projects keep theirs. The skill's install line builds that one program and none of the package's others, some of which rewrite files or remove metadata. Its report speaks of "AI tells"; the skill tells the assistant to use the lines and drop the verdict.

**Checked on 30 December 2026.** Version 0.1.8 of the program was installed from crates.io with the printed line, and each printed command was run on made-up files: status 0 for a clean file, an empty folder and a `.docx` it cannot read as text, 1 for findings, and 2 for a missing file, an unknown option, a broken settings file, an unreadable file in a folder and a named pipe. The files were unchanged afterwards.

**Not checked.** The method has not been tried on a real manuscript, and the routing cases in [`evals/evals.json`](prose-review/evals/evals.json) have not been run with an assistant. Only the store's search was tried: `skills_search` over all 87 skills puts this one first for "edit prose", "proofread an essay" and "UK English spelling", and `citation-audit` first for checking quotations in a thesis.
