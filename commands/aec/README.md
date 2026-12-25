# stratum-aec

Install with `cargo install --locked --path .` from this directory in a project checkout. The command embeds the [product header](../../skills/aec/architecture-studio/products.csv) and [workplace profiles](../../skills/aec/architecture-studio/plugins/03-programming/skills/workplace-programmer/data/archetypes.json) from the [architecture-studio skill](../../skills/aec/architecture-studio/SKILL.md). Rebuild when either changes. The source material retains its [MIT licence](../../skills/aec/architecture-studio/LICENSE).

```sh
stratum-aec list
stratum-aec plan traditional-office 100
stratum-aec template
stratum-aec check products.csv
```

The example estimates 15,000 rentable square feet for **100 seats**, including 4,050 for circulation. Choose seats after accounting for attendance, growth and sharing. The JSON breakdown is a starting point for discussion. It cannot establish occupancy limits, approval or code compliance.

For a new schedule, save the template to a fresh CSV file and add a row per product. The checker reads locally and returns a non-zero exit status for a missing or reordered header, missing records, wrong column count, empty product names, formula-like prefixes, invalid dimensions, missing dimension units or unrecognised status values. It checks dimensions in inches, centimetres or millimetres. Review flagged free text manually, including genuine names beginning with punctuation. It leaves the source untouched and does not assess product claims or pricing.

The guides use project records by default. Live data, PDF extraction, image processing and the Three.js viewer require separate workspace capabilities. No external service, credential, background job or agent delegation is part of this command.
