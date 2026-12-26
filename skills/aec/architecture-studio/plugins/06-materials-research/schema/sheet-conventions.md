# Project CSV conventions

Keep one UTF-8 file per project and schedule. Preserve the source file. For edits, preview differences by row and field and write a fresh file under the agreed workspace output directory. Use the exact [33-column product header](product-schema.md) for products and a separate file for environmental declarations. Keep source URLs as plain text. Do not embed formulas or external images. Use a CSV writer to quote commas, quotes and newlines. Preserve blank unknowns and the manufacturer's units. Resolve duplicate identifiers with the project owner before combining records.

Run `stratum-aec check products.csv` before handover. Report rejected records and the scope of validation. The checker does not certify product claims, prices or compliance.
