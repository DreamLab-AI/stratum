# What to check, and what each check leaves open

Choose from this list when the work is agreed. A check that does not apply is struck out then, with the reason, and not later.

| Check | Done by | It shows | It does not show |
|---|---|---|---|
| Ledger | `stratum-explainer ledger`, then a reader | Every range exists, and prints its lines under the line number of the row | That the lines support the claim |
| Citations | `stratum-explainer citations`, then a reader | Every cited file and range exists; where a citation names code, whether that name is on those lines | What the code does; anything about a citation in ordinary words |
| Links | `stratum-explainer links` | Each local link, picture and heading fragment leads somewhere | That an outside address answers: none is opened. A link written as raw HTML is not seen |
| Wording | `stratum-explainer prose`, then a reader | Phrases from a fixed list | That the text is clear |
| Coverage | `stratum-explainer coverage` | Which directories, routes, services and numbered records no document names | That a named part is explained |
| Diagrams | A reader with the code open | Each arrow and box is true, and the picture is legible | |
| Cold reading | Somebody who has not seen the product | Whether a newcomer can say what it is, what they would use it for and what to do first | |
| Commands | You, in a clean checkout | The commands in the text run and print what the text says | |
| Rendered pages | A person or a browser tool | Layout, contrast, keyboard use, small screens | |

## Fit the proof to the claim

For each claim that matters, ask what would show it, and use that kind of proof and no weaker one.

| The claim is about | Look for | Not enough |
|---|---|---|
| What the code does | The lines that run, read | The name on the cited lines, a comment |
| What a person sees | The screen in the running product | The words in its source |
| What is kept | The state read again after a restart | A message that says "saved" |
| How it behaves when deployed | An observation there, with the revision it runs | A test against a stand-in |

Include the paths that fail. For each task you describe, find what happens when the input is refused, when the service behind it does not answer and when the person has no right to it, and check those as you check the path that works. When proof is missing or two proofs disagree, write that in the notes and narrow the claim. Do not narrow the list of what was asked for.

## Reading the citations report

| Word | Meaning | What to do |
|---|---|---|
| `name-in-range` | The cited lines hold the name | Read them against the sentence |
| `part-in-range` | They hold only the last part of a name such as `Timer::tick` | Check that it is that one |
| `inside-block` | They seem to be inside the block declared under the name. Its extent is worked out from brackets or indentation and can be wrong | Check the extent |
| `file` | The words are the file's own name | Consider a range |
| `prose` | There is no name to look for | Read them first: no program has |
| `name-elsewhere` | The name is in the file and not on those lines | Mend the range |
| `name-absent` | The name is not in the file | Mend the path, or the claim |
| `bad-range` | The file is shorter | Mend the range |
| `bad-reference` | The path cannot be followed inside the checkout, or the link is not written as one | Mend the link |

A name in code is recognised when it is in backticks, or has a shape prose does not have: `tick()`, `whole_minutes`, `Timer::tick`, `wholeMinutes`. A route is written `GET /api/timers`, and its path is looked for. Put a single capitalised name in backticks, or it is read as prose.

Three things a reader finds that the program cannot:

- **A citation of a comment.** A comment says what somebody meant. Cite the line that runs.
- **A default.** Read the code that chooses the value, not the label on the screen.
- **A value nobody writes.** A type that allows a state does not show that the product ever reaches it. Find the code that sets it.

## The ledger

A Markdown file with one row for each claim. Any code span of the form `path:3`, `path:3-5` or `path:3-5,9` is read as a reference.

```markdown
| Claim | Source |
|---|---|
| The timer rounds minutes down | `src/timer.rs:2-4` |
```

A span with another form after the colon is a fault when what stands before it looks like a path, and is listed as passed over when it does not. When a row contradicts the project's own documents, tell the project; do not settle it silently in your text.

## Coverage

Name the places where this repository keeps its parts:

```sh
stratum-explainer coverage --docs example/docs --repo example/repo \
  --dirs . --routes app/page.tsx --omit app --omit docs
```

```text
mentioned directory app in index.md
omitted   directory docs
mentioned directory src in guide/minutes.md
3 parts: 2 mentioned, 1 omitted, 0 missing, in 2 documents. A mention is the name written anywhere in a document. It does not show that the part is explained.
```

`--dirs` takes a directory whose own directories are the parts, `--routes` a file with calls such as `app.get('/timers', ...)`, `--compose` a Compose file, and `--records` a directory of files named like `ADR-021-name.md`. Each can be repeated. `--omit` names a part you leave out on purpose, and the report keeps saying so.

## Wording

The list is for finding text about the author's work, not for grading prose. A product can own a listed word. Put its phrase, two words or more, on a line of a file and pass it with `--allow FILE`: with `audit receipt` allowed, `receipt` alone is still found. Leave a phrase that is right where it is, and say that you did.

## When a check keeps failing

Change something before each new try, and note what you changed. After three tries at one check, stop: the bar may be wrong, or the product may not do what the text says, and either is worth knowing. Write down the check, what was tried and what you saw, and ask one question that a named person can answer. Then go on with the parts that do not depend on it. A fault in the product goes to its owner and is not explained away in the text.
