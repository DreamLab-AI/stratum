---
name: latex-documents
description: "Write and compile LaTeX articles, mathematical documents and Beamer presentations. Resolve citations, fonts, layout failures, multi-file sources and bibliography problems."
---

# LaTeX documents

For a preprint start with the [article](templates/arxiv/arxiv-preprint.tex). For slides choose the [basic](templates/beamer/amurmaple-basic.tex), [academic](templates/beamer/amurmaple-academic.tex) or [technical](templates/beamer/amurmaple-technical.tex) example. Each uses the same small sample calculation.

1. Create a fresh project. Copy your chosen template to `main.tex` and the [example bibliography](templates/references.bib) to `references.bib`. Slides also need [Amurmaple](themes/amurmaple/beamerthemeAmurmaple.sty) beside the main file. Keep its LPPL notice.
2. Replace the example with the actual material. Record inputs and results separately. Put included images in `figures/` or `diagrams/`. Exclude unused assets. Keep labels stable and use local relative paths.
3. Review the source before running any TeX engine. The checked build uses pdfLaTeX, disables shell escape and ignores latexmk configuration. Run it in a restricted workspace with trusted source. Choose a new PDF outside the project.

```sh
stratum-reports build paper paper.pdf
pdftotext paper.pdf -
```

Check each page visually for clipped text, figures, equations, overlays and reading order. The article uses BibTeX and the academic slides use Biber. Check citation keys in both source and rendered text. Fix the first reported error and rebuild from clean inputs. For documents requiring Unicode engines, use an explicitly provisioned XeLaTeX or LuaLaTeX workflow and audit the output separately. The example is a starting point. Verify current submission requirements with the intended venue.

See the [TeX reference](references/latex-reference.md) and [Beamer guide](references/beamer.md). For an analysis with multiple figures and a release review, follow the [report workflow](../report-builder/SKILL.md).
