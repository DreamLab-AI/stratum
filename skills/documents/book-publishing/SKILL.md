---
name: book-publishing
description: "Turn a manuscript into a typeset book, prepare print or preprint submission files, reconcile footnotes and bibliography, and check page geometry."
---

# From manuscript to proofs

1. Record the edition, rights, manuscript revision, required trim, margins, bleed, target format and current submission requirements. Confirm the target accepts the chosen engine. Keep publisher templates when provided.
2. Inventory chapters, tables, notes and figures in reading order. Use the [working book](example/main.tex) as a starting point for a six by nine inch interior without bleed. Keep front matter, chapters and back matter separate. Match headings, language, running heads, page numbers and blank rectos to the brief.
3. Map every chapter and footnote number to a stable citation key or a retained explanatory note. Deduplicate sources by identifier and verify editions and page ranges. See [citation and typography conventions](references/latex-conventions.md). Escape TeX special characters in manuscript text. Check labels and cross-references after conversion.
4. Keep reviewed release assets in figures/ or diagrams/. Prefer original vectors. For raster artwork calculate effective resolution from pixels divided by printed inches. Check captions, permissions, contrast and greyscale. Revise artwork as separate work.
5. Build only reviewed local sources. From a fresh directory with SKILL set to this skill's installed directory, run

```sh
stratum-reports build --xelatex "$SKILL/example" proof.pdf
pdfinfo -box proof.pdf
pdftotext -layout proof.pdf proof.txt
pdftoppm -scale-to 900 -png proof.pdf proof
```

Replace the example with the manuscript directory containing main.tex. The member needs latexmk, XeLaTeX, xdvipdfmx, memoir, fontspec, Latin Modern, BibLaTeX, Biber and Poppler. The builder disables shell escape and refuses existing output. Use the default pdfLaTeX mode only with compatible sources.

Compare the extracted text against the inventory. Inspect the rendered spreads, contents, chapter openings, page breaks, tables, references and index. Check embedded fonts with `pdffonts proof.pdf`. For print, reconcile the actual page count with the cover and spine template. For a preprint, rebuild the exact upload source package in a clean directory using the target's allowed engine and bibliography format. Flag outstanding publisher checks. Deliver sources, proof and review notes. Submission is a separate action.
