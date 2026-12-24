---
name: report-builder
description: "Write and typeset white papers and research reports in LaTeX. Compile an audited PDF with evidence, charts, bibliography, glossary and index."
---

# Build a report

Work in a dedicated, writable report directory. Keep source material private and use only reviewed TeX, styles and data. TeX is executable code. The compiler turns off shell escape and skips latexmk startup files. It does not sandbox an untrusted project.

## Try the complete example

From this skill directory use a new working directory. The [example](example/main.tex) is a fictional design study. It exercises the bibliography, glossary, index, figure labels and an embedded vector map.

```sh
set -eu
stratum-reports preflight
work=$(mktemp -d)
mkdir -p "$work/report/figures"
install -m 0600 example/main.tex example/sources.bib example/collection.owm "$work/report/"
stratum-reports map "$work/report/collection.owm" "$work/report/figures/collection"
stratum-reports build "$work/report" "$work/review.pdf"
pdftotext "$work/review.pdf" -
pdftoppm -scale-to 1400 -png "$work/review.pdf" "$work/page"
```

Preflight checks the base commands. The example also uses TikZ, British babel, BibLaTeX, Biber, makeindex and makeglossaries. If a tool is missing, report which step was unavailable. Never treat a PDF from another run as the result.

## Produce a report for a decision

1. **Establish evidence.** Identify the reader, decision, geographic scope and evidence date. Start from supplied sources. For new research, use only the member's approved sources and search routes. Record the document title, date, locator, precise claim, units and uncertainty for each material statement. Preserve the original tables and inputs separately.
2. **Structure.** Put main.tex and the bibliography at the project root. Open with the recommendation, evidence and main uncertainty. Split long work into chapters included with `\input{chapters/name}`. Choose the book class for long publications. Add lists of figures and tables where they aid navigation. Reserve appendices for methods and secondary data.
3. **Write and cite.** Link each quantitative statement to its source or calculation. Recompute percentages and totals from the original data. Distinguish observed outcomes from projections. Give the date and scope when comparing policies. Store the exact bibliography keys in the text and keep the bibliography local.
4. **Illustrate.** Put final PDF, PNG, JPEG, TikZ and TeX figures under figures/ or diagrams/. For charts keep the generating code with the data, label axes and units, and prefer vector PDF. For strategy use wardley-maps and input the generated map.tex. Keep alternative drafts outside these two folders. If illustration requires a rendering service, use a separately approved project application. Never send confidential data to an external image tool by default.
5. **Review.** Check facts against sources, applicability of regulations, scientific assumptions and technical feasibility in separate passes. Record dissent and unresolved questions. Remove overclaims and use UK English consistently. Run citation-audit against the final PDF and supplied source set when available. A resolved citation key does not prove that a source supports the text.
6. **Release.** Run `stratum-reports build SOURCE NEW.pdf`. The compiler works on a fresh copy, processes bibliography and index files when requested, and runs the glossary processor for generated entries. It checks the final log, consumed figures, page count, extractable text and rendering of each page. Review the resulting pages visually for cramped legends, clipped labels, wrong fonts, blank pages and misplaced floats. Deliver the PDF, source, reproducible figures and review notes. Keep each approved revision under its own name.

## Repairs

- For a missing citation check the exact key and bibliography file before rebuilding. Keep remote links as citation data and use local bibliography files.
- For an unused figure compare the path in the error to the actual chapter input. Move a draft out of the release tree. Avoid suppressing warnings globally.
- For a missing character or overflowing line fix the encoding, content, font or column width. Rerun from the source directory.
- For linked files copy reviewed inputs into the project. The builder excludes hidden files and rejects symlinks.
