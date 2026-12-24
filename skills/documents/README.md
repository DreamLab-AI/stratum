# Module: documents

| Skill | Use it to | Needs |
|---|---|---|
| `report-builder` | Write and typeset a white paper or research report, with every figure, citation and page checked | `stratum-reports`, `latexmk`, `pdflatex`, `biber`, `makeglossaries`, `makeindex`, Poppler |
| `latex-documents` | Write and compile LaTeX articles, mathematical documents and Beamer slides | `stratum-reports`, `latexmk`, `pdflatex`, `bibtex`, `biber`, Poppler |
| `book-publishing` | Turn a manuscript into a typeset book interior and check it for print | `stratum-reports`, `latexmk`, `xelatex`, `xdvipdfmx`, `biber`, Poppler |
| `wardley-maps` | Map a value chain against evolution and render it as SVG, TikZ and editable sources | `stratum-reports` |

`stratum-reports` is published in this repository, in [`commands/reports`](../../commands/reports/README.md). Map rendering needs only that binary. Typesetting needs a TeX distribution you install yourself; `stratum-reports preflight` stops at the first base executable it cannot find.

**Licence.** `AGPL-3.0-only`, as the repository, with one exception: `latex-documents/themes/amurmaple/beamerthemeAmurmaple.sty` is the Amurmaple Beamer theme, copyright Maxime Chupin, under the LaTeX Project Public License 1.3 or later, as the notice in the file says. The file is the unmodified CTAN copy of version 1.3 (sha256 `23e3806b…`); do not edit it here, because that licence requires a changed file to say so.

Wardley mapping is Simon Wardley's work, which he shares under CC BY-SA 4.0. `wardley-maps` uses his terms for doctrine, climatic patterns and gameplay; the reference text is this project's own.

**Differences from the text these were taken from.** A link and mentions of unpublished skills are removed, along with a passage describing conversion stages the skill does not have.
