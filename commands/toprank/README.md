# TopRank reports

Two commands for the [`toprank` skill](../../skills/seo/README.md). Both read local files, start no program and make no network request.

- `stratum-toprank report` analyses a saved Search Console snapshot.
- `stratum-toprank watch` audits a static site build on disk and rotates through its pages from one run to the next.
- `stratum-page-evidence` reports what one static HTML file says about itself. The [`answer-engine-review` skill](../../skills/seo/answer-engine-review/SKILL.md) is its guide for one page.

```sh
cargo test --locked
cargo install --locked --path . --root "$HOME/.local"
stratum-toprank report ../../skills/seo/toprank/examples/snapshot.json sample-report.json
```

Put the install directory's `bin` folder on PATH. Keep snapshots and reports in a private directory: they hold search terms.

## Report a snapshot

`stratum-toprank report SNAPSHOT REPORT` reads one JSON snapshot of up to 32 MiB and writes the report to a fresh path with owner-only permissions. It refuses to overwrite. The [snapshot format](../../skills/seo/toprank/references/search-console.md) is documented with the skill. It does not parse Search Console's CSV downloads, and no collector is published here: someone with access to the property makes the snapshot.

The report holds the totals, the top 50 queries and pages by clicks, queries grouped by position at 3, 10 and 20, queries answered by more than one page, the device split, and a comparison of the last 28 days with the 28 before them that uses only rows present in both.

## Watch a static site

The watch reads a local, unchanging site build. Give the deployed HTTPS origin without a path, and one `--agent` for each crawler token that should have access.

```sh
stratum-toprank watch "$BUILD" report.json --origin https://example.org \
    --agent Googlebot --agent OAI-SearchBot --always / --limit 30 --min-urls 20
```

Pass `--date YYYY-MM-DD` to replay an audit day and `--previous FILE` to rotate from an older report for that origin. The default date is today in UTC. The roster starts with the fixed pages, then unseen pages and then the least recently audited. Ties use ASCII case-insensitive path order followed by original spelling. Set a limit of 1 to 100 with room for rotation.

The report includes the roster, each page's SHA-256 or null for a missing page, dated history and findings. The difference list means absent from the immediately preceding report. Pages entering the sample can introduce findings that predate this run, and an absent finding on an unvisited page does not establish recovery. A successful command means a report was saved, not that the site is sound.

### Nightly use

Give each origin its own directory with mode 0700, outside the site, and keep earlier reports. Schedule this once a day:

```sh
stratum-toprank watch "$BUILD" "$REPORTS" --nightly --origin https://example.org \
    --agent Googlebot --agent OAI-SearchBot --always / --limit 30
```

A directory lock excludes simultaneous writers. The command writes a fresh private `watch-YYYY-MM-DD.json` and uses the latest earlier report. Missed dates appear in `missed_nights`. A `PAUSED` file, a duplicate date, invalid history or a conflicting origin stops the run. The date override is for isolated rehearsals.

### Coverage and limits

- **Sitemap.** A URL sitemap up to 8 MiB and 50,000 entries. Duplicate, foreign, insecure, invalid and future-dated entries are flagged. Only same-origin static paths enter the rotation. Directories and extensionless paths map to `index.html`; `.html` files are read directly. Encoded paths, queries, fragments and unsupported suffixes need separate review.
- **robots.txt.** Up to 512 KiB and 16 crawler tokens, checked against the roster, the root and `/llms.txt`, using the token's own group or the wildcard group. Longer rules win and Allow wins a tie. Stars and end anchors are supported. The advertised sitemap is checked. A missing `robots.txt` is a high finding.
- **llms.txt.** Optional. A site without one gets one low finding; one that exists, up to 1 MiB, is checked for a title, a summary, same-origin links and a link to `/llms-full.txt`, each a low finding. Only absolute `http` or `https` Markdown links count. [No search operator requires the file](../../skills/seo/toprank/references/current-guidance.md#llmstxt).
- **Pages.** Up to 4 MiB of HTML per selected page: title, canonical URL, language, viewport, description, H1 count, `noindex`, and the page checker's JSON-LD and FAQ findings. No symlink in the build is followed, and one on a rostered path stops the run with no report. No page script runs.
- **Not covered.** Live status, headers, redirects, crawler-specific responses, rendered pages, performance measurements, and anything about ranking.

## Check one page

```sh
stratum-page-evidence dist/help.html
stratum-page-evidence - < dist/help.html
```

It prints JSON: `title`, `language`, `canonical`, `description`, `noindex`, `viewport`, `h1` (the count of non-empty first-level headings), `first_heading`, `text_length`, `blocks` (JSON-LD scripts), `questions` (FAQ questions found) and `issues`. It exits 0 with no issues, 1 with issues and 2 for a usage or input error.

An issue is a JSON-LD block that does not parse, a `FAQPage` with no questions, a question with no accepted answer, or a question or answer whose text does not appear in the page's visible body. Text inside `script`, `style`, `template` and `noscript`, and inside any element with the `hidden` attribute, does not count as visible. A match anywhere in the body counts, so compare each question with its own answer by eye. Zero questions means no comparison was made.

It applies no stylesheet and runs no script, so content hidden by CSS counts as visible and content added by scripts is not seen. It does not validate schema types or resolve references. JSON nested 128 or more levels deep, a number too large for a float or an unpaired surrogate escape is reported as a block that does not parse.

## Licence

MIT; see [LICENSE-MIT](LICENSE-MIT) and [NOTICE](NOTICE). Source only: the package is not published to crates.io. The HTML parser brings four crates under MPL-2.0 (`cssparser`, `cssparser-macros`, `dtoa-short` and `selectors`), used unchanged. If you give someone a built program, send [NOTICE](NOTICE) with it: it says where the source of those four is, as section 3.2 of that licence asks.
