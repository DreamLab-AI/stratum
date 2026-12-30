# stratum-uiux

One command for the [`ui-ux-reference` skill](../../skills/design/README.md), and since version 0.4.0 the contrast calculator of the `design-audit` skill beside it. It searches interface design reference tables that are compiled into it, `design-system` combines rows of them into one recommendation for a product, `contrast` computes the WCAG 2.2 contrast ratio of pairs of colours, and since version 0.5.0 `tokens` checks a design token file and prints the colour pairs of its roles. It starts no program and makes no network request. `tokens` reads the one or two files it is given, and no other subcommand opens a file to read it; `contrast` reads standard input when it is given no pair as an argument. It writes to standard output and standard error only, unless `design-system` is given `--output-dir`: then it also writes one or two Markdown files under the folder named.

```sh
cargo test --locked
cargo install --locked --path . --root "$HOME/.local"
stratum-uiux list
stratum-uiux search "beauty spa wellness" --domain product
stratum-uiux design-system "veterinary clinic appointments" -p "Harbour Vets"
stratum-uiux contrast '#5f6b7a #ffffff muted caption'
stratum-uiux tokens brand.tokens.json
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
| `react` | `react-performance.csv` | 44 | Category, Issue, Keywords, Description |
| `app` | `app-interface.csv` | 32 | Category, Issue, Keywords, Description |

`react` names two tables. `--domain react` is the table of React and Next.js performance rules, under the name the source project's own script gives it; `--stack react`, below, is the table of implementation notes for React, as before. The rules' rows follow other publishers' guidelines: [The data](#the-data) says whose.

`--stack NAME` takes one of 23 names, each a file under `data/stacks/`: `angular`, `astro`, `avalonia`, `flutter`, `html-tailwind`, `javafx`, `jetpack-compose`, `laravel`, `nextjs`, `nuxt-ui`, `nuxtjs`, `pyside6-qss`, `react`, `react-native`, `shadcn`, `svelte`, `swiftui`, `threejs`, `uno`, `uwp`, `vue`, `winui`, `wpf`. Together they hold 1,355 rows, 71 of them deprecated, and are searched in Category, Guideline, Description, Do, Don't, Code Good and Code Bad.

## Search

```sh
stratum-uiux search "keyboard focus modal" --domain ux
stratum-uiux search "memo props" --stack react -n 5
stratum-uiux search "barrel import bundle" --domain react
stratum-uiux search "elegant luxury serif" --domain typography --json
stratum-uiux search "#2563EB" --domain colour -n 50
```

`search QUERY` needs exactly one of `--domain` and `--stack`. It prints the best three rows, or as many as `-n` asks for, from 1 to 50. Each row is printed with its number in the table, its score and every column that is not empty. With `--json` the report holds the table, the query, the number of rows searched, the number that matched, the query words the table does not contain, and the rows in rank order with scores rounded to four places.

**Ranking.** Okapi BM25 with k1 1.5 and b 0.75 over the searched columns. Text is lower-cased and split into runs of letters, digits and underscores; words of one character and 22 common English words are dropped. A row must share at least one word with the query. Rows with equal scores keep their order in the table, so the same query always prints the same rows in the same order. There are no synonyms, no spelling correction and no stemming, and the tables use American spelling. A hyphenated word is two words: `e-commerce` is searched as `commerce`, the single letter being dropped, and `ecommerce` as one word is in only three places in the tables.

**Status.** Only rows whose `Status` is `active` are searched; a table without that column is searched whole. `--any-status` searches every row: the supplemental styles, which are variants of another style, and the deprecated rows. Every row of `uwp` is deprecated, so a search of it needs that option, and the command says so.

**A colour.** In the colour table a query that starts with `#` must be three or six hexadecimal digits. It finds the palettes in which some role has exactly that value and prints them in table order, with no score: the first three, like any search, unless `-n` asks for more (`#2563EB` is in 41).

**Refused, with exit status 2:** an unknown table (the message lists the names), both or neither of `--domain` and `--stack`, an empty query, a query over 200 characters or holding a control character, a query with no word of two or more letters or digits, a malformed colour, and `-n` outside 1 to 50.

**Exit status.** 0 when rows were printed, 1 when the search ran and nothing matched (the reason is on standard error; with `--json` the report is still printed, with no rows), 2 when the request was refused. A reader that closes the pipe early, as `| head -2` does, is not an error: the command stops quietly with the status it would have had. Any other failure to write, such as a full disk behind a redirect, prints `error: cannot write the output` with the reason and exits with status 2; since version 0.2.0 that holds for `--help` too.

## Design system

```sh
stratum-uiux design-system "SaaS dashboard"
stratum-uiux design-system "veterinary clinic appointments" -p "Harbour Vets" -f markdown
stratum-uiux design-system "financial dashboard light mode" --json
stratum-uiux design-system "SaaS dashboard" -p "Field Notes" -o . --page "Team Dashboard"
```

`design-system QUERY` takes the product, its industry and its tone in plain words and prints one recommendation: a page pattern with its sections, a style, a palette of 16 colour roles with CSS variable names, a font pairing, effects, what to avoid, a short checklist, and the table and row number each part came from. `-p NAME` sets the name in the heading; without it the query in capitals is used. `-f box` (the default; `ascii` is accepted for it) prints a box 91 columns wide, `-f markdown` prints Markdown, and `--json` prints a report with the same parts, the decision rules that fired and the rows used. A recommendation is at most some 10 KiB: the largest at this pin is the box for "Testimonial & Social Proof Widget", 10,086 bytes under its own name and 10,278 under a project name of the full 80 characters, and a test holds every product type under 24 KiB. The box is padded by display width, so a project name in CJK or with emoji keeps its right edge.

**Method.** It follows the source project's generator; [NOTICE](NOTICE) has the detail.

1. The query is searched in the product table, without its theme words when it asks for light and without a negated request for dark ("without dark mode"). The first row is the product type, if it scores above 6.0, the source script's floor for this table; a query that is a product type's own name is always that type. Otherwise the command exits with status 1 and makes nothing: it names the nearest row, points at `search --domain product`, and does not fall back to a default design. A weak match is refused because everything else follows from the product type: before the floor, "sneaker shop" was given the design of a florist.
2. The product type's row of `ui-reasoning.csv`, a table that `search` does not offer, gives a page pattern, styles in order of preference, colour and type moods, effects, what to avoid, and decision rules. A rule fires when the query holds one of the words for its condition (`if_ux_focused` for "ux", "usability", "accessibility" or "accessible", and 34 more); `must_have` rules always fire. A rule adds a constraint, a style to prefer, a page pattern or a mode.
3. The style is the first preferred style that the style table has, else the best match in the table that scores above 4.3. A query for an internal tool ("admin", "console", "back office", "dispatch" and the like), when it does not say "landing", "marketing" or "homepage", drops blur-heavy styles, prefers dense ones, and replaces a marketing page pattern with an application shell.
4. The mode is light if the query asks for light; else what a rule sets; else dark if the query asks for dark or the style is a dark one; else light. "without dark mode" and "no dark theme" are read as negations.
5. The palette is the best match in the colour table for the rule's colour mood and the query. Where it does not agree with the mode, its surface colours are replaced with a fixed dark or light set and the brand colours kept, and the output says the palette was derived. Advice against the mode chosen ("Dark mode by default") is dropped from what to avoid.
6. The font pairing is the best match for the rule's typography mood and the query; the page pattern is the row of the landing table the rule names.

The source script's table of synonyms is not here, so `darkmode`, `q&a`, `sign-up` and British spellings are not rewritten: write `dark mode`, and the words the tables use. On 474 queries compared with that script, whether a product type was found agreed in 472, and 424 of the 429 results both made were the same in every field compared; NOTICE has the samples and the seven differences.

The same query prints the same bytes on every run: nothing depends on the clock, the terminal or the environment, and there are no colours or escape sequences in the output.

**What it is.** A starting point assembled from a general catalogue by word matching. It measures no contrast, knows nothing of the project's brand, and a query that shares enough words with the wrong product type gets that type's rules: "SaaS dashboard dark mode" is matched to "Smart Home/IoT Dashboard", because "dashboard" and "dark mode" outweigh "SaaS" there. Read the `Type` line of the output first. The font rows give a URL and an import line for `fonts.googleapis.com`; the output repeats them and says that a page using them makes each visitor's browser fetch from that host. Three product types are given the style "Liquid Glass" and one "Spatial UI (VisionOS)", whose rows speak of Apple platforms, and two "Bento Box Grid", whose row says "Apple-style". These are the source's descriptions and not Apple's guidance.

### Saving

Nothing is saved unless `-o DIR` (`--output-dir DIR`) is given. With it the recommendation is also written, in a longer form with spacing, shadow and component specifications, to

```text
DIR/design-system/<project>/MASTER.md
DIR/design-system/<project>/pages/<page>.md     with --page NAME
```

and the command prints which files it wrote and which it kept. The rules:

- `DIR` must already be a folder. It is used as given, so it may be reached through a symbolic link: the caller named it. There is no default; `-o .` saves under the current folder.
- `<project>` is the project name, or the query without one, and `<page>` the page name, each in lower case with spaces turned into hyphens. The result must be one plain file name: letters, digits, `-`, `_` and `.`, not starting with `.` or `-`, not ending with `.`, and at most 80 bytes. A name with `/`, `\`, `..`, a leading `.` or any other character is refused, not repaired, so a name can never point outside the folder, at a hidden file, or be read as an option by another program. A name Windows keeps for a device (`con`, `prn`, `aux`, `nul`, `com0` to `com9`, `lpt0` to `lpt9`, with or without an extension) is refused on every system, because a project folder travels.
- Below `DIR` no symbolic link is followed. If `design-system`, the project folder, `pages`, `MASTER.md` or the page file is a link, the command refuses, with or without `--replace`.
- An existing file is never changed: the command refuses and says which file. `--replace` writes it again, as a new file that is given the old one's permissions and then takes its name, so a reader never sees half of a replaced file and a hard link elsewhere is not written through. A new file is different: it is written straight to its final name, so a reader can see half of it while it is written, and a run killed part-way leaves a cut-off file, which later runs refuse as existing until it is removed or `--replace` is given. A file with no write permission is not replaced, `--replace` or not: its owner marked it, and a rename would get round the mark. Make it writable first.
- With `--page`, only the page file is written when `MASTER.md` is already there; the master file is kept as it is, `--replace` or not, so hand edits survive. Without `--page`, `--replace` rewrites `MASTER.md` and no page.
- Every check is made before anything is created. A refusal leaves the folder exactly as it was. That is true of refusals. If a write then fails, for a full disk or a permission, the command removes the files and folders this call created and reports the failure with status 2; a file it had already replaced stays replaced, which can only be the last file written. A failure while removing is not reported.

The layout, the lower-case names, the 80-byte limit, the refusal to overwrite without an option and the temporary file for a replacement follow the source project's generator, which writes new files through a temporary file too; the rest of these rules are this command's ([NOTICE](NOTICE)).

The checks and the write are separate steps. A process that can write to `DIR` and swaps a folder for a link between them is not defended against: do not save into a folder that something untrusted is writing to at the same time. Files and folders are created with the process's umask.

A page file holds what the page's name and the query bring up in the style, UX and landing tables: layout, sections and a few recommendations as overrides of the master file. It is thin; treat it as a place to write the page's real decisions.

**Refused, with exit status 2:** the rules for a query under Search; a query that is only a theme ("light mode", "dark mode"); a project name that is empty, over 80 characters or holds a control character; a query, project name or page name with a character that is not seen and can hide or reorder text (zero-width characters, direction marks and overrides, line and paragraph separators, tag characters), whether or not anything is saved; `--page` or `--replace` without `--output-dir`; `--format` with `--json`; and every case under Saving. **Exit status 1:** no product type matched well enough; the reason, the nearest row and the query words the product table does not contain are on standard error, and `--json` prints a small report with `"category": null` and the nearest row with its score. Nothing is saved. A closed pipe is treated as it is for `search`; the files, written before the report is printed, are kept.

## Contrast

```sh
stratum-uiux contrast '#5f6b7a #ffffff muted caption'
stratum-uiux contrast '#777 #fff placeholder' '#ffffff80 #000 overlay' --json
stratum-uiux contrast < pairs.txt
```

`contrast` computes the contrast ratio that WCAG 2.2 defines (W3C Recommendation, 12 December 2024) for pairs of sRGB colours and says whether each reaches three thresholds. It reads none of the tables.

**Input.** One pair to a line: `FOREGROUND BACKGROUND [LABEL...]`, the fields divided by spaces or tabs. A blank line and a line whose first character, after any spaces and tabs, is a semicolon are skipped. Give each line as one quoted argument (an unquoted `#` starts a comment in a shell), or give no argument and send the lines on standard input. A line that begins with a hyphen would be read as an option: put `--` before it, `stratum-uiux contrast -- '-x #fff'`. No file is opened: a file name given as an argument is read as a pair and reported as unchecked. With no argument and a terminal as standard input the command refuses and does not wait.

```text
#1b2a3a #ffffff body text on the page
#5f6b7a #ffffff muted caption
; a comment
#ffffff #1d5fa8 label on the save button
```

**Output.** A header and one line for each pair, tab separated:

```text
ratio	text	large	non-text	fg	bg	label
14.59	pass	pass	pass	#1b2a3a	#ffffff	body text on the page
5.42	pass	pass	pass	#5f6b7a	#ffffff	muted caption
6.45	pass	pass	pass	#ffffff	#1d5fa8	label on the save button
```

`text` is the 4.5:1 of success criterion 1.4.3 Contrast (Minimum), `large` its 3:1 for large-scale text, and `non-text` the 3:1 of 1.4.11 Non-text Contrast. Each is `pass` or `FAIL`. The command does not know whether a colour is text, a border or decoration, so which column applies to a pair is for the reader to say, and a `FAIL` does not change the exit status. `--json` prints the three thresholds, the number of pairs computed and not computed, and each pair with its line number, its fields, the ratio, and `true` or `false` under `text`, `large_text` and `non_text`; **What is printed of the input**, below, says what is escaped in each form.

**The arithmetic.** Each 8-bit channel is divided by 255 and made linear: `c / 12.92` if `c <= 0.04045`, otherwise `((c + 0.055) / 1.055) ^ 2.4`. The relative luminance is `0.2126 R + 0.7152 G + 0.0722 B`, and the ratio `(L1 + 0.05) / (L2 + 0.05)` with `L1` the lighter, so the order of the two colours does not matter. It is computed in 64-bit floating point. Each threshold is compared with the ratio as computed. The ratio printed is cut to two decimal places and never rounded up, so that a ratio of 4.4781 is printed as 4.47 and one of 2.9953 as 2.99, not as 3.00; the printed figure is never more than the ratio. The JSON report gives the same cut figure as a number.

**Only `#rgb` and `#rrggbb` are computed**, in either case. A colour with alpha (`#rgba`, `#rrggbbaa`), a colour name, `rgb()`, `hsl()`, `oklch()`, a value with a trailing comma, a line with one field, a line that begins with a byte order mark and a line that ends with a carriage return are not: the line is printed with `unchecked` and three hyphens in the first four columns, in the JSON report with `null` for the ratio and the three answers and a `reason`, and a count with the line numbers goes to standard error. An unchecked line is never a pass. The pairs that could be computed are still printed.

**Exit status.** 0 when every pair was computed, whether it passes or fails. 2 when any line was not computed; when no pair was read, in which case the table ends with `nothing checked: no colour pair was read` (with `--json` that sentence is on standard error), so that an empty list cannot pass for a clean one; and when the input was refused. **Refused, with nothing printed on standard output:** input over 1 MiB (1,048,576 bytes), more than 10,000 pairs, standard input that is not UTF-8, and a terminal as standard input with no argument. Status 1 is not used by `contrast`. A closed pipe is treated as it is for `search`.

**What is printed of the input.** The fields and the label are printed as given, the label with single spaces between its words, except for three kinds of character, which are never printed as they are:

- control characters: U+0000 to U+001F, U+007F, and U+0080 to U+009F, which some terminals obey as they obey an escape;
- characters that are not seen and can hide or reorder text: the soft hyphen, the zero-width characters, the marks, embeddings, overrides and isolates of text direction, the line and paragraph separators, the byte order mark, the interlinear annotation marks and the tag characters (the list that `design-system` refuses);
- characters that draw a blank or nothing: every space but the ASCII one (U+00A0, U+1680, U+2000 to U+200A, U+202F, U+205F, U+3000), the Hangul fillers (U+115F, U+1160, U+3164, U+FFA0), the Braille blank (U+2800), the combining grapheme joiner (U+034F), the variation selectors (U+180B to U+180D, U+180F, U+FE00 to U+FE0F, U+E0100 to U+E01EF), two Khmer vowels that are not drawn (U+17B4, U+17B5) and the format controls of musical notation (U+1D173 to U+1D17A).

In the table each is written as `\u{...}` with its code point in hexadecimal, so the text shown there is not always the text given: `#fff` followed by a no-break space is shown as `#fff\u{a0}`. A label in ordinary writing can hold such characters: French spacing (U+00A0, U+202F), an emoji followed by U+FE0F, or a sequence joined by U+200D or U+200C will show escapes in the table. In the JSON report each is written as the JSON escape `\uXXXX`, in UTF-16 units, so a character above U+FFFF is two escapes; a JSON reader turns them back into the characters, and the strings it gets are the input's own. That is 520 code points, chosen and listed above; it is not every character of Unicode that can mislead. A combining mark, a letter that looks like another, and an emoji sequence without its variation selector are printed as they are, so the table shows which code points of these three kinds a line held and does not show that two labels which look alike are the same.

Every `--json` report of this command is printed through the same function since version 0.4.0, so the query that `search --json` gives back, and the names in a `design-system --json` report, are escaped in the same way. No table holds such a character at the pinned commit, so no report made from the tables alone has changed.

**The awk script it replaces.** The `design-audit` skill has computed this with [`contrast.awk`](../../skills/design/design-audit/scripts/contrast.awk), and still carries the script for a workspace without this command. The format, the columns, the words and the exit statuses 0 and 2 are that script's. On the 362 pair lines of [`tests/golden/contrast.pairs.txt`](tests/golden/contrast.pairs.txt) the output is byte for byte what the script prints under mawk 1.3.4 and under gawk 5.4.1, which a test checks against a kept copy; [NOTICE](NOTICE) has that comparison, a larger one made by hand, and the five things that differ on purpose: the escaping above, the limits, the remark on standard error, pairs as arguments with the JSON report, and a guard on the cut ratio that no compared pair needed.

## Token files

```sh
stratum-uiux tokens brand.tokens.json
stratum-uiux tokens brand.tokens.json '{role.text.default} {role.surface.page}'
stratum-uiux tokens brand.tokens.json --pairs brand.pairs.txt | stratum-uiux contrast
```

`tokens` reads a file in the format of the Design Tokens Format Module 2025.10 and its Color Module, two reports of a W3C Community Group of 28 October 2025 that are not W3C standards. It follows every reference, gives every token its type, and holds every value to that type. It uses none of the tables.

**Output.** With no pair, a table of the tokens, tab separated: token, type, value, and the token it refers to. A value is that at the end of the references, a colour as `#rrggbb`, and is cut to 80 characters. Errors, notes and a last line with the counts go to standard error, each with the section it rests on:

```text
error: size.gap: $value.unit: not px or rem [Format 8.2]
```

`--json` prints the tokens, the errors and the notes as one report. A value is given in full at the token that holds it; a token that refers to it has `null` there and the holder's name under `value_from`. At most 1,000 errors and 1,000 notes are kept, and all are counted.

**An error** is something the two documents forbid: a name that is empty, begins with `$` or holds `{`, `}` or a full stop; a token with no type of its own, of its target or of a group around it; a type that is not one of the thirteen; an object that is a token and a group at once; a reference that is malformed, leads nowhere, leads to a group, to a token of another type, or round in a circle; a colour with an unknown space, a component out of range or a `hex` that is not six digits; a `dimension` in anything but `px` or `rem`, a `duration` in anything but `ms` or `s`; a composite value that lacks a part or has one too many. **A note** is something they allow and a reader may want to know: two names that differ only in case, a property they do not define, a `hex` that is not the value of the sRGB components beside it, an sRGB component that is `"none"`, which is read as 0, an object with a type and no value.

**Pairs.** The format has no field that says which colour sits on which, and the command does not guess. It prints the pairs it is given, as arguments or in the file named with `--pairs`, one to a line: `{FOREGROUND} {BACKGROUND} [LABEL...]`. Each name is in curly braces, as a reference is written in the token file, because a name may hold a space. Blank lines and lines that begin with a semicolon are skipped, and a line that is not a pair is refused. The output is what `contrast` reads. Without a label the line is labelled `FOREGROUND on BACKGROUND`.

- A colour in `srgb` is given by its components, each rounded to 8 bits, with a component `"none"` counted as 0 and a note that says so. A colour in another space is given by its `hex` fallback, with a note, and it is then the fallback that is measured. No colour space is converted here.
- A side with no opaque colour (a token that is missing, has an error or is not a colour; an alpha below 1; another space with no `hex`) is printed as the word `uncomputed` and the reason follows the label. `contrast` reports such a line as unchecked and exits 2, so a pair is not lost in the pipe. A pipe shows only the last command's exit status unless the shell is told otherwise (`set -o pipefail`), so check the token file by itself as well.

**Not read: `$extends` and `$ref`.** The format also lets a group copy another (`$extends`) and a reference be a JSON Pointer (`$ref`), and it requires tools to support the second. This command supports neither and is not a conforming tool of that format. A file that uses either is refused whole, with status 2 and the place of the first use, because a check that skipped them would report tokens as missing that are there and pass values it had not seen. The Resolver Module, for files with several themes, is not read either: check each theme's file by itself.

**Exit status.** 0 when no error was found. 1 when one was. 2 when a pair has no two colours, `--pairs` held no pair, or the file held no token; and when something was refused. **Refused, with nothing on standard output:** a name that is not a regular file (a pipe is not waited for), text that is not UTF-8 or not JSON, a name given twice in one object, a token file over 4 MiB or with more than 20,000 tokens and groups together (since version 0.5.1), a list of pairs over 1 MiB or 10,000 pairs, objects 128 or more levels deep, a token's path over 512 bytes, `$extends`, `$ref`, and a line that is not a pair.

A clean result says that the file keeps to the rules above. It does not say that the values are good ones, that every tool will read the file, or that the interface uses the tokens.

## The data

`stratum-uiux source` prints where the tables come from, their licence, and the notice for the one table whose rows began elsewhere. They are 35 files of one commit of UI/UX Pro Max, unchanged, in [`data/`](data/SOURCE), with that project's [MIT licence](data/LICENSE): the 34 tables above and `ui-reasoning.csv`, 194 rows of rules, one for each product type, which only `design-system` reads. A test checks every file against the digest recorded in `data/SOURCE`. To move to a later commit, replace the files, the commit and the digests together, then run the tests: the row counts and the expected first rows in them are those of this commit and will need reading again. [NOTICE](NOTICE) lists what was not carried from the source, how this command differs from its search script, and what `design-system` takes from its generator.

**The React performance table.** `react-performance.csv` was held back until version 0.3.0, because the source project's repository does not say where its rows come from. They were traced: rows 1 to 42 are that project's one-line shortenings of 42 rules of Vercel's React Best Practices (<https://github.com/vercel-labs/agent-skills>), which its publisher states is under the MIT licence, with no licence file and no copyright line, and rows 43 and 44 were rewritten later against three pages of the React documentation, which is under CC BY 4.0. [`data/react-performance.NOTICE`](data/react-performance.NOTICE) records that, quotes the publisher's licence statements, credits both and carries the MIT permission notice; the file itself is unchanged, like the others. The rows are not Vercel's or the React team's text as published, and neither has endorsed them. `design-system` does not read this table, as the source project's generator does not.

Anyone who passes the built executable on should pass on `data/LICENSE` and `data/react-performance.NOTICE` with it, or point at `stratum-uiux source`, which prints both.

## Licence

The command's code is AGPL-3.0-only ([LICENSE](LICENSE)). The tables it embeds are MIT ([data/LICENSE](data/LICENSE)); in one of them rows 1 to 42 follow another publisher's rules, used under MIT as that publisher names it, and rows 43 and 44 are credited to the React documentation (CC BY 4.0) in case they are an adaptation of it, which is open for the repository's owner; [data/react-performance.NOTICE](data/react-performance.NOTICE) has both, and the package's licence expression is unchanged. MIT too is the generator that `design-system` follows: its method, its fixed values and the wording of its templates are that project's, used under the same licence. See [NOTICE](NOTICE). Source only: the package is not published to crates.io.
