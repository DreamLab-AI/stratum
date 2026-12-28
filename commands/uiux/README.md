# stratum-uiux

One command for the [`ui-ux-reference` skill](../../skills/design/README.md). It searches interface design reference tables that are compiled into it. It reads no file, writes only to standard output and standard error, starts no program and makes no network request.

```sh
cargo test --locked
cargo install --locked --path . --root "$HOME/.local"
stratum-uiux list
stratum-uiux search "beauty spa wellness" --domain product
```

Put the install directory's `bin` folder on PATH. The executable is complete by itself: the tables are inside it.

## The tables

`stratum-uiux list` prints each table with its row count, the statuses of its rows where they are not all active, and the columns that are searched. `--json` adds every column name.

| `--domain` | File | Rows | Searched in |
|---|---|---|---|
| `product` | `products.csv` | 194 | Product Type, Keywords, Primary Style Recommendation, Key Considerations |
| `style` | `styles.csv` | 89: 51 active, 29 supplemental, 9 deprecated | Style ID, Style Category, Aliases, Keywords, Best For, Type, AI Prompt Keywords |
| `colour` (or `color`) | `colors.csv` | 194 | Product Type, Notes |
| `typography` | `typography.csv` | 74 | Font Pairing Name, Category, Mood/Style Keywords, Best For, Heading Font, Body Font |
| `ux` | `ux-guidelines.csv` | 141 | Category, Issue, Description, Platform |
| `chart` | `charts.csv` | 25 | Data Type, Keywords, Best Chart Type, When to Use, When NOT to Use, Accessibility Notes |
| `landing` | `landing.csv` | 34 | Pattern ID, Pattern Name, Aliases, Keywords, Conversion Optimization, Section Order |
| `icons` | `icons.csv` | 105 | Category, Icon Name, Keywords, Best For, Library |
| `motion` | `motion.csv` | 20 | Category, Intensity Tier, Keywords, Trigger |
| `app` | `app-interface.csv` | 32 | Category, Issue, Keywords, Description |

`--stack NAME` takes one of 23 names, each a file under `data/stacks/`: `angular`, `astro`, `avalonia`, `flutter`, `html-tailwind`, `javafx`, `jetpack-compose`, `laravel`, `nextjs`, `nuxt-ui`, `nuxtjs`, `pyside6-qss`, `react`, `react-native`, `shadcn`, `svelte`, `swiftui`, `threejs`, `uno`, `uwp`, `vue`, `winui`, `wpf`. Together they hold 1,355 rows, 71 of them deprecated, and are searched in Category, Guideline, Description, Do, Don't, Code Good and Code Bad.

## Search

```sh
stratum-uiux search "keyboard focus modal" --domain ux
stratum-uiux search "memo props" --stack react -n 5
stratum-uiux search "elegant luxury serif" --domain typography --json
stratum-uiux search "#2563EB" --domain colour -n 50
```

`search QUERY` needs exactly one of `--domain` and `--stack`. It prints the best three rows, or as many as `-n` asks for, from 1 to 50. Each row is printed with its number in the table, its score and every column that is not empty. With `--json` the report holds the table, the query, the number of rows searched, the number that matched, the query words the table does not contain, and the rows in rank order with scores rounded to four places.

**Ranking.** Okapi BM25 with k1 1.5 and b 0.75 over the searched columns. Text is lower-cased and split into runs of letters, digits and underscores; words of one character and 22 common English words are dropped. A row must share at least one word with the query. Rows with equal scores keep their order in the table, so the same query always prints the same rows in the same order. There are no synonyms, no spelling correction and no stemming, and the tables use American spelling. A hyphenated word is two words: `e-commerce` is searched as `commerce`, the single letter being dropped, and `ecommerce` as one word is in only three places in the tables.

**Status.** Only rows whose `Status` is `active` are searched; a table without that column is searched whole. `--any-status` searches every row: the supplemental styles, which are variants of another style, and the deprecated rows. Every row of `uwp` is deprecated, so a search of it needs that option, and the command says so.

**A colour.** In the colour table a query that starts with `#` must be three or six hexadecimal digits. It finds the palettes in which some role has exactly that value and prints them in table order, with no score: the first three, like any search, unless `-n` asks for more (`#2563EB` is in 41).

**Refused, with exit status 2:** an unknown table (the message lists the names), both or neither of `--domain` and `--stack`, an empty query, a query over 200 characters or holding a control character, a query with no word of two or more letters or digits, a malformed colour, and `-n` outside 1 to 50.

**Exit status.** 0 when rows were printed, 1 when the search ran and nothing matched (the reason is on standard error; with `--json` the report is still printed, with no rows), 2 when the request was refused. A reader that closes the pipe early, as `| head -2` does, is not an error: the command stops quietly with the status it would have had. Any other failure to write, such as a full disk behind a redirect, prints `error: cannot write the output` with the reason and exits with status 2.

## The data

`stratum-uiux source` prints where the tables come from and their licence. They are the files of one commit of UI/UX Pro Max, unchanged, in [`data/`](data/SOURCE), with that project's [MIT licence](data/LICENSE). A test checks every file against the digest recorded in `data/SOURCE`. To move to a later commit, replace the files, the commit and the digests together, then run the tests: the row counts and the expected first rows in them are those of this commit and will need reading again. [NOTICE](NOTICE) lists what was not carried from the source and how this command differs from its search script.

Anyone who passes the built executable on should pass on `data/LICENSE` with it, or point at `stratum-uiux source`, which prints it.

## Licence

The command's code is AGPL-3.0-only ([LICENSE](LICENSE)). The tables it embeds are MIT ([data/LICENSE](data/LICENSE)); see [NOTICE](NOTICE). Source only: the package is not published to crates.io.
