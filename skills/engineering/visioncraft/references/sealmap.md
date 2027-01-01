# Sense-check and document with Sealmap

Use this when a change touches Rust that authored diagram topics describe, or
when unfamiliar Rust needs a structural read before an edit. Sealmap reads Rust
source without compiling it and gives every definition a stable `sym:` id with
signature and body hashes. It is an inspection aid and a way to find the
documentation a change affects. It does not decide whether a change is right.

Sealmap is optional and is a separate program,
<https://github.com/DreamLab-AI/sealmap>, not included here. On 29 December
2026 crates.io held the crate `sealmap` at 0.4.0, published on 3 November 2026
under MIT OR Apache-2.0, with its three earlier versions yanked. Since
1 January 2027 it holds 0.4.1, the same program with library versions that
have security fixes, and 0.4.0 is to be yanked. Confirm
`sealmap --version` before relying on it. Of the commands below, `dense`,
`resolve` and `pack --diff` were run with 0.4.0 on a made-up crate that had
no authored topics, so the last selected nothing; `pack` with a topic id and
the other subcommands were read in its help. Where it is absent, report the check
as unavailable, read the source and callers directly, and, where the store
holds it, use the citation checks of the `diagrams-as-code` skill for the
authored record. Rust is the only language adapter.

## Before the change: read the code and the record

```sh
sealmap dense . --stats
sealmap resolve 'sym:cargo <package> . <path>().'
sealmap pack <TOPIC-ID> --budget 400000 -o <fresh-file>
sealmap pack --diff <base-revision> --budget 400000 -o <fresh-file>
```

`dense` writes `.sealmap/dense/dense.txt` (skeletons and call trees) and
`_index.txt` (name, `sym:` id, path and lines). Keep `.sealmap/` ignored and
regenerate it; never trust a copy left on disk by an earlier revision. Quote
`sym:` ids, which contain spaces. Add `--tests` when tests matter to the claim.

`pack` with topic ids gathers the authored topics for the area with a dense
slice of the code they cite. `pack --diff` selects every topic whose cited
files or build inputs differ from the base revision, including uncommitted and
untracked changes. Both refuse an existing output path and refuse rather than
truncate when over budget; the budget is bytes. Packs contain source, so they
stay with people and tools entitled to that source.

Read the selected topics before editing and compare the intended change with
what they assert: the owning module, call order, error branches, state stores
and any recorded decision. A topic is a lead. Check each claim you depend on
against the source at the current revision. Three results are possible:

- The change agrees with the record. Proceed.
- The record is already wrong. Note the topic and the contradicting source
  line; correct it with the change or list it as unreviewed debt.
- The change contradicts a recorded decision. Stop and raise it before
  implementing. A decision changes through its ADR, not through a diff.

## After the change: sense-check the diff

Resolve the symbols you expect to touch before editing and keep the output.
`resolve` reads the current tree only, so the earlier result must be retained
or taken from a checkout of the base revision. Regenerate `dense` and resolve
them again afterwards:

| `resolve` shows | Meaning | Follow-up |
|---|---|---|
| `sig` and `body` unchanged | Formatting or comments only | None from this check |
| `body` differs, `sig` same | Behaviour changed | Regression and control cover the new behaviour |
| `sig` differs | Contract changed | Callers, consumer fixtures and any governing decision |
| `absent` (exit 1) | Renamed, moved out or removed | Callers, feature gates and every citation of the id |

Then read the call trees around those symbols for effects the change did not
intend: a new caller of a privileged function, a second writer to one store, a
dropped error branch, or a path that now bypasses a validator. In the dense
view a call marked `~` is inferred from names and one marked `?` is external
and unresolved; confirm either in source before it supports a finding. No edge
shows that a runtime takes the path. For a failure
that crosses several modules, continue with
[diagram diagnosis](diagram-diagnosis.md).

## Keep the documentation current

Run `sealmap pack --diff <base-revision>` over the final diff. Its topic list
is the review queue for documentation. The selection is deliberately wide: a
lockfile, manifest or build-configuration change selects topics well beyond
the edited code, and unattributed sources stay selected. Selection does not
show that a topic is wrong, and it cannot find a dependency nobody recorded.

For each selected topic, decide whether its claims still hold at the new
revision. Correct the ones that do not, following the corpus's own topic
contract (the `diagrams-as-code` skill describes one, where the store holds it),
and keep the citation form the corpus already uses.
Topics that cite only `path:line` still pack as text, without dense slices.
Land the code and its topic corrections together where the repository allows.
Append current evidence to a topic and preserve its historical stamps.

Then run the corpus checks the project uses. In a Stratum workspace whose image
includes `stratum-diagram-index`:

```sh
stratum-diagram-index docs/diagrams --check --strict-citations
```

A resolving citation and a clean render do not show that a claim is true. In
the delivery report give the denominator: topics selected, topics reviewed
against source, topics corrected, and topics left unreviewed with the reason.
Where the store holds the `sealmap-review` skill, use it when a corpus needs a
scheduled drift review or an independent challenge of what its diagrams imply.

## Limits

- Extraction does not type-check. Macro-generated and dependency code can stay
  unresolved, so an absent edge is not evidence that no call exists.
- `generate --check` compares generated views with a fresh generation. It says
  nothing about authored topics.
- Seals (`seal sign`, `verify`, `seal-check`, `stale`) are experimental. A seal
  whose hashes still hold does not show that its topic remains true, and
  symbol-level staleness missed real changes in Sealmap's own evaluation. Use
  the file-based `pack --diff` queue, and treat a seal as a gate only where
  project policy has adopted one.
- Receipts are a separate surface: `sealmap review` checks finding
  dispositions and artefact bytes as described in
  [review evidence](review-evidence.md).
