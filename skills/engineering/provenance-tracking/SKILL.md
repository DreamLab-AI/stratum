---
name: provenance-tracking
description: "Attach a source chain and claim verification log to a finished research artefact. Record evidence quality and limitations and detect changes to local inputs or output."
---

# Research provenance

Work from the finished artefact. Record the specific claim, evidence and verification method while the source is available. With permission, inspect the original publication, follow redirects to the final content, check dates and retain a permitted local snapshot. An accessible URL alone cannot verify a claim. Record unavailable, conflicting or rejected sources too. Use the project research tools for live retrieval.

Start with the [worked ledger](ledger.json). Replace all example data with observed facts. Save it beside the artefact. Dates are ISO calendar dates. Use one line per text field and unique short source IDs. Keep local snapshots under the ledger directory. Paths are relative to the ledger. Omit the snapshot field for a source with no retained copy.

- Classify a source as `primary`, `secondary` or `self-reported`. Set confidence to `high`, `medium` or `low`.
- Use `verified` or `archived` only when the relevant material was checked. Otherwise record `unverified`, `redirect`, `dead` or `rejected`.
- Record `PASS` only for supported claims. Use `CAUTION` for uncertainty or inference and `FAIL` for a failed verification. Document contradictory observations and time limits.

```sh
stratum-provenance record analysis.pdf ledger.json
stratum-provenance check analysis.pdf ledger.json
```

The first command writes `analysis.provenance.md` beside the PDF. The second rebuilds the record in memory and compares the bytes. Use `--record NAME` on both commands to preserve multiple revisions or distinguish files with the same stem. Keep previous records intact. The tool checks consistency and local SHA-256 digests. A reviewer is responsible for factual support and source quality. For an independent audit retain a trusted version of the record elsewhere.

Keep sensitive material out of URLs and logs. If project policy permits, share a short verification summary through the member's scoped memory tools. Keep source contents and private paths local.
