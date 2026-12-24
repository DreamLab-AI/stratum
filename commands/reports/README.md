# Reports and strategy maps

This optional workspace command combines the [report](../../skills/documents/report-builder/SKILL.md) and [Wardley map](../../skills/documents/wardley-maps/SKILL.md) workflows. Map rendering needs only the binary. Typesetting uses local TeX and Poppler. The [LaTeX templates](../../skills/documents/latex-documents/SKILL.md) use this same checked build for articles and presentations. Neither command needs a model key or a browser.

## Install in a worker

Use a clean project checkout. Run these commands here, choosing the Linux musl target matching the worker.

```sh
T=x86_64-unknown-linux-musl
export CARGO_TARGET_DIR="$(mktemp -d)"
cargo test --locked --target "$T"
cargo build --locked --release --target "$T"
"$CARGO_TARGET_DIR/$T/release/stratum-reports" preflight
```

Four of the six integration tests drive latexmk, a TeX distribution and Poppler, and are marked ignored: run `cargo test --locked -- --include-ignored` where those are installed, with the `skills/documents` directory beside this one. CI runs the other two. To build just the binary use the build command alone. Add `--binary "$CARGO_TARGET_DIR/$T/release/stratum-reports"` to the [`stratum-skills bundle`](../../docs/crates/stratum-skills.md#optional-workspace-commands) command for the image. Rebuild the skill store with the `documents` module and run `stratum-skills check` in the workspace. The skills declare their prerequisites independently.

Run the [example](../../skills/documents/report-builder/SKILL.md#try-the-complete-example) from the installed skill to verify the actual image. Its dependencies include latexmk, pdfLaTeX with graphics, TikZ, British babel, BibLaTeX, glossaries and makeidx, Biber, makeindex, makeglossaries, pdfinfo, pdftotext and pdftoppm. Preflight checks the base executables. The example exercises the optional packages and passes.

## File contract

- `stratum-reports map INPUT DIR` accepts a JSON graph or a .owm file using the [documented subset](../../skills/documents/wardley-maps/SKILL.md#render-locally). Use `--template NAME` for a JSON collection. It writes map.svg, map.tex, map.json, map.owm and map.mmd in a new directory. Use a compatible Mermaid preview for the optional .mmd export. The native SVG and TikZ paths are independent of it.
- `stratum-reports build SOURCE NEW.pdf` expects reviewed local input with main.tex. Keep the output outside SOURCE. A fresh temporary directory receives non-hidden TeX sources, local styles, bibliography data, text and CSV or DAT tables. Images must be PDF, PNG or JPEG under figures/ or diagrams/. TeX and TikZ files in those two directories count as release assets too. Place drafts elsewhere. Links are refused.
- The command skips latexmk configuration files and disables shell escape. Use only trusted projects within a restricted workspace. Compilation runs under the member's permissions. Do not give it arbitrary uploads or allow remote bibliography data.
- The final recorder must show consumption of every release asset. The build fails on unresolved references, missing glyphs, overfull boxes, missing index or glossary output, empty text or failed page rendering. It publishes a new PDF without replacing existing files. A failed check leaves the destination unpublished. Review the actual content and appearance before delivery.

The original example uses a fictional library. Its bibliography tests the workflow and supplies no real-world evidence.

## Books

Use `stratum-reports build --xelatex SOURCE NEW.pdf` for [Unicode book manuscripts](../../skills/documents/book-publishing/SKILL.md). This selects XeLaTeX and xdvipdfmx with the same staging, audit and publication rules. Preflight covers the default engine. Run `cargo test --locked --test cli unicode_book -- --ignored` with the book skill, memoir, fontspec, Latin Modern and Biber installed to verify the alternative engine, bibliography and trim.
