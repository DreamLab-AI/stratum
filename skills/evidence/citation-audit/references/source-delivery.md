# Delivering evidence

Use a fresh private matter directory. Review pull-list.txt against the document and supply complete, authorised source files in sources/. Give each file a distinctive name containing the words or numbers of the relevant key, such as uksc-2015-67.txt for [2015] UKSC 67. Avoid symbolic links, hard links and subdirectories.

Run deliver and check both missing and unclaimed files. Inspect work/manifest.json before matching. A filename match is only a candidate. Verify the edition and source title, correct ambiguous file mappings by setting the file field to the exact basename, and rerun deliver. Record publisher, date, section, edition and retrieval details with the matter. Review converted text against the original, especially scanned PDFs, footnotes and tables.

- For case citations, confirm court, year, reference, parties and paragraph numbering. Record any gaps in coverage.
- For papers, confirm the DOI, version and page range. Keep an abstract separate from full text.
- For public web material, record the exact URL and retrieval date. Use only approved tools for retrieval. Do not send the draft or its confidential bibliography to an external service.
- For code, record the repository, revision, file and lines. Extract only approved paths from that revision.

Keep unavailable sources marked as missing. Replacing, changing or withdrawing evidence requires a new delivery and match. Regenerate reports and preserve earlier versions for comparison.

## Optional primary sources

For UK and EU matters, use the UK extraction profile. Review the resulting public identifiers before any network operation. With the appropriate member grants and approval to disclose the lookup terms, use the `uk-legal` and `eu-ai-act` skills after extraction, where the store has them. Keep one jurisdiction and date per matter. Check both manual pull lists, source files and the manifest. The adapters supply candidate sources. Check amendments, reach and the actual quoted passage before relying on them.
