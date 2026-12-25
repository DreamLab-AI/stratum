# Search Console snapshots

`stratum-toprank report` reads one JSON snapshot of Search Console data and
writes one report. It contacts nothing. Stratum publishes no collector: the
snapshot is made by whoever holds read access to the property, outside the
workspace, and handed over as a file. Keep service account files, access
tokens and signing keys out of the workspace, and stop if no approved snapshot
is available.

```sh
stratum-toprank report snapshot.json report.json
```

Use a private directory and a fresh report path: the command refuses to
overwrite. Confirm the property, end date and window in the snapshot before
interpreting results.

## Format

The [example](../examples/snapshot.json) shows every field.

| Field | Holds |
|---|---|
| `site` | The Search Console property, for example `sc-domain:example.org` |
| `end`, `days` | The inclusive end date and the length of the main period, 1 to 365 days |
| `summary` | No row, or one row with no keys: the totals for the main period |
| `devices` | Up to 10 rows keyed by device |
| `query_pages` | Up to 1,000 rows keyed by query and page |
| `overall` | `queries` and `pages` for the main period, up to 1,000 rows each |
| `recent`, `previous` | `queries` and `pages` for the last 28 days and the 28 days before them, up to 200 rows each |

A row is `{"keys": [...], "clicks": n, "impressions": n, "ctr": f, "position": f}`.
`ctr` is a fraction from 0 to 1, as the Search Analytics API returns it. Keys
must not repeat within a list. Rows are a sample: they need not sum to the
total, and a populated snapshot without a `summary` row is refused.

## Reading the report

The report lists the top 50 queries and pages by clicks, groups query positions
at 3, 10 and 20, splits by device, and compares the two 28-day windows using
only rows present in both. A row missing from one window cannot establish a
rise or a fall. Search Console data arrives late and is revised for a few
days; allow for that when the end date is recent.

When a collection fails, ask its owner to check the property, access, clock
and quota. Never substitute zeroes for a failed response. Reports contain
search terms, which can be sensitive: share only the aggregates needed.
