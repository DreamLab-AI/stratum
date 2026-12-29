# Checks for documents that explain a repository

`stratum-explainer` checks Markdown documents that explain a product against the checkout they were written from, takes stock of that checkout, and builds the documents into a plain static site. It is the tool of the skill [`explainer`](../../skills/engineering/explainer/SKILL.md), in the module [`engineering`](../../skills/engineering/README.md). It starts no program, not even Git, and opens no connection. Only `site` writes, into a directory that must not exist yet.

Build from this repository at a pinned revision with `cargo build --locked --release`, and stage `stratum-explainer` into the workspace image. `cargo test --locked` runs the commands printed in the skill, so it runs in this tree. Linux 5.6 or newer is needed, for `openat2`.

The skill's guide shows seven of the eight subcommands with what they print. The eighth, run from the skill's directory:

```sh
stratum-explainer surface --repo example/repo
```

```text
/ page app/page.tsx
  headings: "Kitchen timer"
  buttons: "Start"
  field labels: "Seconds"
  titles and placeholders: "How long?"
1 page, 0 frames, 0 endpoints in 1 interface file. Read from the source as text, and not from the running product: words built at run time are missing, and words behind a setting are included.
```

## Subcommands

| Subcommand | Reads | Establishes | Exits 1 when |
|---|---|---|---|
| `ledger --repo DIR LEDGER.md` | Code spans `path:3`, `path:3-5`, `path:3-5,9` | Each range is in a text file of the checkout. Prints the lines, up to 40 of each range and 200 characters of each line | A reference cannot be followed, or there is none |
| `citations --docs DIR --repo DIR [--all]` | Links `[words](src:path#L3-L5)`; without `#`, the whole file | Each range exists. Where the words are a name in code or a route, whether that name is on the cited lines. It does not judge a claim, and says so in every report | A name is elsewhere or absent, a range or a path is wrong, a document was not read, or there is no citation |
| `links --docs DIR` | Every link and picture | A local one leads to a file or a heading inside the documents. Outside addresses are counted and not opened. Links and pictures written as raw HTML are not seen. | One leads nowhere, or a document was not read |
| `prose [--allow FILE] FILE.md...` | The prose, without code, addresses and HTML | Which phrases of a fixed list occur, and where | One occurs |
| `coverage --docs DIR --repo DIR [--dirs] [--routes] [--compose] [--records] [--omit]` | Names of directories, HTTP routes, Compose services and numbered records | Which names are written in no document. A name written is not a part explained | One is missing, an omission names nothing, a document was not read, or no part was found |
| `surface --repo DIR [--words N]` | `.tsx`, `.jsx`, `.ts`, `.js`, `.vue`, `.svelte` | An inventory by pattern: pages and endpoints by the file conventions of Next.js and SvelteKit, and the words in headings, buttons, labels and properties there and in the components a page imports directly | Never |
| `diagrams --repo DIR [--dir DIR]` | Diagram files and fenced blocks, and the front matter beside them | An inventory. Nothing is drawn or compared with the code | Never |
| `site --docs DIR --out NEW_DIR --title TEXT [--lang TAG] [--revision TEXT]` | The documents and the pictures they use | Nothing about the content. Lists links and pictures that did not come out as written | There is something on that list. The site is complete all the same |

Exit 0 means nothing was found and 2 that the run was refused or its report could not be written; in that last case `site` has already made its directory. `--json` prints the report as JSON.

## How a name is looked for

Words are a name when they are in backticks and shaped like one, or have a trailing `()`, an underscore, `::`, or a capital inside a word that begins small. `GET /path` is a route, and its path is looked for. The file's own name or the end of its path counts as naming the file. Anything else is reported as `prose`: no check was made.

A name is matched whole: `tick` is not found in `ticket`, nor `/api` in `/api/timers`. For `Timer::tick` the last part alone is accepted and reported as `part-in-range`. When the name is not on the cited lines, the command looks for declarations of it and follows each to the closing bracket or the end of the indentation. Cited lines inside give `inside-block`. That is worked out from the text, without a parser: a bracket in a character literal, a block comment or a string over several lines can move the end. So a wrong `inside-block` is possible and so is a wrong `name-elsewhere`, and the report says "seems" of the first.

## Untrusted input

The checkout and the documents are treated as somebody else's.

- **Paths.** Every path from a ledger, a citation or an option that names a place in the checkout is resolved by the kernel from the open root directory with `openat2` and `RESOLVE_BENEATH`. An absolute path, any `..`, and a symbolic link that leads outside are refused; so is an absolute link that points back inside. A directory named with an option may itself be a link that stays inside. A link in a document may use `..` within the documents, and is followed by name through the list of files, in which a symbolic link is never followed. `links`, `citations` and `coverage` count each link, special file and name that is not UTF-8 among the documents as a finding, because it may be a document they did not check, and `site` refuses to build with one there. The files and directories you name on the command line may be anywhere.
- **Files.** Only regular files are read. What a path leads to is looked at before it is opened and again after, and a named pipe is not waited for. Text has to be UTF-8 without a NUL.
- **Limits.** 8 MiB for a source file, 1 MiB for an interface file that `surface` searches, 2 MiB for a document, 32 MiB for a picture, 4 MiB and 256 attributes to an element for an SVG, 512 MiB in all from one tree. In one listing 50,000 entries, 64 levels of directories and 64 MiB of paths. 5,000 documents of 64 MiB together, and 128 MiB for the links and headings in them, each counted as 128 bytes beside its words and address, so about a million at most; `ledger`, `prose` and `diagrams`, which hold one document at a time, allow each document the same 128 MiB. 5,000 citations or ledger references, 5,000 parts, 512 arguments. For `diagrams`, 5,000 different source files named, whose names take 16 MiB in the report, each counted as 128 bytes more and once for every document it is in; and 200 characters of a title and of a revision, with `[cut]` in the text report, and `title_cut` and `revision_cut` in the JSON report, where there was more. For `coverage`, 32 MiB for the names of the parts and of the documents listed for each, each counted as 128 bytes more. `prose` keeps 200 characters of the words it found, and `links` and `citations` 300 of an address, marked in the same way: `phrase_cut`, `link_cut` and `target_cut` in the JSON reports. What is looked for is compared with the whole text. A size is looked at before a file is read, and what was read counts even when it is then refused.
- **Work.** What is asked for many times is done once, and what grows with two numbers from the input is counted. `citations` stops when the source looked at, counted for each look, passes 1 GiB, and `coverage` when the bytes of the documents times the number of parts pass 4 GiB. `surface` searches each file once, 128 MiB in all; it follows 100 components and looks at 1,000 imports of a page, and says under the page when there were more (`components_cut` in the JSON report); it stops when the words and paths put together for all pages pass 512 MiB. `diagrams` looks once whether a named source is there and does not read it. `site` stops at 32 MiB for a page and 1 GiB for the site. A stop is a refusal, with exit status 2. A single file that `surface` or `diagrams` could not read, for its size, for its links and headings or because the total was reached, is listed as `not read` with the reason and does not change the exit status. `links` and `site` list 5,000 places and count the rest; `prose` lists 200 phrases of a file and 5,000 of a run, says under each file where it stopped (`not_listed` in the JSON report) and counts them all; and `coverage` lists 20 documents for a part.
- **Memory.** `links`, `citations`, `coverage` and `site` hold all the documents at once. On 62 MB of documents made to fill it, the most that `links`, `citations` and `coverage` took was 351 MiB (measured on Linux x86-64 on 29 December 2026). `site` took up to 502 MiB. `prose` took 15 MiB for 250 documents that each hold one made-up word of 2 MB, and 17 MiB for 500 with a word of accented letters, where version 0.3.0 took 2.5 and 8.8 GiB with `--json`; the most it was seen to take for many phrases is 170 MiB, in files with names of 3,500 control characters, where 0.3.0 took 2.0 GiB. `coverage --json` took 4.7 GiB in 0.3.0 for such names and is now refused at 45 MiB. Two reports are limited in number and can still be large: `ledger --json` took 1.3 GiB for 5,000 references to the same 40 long lines, and `surface --json` with `--words 1000` took 7.8 GiB for 700 pages that import one file full of words, and 401 MiB without `--words`. `ledger` also lists, without a limit in number, every code span with a colon that it does not take for a reference and every reference whose range is not written as one: a made-up document of 2 MB with 419,000 of them took 742 MiB. `ledger`, `prose` and `diagrams` read one document at a time: a made-up document of 2 MB, with pictures nested 418,000 deep around one long word, was not read and took up to 262 MiB, where version 0.2.0 took 968 MiB. 250 documents each with a title of 2 MB took 22 MiB in `diagrams`, where 0.2.0 took 1.5 GiB, and 2.5 GiB with `--json`. The most that `diagrams --json` was seen to take is 552 MiB, for names of source files made up of control characters just inside their limit.
- **Passed over.** Names that begin with a dot are passed over, and in a checkout the directories `node_modules`, `target`, `dist`, `build`, `coverage`, `vendor` and `__pycache__`.
- **Printing.** In the text reports every character from a file but printable ASCII is written as its code point, `\u{202e}`. The JSON reports are ASCII, with the same characters as `\uXXXX`.
- **Pages.** Each is written event by event from [pulldown-cmark](https://github.com/pulldown-cmark/pulldown-cmark)'s reading. Text, attributes and addresses are escaped each in its own way; raw HTML appears as text and comments are left out. Links go to `http`, `https`, `mailto` and pages of the site; any other becomes plain words and is listed. The policy of every page is `default-src 'none'; style-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'`, and there is no script. Characters that change the direction of text are kept, as the author wrote them.
- **Pictures.** PNG, JPEG, GIF and WebP files are copied if they begin as such files do; nothing else in them is looked at, metadata included. An SVG is copied only when it is well formed, every element is on a list of those that draw, no attribute begins with `on`, and nothing refers outside the file: opened by itself, an SVG is a document in which a script would run. All its style text is judged together, and so is each attribute value: `@media` and `@keyframes` are the only at-rules taken, `url(#id)` the only reference, a function has to be on a list of those that load nothing, and a backslash is refused. A drawing with other text before a bracket in an attribute, such as a label `f(x)`, or with an `@` in one, such as an email address, is therefore held back too.
- **The output.** Pages are written into a new directory named `.NAME.partial-PID` beside the one asked for, which is renamed when all is written, and never over anything. A failed build takes it away, one that could not write a picture among them. A killed one leaves it, under that name.

Not covered: a change to the checkout during a run gives a report on a mixture; hard links are ordinary files; and the parent of `--out` is taken to be yours alone while the site is built.

## Markdown

CommonMark with tables, strikethrough and task lists. A bare address is not made into a link, footnotes and mathematics are not read, and Markdown inside an HTML block is text. A `](src:` that is not part of a link is reported by `citations`, since it is a citation that nobody would check. Heading fragments follow GitHub's rule as it is understood here: letters, the marks that combine with them, decimal digits, hyphens and underscores are kept. It was not compared with GitHub's own output. In the front matter `title`, `question` and `order` are used by `site`, and `title`, `sources` and `verified_commit`, `commit` or `revision` by `diagrams`; it is read as single lines and simple lists, not as full YAML.

## Reuse

`src/cite` reads source references and compares names with lines. It opens no file, prints nothing and depends on no other module here, so that it could become a library of its own. It is not one yet.

## Contrast

The eight pairs of text and background colours in `src/docs.css` were computed on 29 December 2026 with `stratum-uiux contrast`: the lowest is 5.75:1, where success criterion 1.4.3 of WCAG 2.2 asks 4.5:1 of text. The lines between areas are fainter and carry no meaning. No page has been looked at in a browser or with a screen reader.

## Not here

No diagram is drawn, no program that a repository brings is run, no picture is read for its text, and no Git command tells which cited files have changed since a revision. The skill says what to do by hand.

## Check

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --check
```

`tests/corpus` is made up for these tests, and `tests/golden` holds what the command prints and writes for it. After an intended change, run the tests with `UPDATE_GOLDEN=1` and read the difference.
