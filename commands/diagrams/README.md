# Offline diagrams

To put both commands in a workspace image, install this directory in the image build and keep it on the `PATH`. The following instructions cover a standalone installation.

Install both commands from a reviewed project checkout with Node 18 or newer and npm. From this directory run the following in a member workspace.

```sh
node --test *.test.cjs
npm install --offline --ignore-scripts --no-audit --no-fund --global --prefix "$HOME/.local" .
export PATH="$HOME/.local/bin:$PATH"
stratum-mermaid --help
```

Keep the checkout available if npm links the directory. Both commands load the same local [Pele build](vendor/pele/VERSION) after checking its digest. The [licence](vendor/pele/LICENSE) travels with it. No browser or network service is required. Git supplies revision checks. Install ImageMagick only for PNG output.

This repository's own diagram corpus was checked with an earlier copy of the generator, kept at `docs/diagrams/tools` because dated evidence records name that path. This directory is the maintained one.

- [Mermaid](../../skills/diagrams/mermaid-diagrams/SKILL.md) checks individual sources or fenced Markdown blocks. Exports require fresh filenames.
- [Repository diagrams](../../skills/diagrams/diagrams-as-code/SKILL.md) checks topic structure, citations and coverage. Use trusted project trees. The generator can read sibling repositories and replace generated indexes, reports and renders. Start with `--check --strict-citations` for a read-only review.
