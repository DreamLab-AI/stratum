# slop-scan: an optional phrase search

`slop-scan` reads text files and lists stock phrases, a few sentence shapes and American spellings, with line numbers. It is one of twelve programs in [`prose-sanitiser`](https://crates.io/crates/prose-sanitiser/0.1.8), a separately published Rust package from the organisation that publishes this repository. Its own work is under MIT or Apache-2.0, at your choice, and the parts it takes from other projects stay under theirs, so the package as a whole is `(MIT OR Apache-2.0) AND MIT`. **This skill uses this one program and no other.** The rest are outside its scope: do not install, run or suggest them, whatever the request.

Do not install it unasked. The person can run:

```sh
cargo install prose-sanitiser --version 0.1.8 --locked --bin slop-scan
```

Keep `--bin slop-scan`: it limits the installation to this one program. It needs Rust 1.96 or newer, a C compiler, and a connection to crates.io while it builds.

## What it touches

- **Reads** the file or folder you name, and the nearest `.prose-sanitiser.toml` or `prose-sanitiser.toml` in that folder or any folder above it. In a folder it takes `.md`, `.markdown`, `.mdx`, `.txt`, `.text`, `.rst` and `.tex`, up to 32 MiB each, and leaves out folders such as `node_modules`, `build` and `vendor`.
- **Writes** nothing but its report. The report quotes lines of the draft, so treat it as being as private as the draft.
- **Network:** none. The program built from 0.1.8 on Linux imports no function that opens a connection.

## Use

```sh
slop-scan draft.md --disable the-opener
slop-scan draft.md --disable the-opener --format json
slop-scan chapters --severity high
```

`--disable the-opener` turns off a rule that reports every line starting with "The" and a small letter. It is house taste, and it is noisy.

| Status | Meaning | Seen with |
|---|---|---|
| 0 | Nothing found | A clean file. **Also** a folder with no text files, and a `.docx`, which it cannot read as text |
| 1 | Something found | A draft with a stock phrase |
| 2 | Could not do the work, or not all of it | A missing file, an unknown option, a broken settings file, one unreadable file in a folder, a named pipe |

So look at `files scanned` as well as the status, and turn a word-processor file into plain text first. With status 2 the report can still say "Clean": the scan was incomplete, and the reason is on standard error. A settings file in the draft's folder or any folder above it can switch rules off, and the report does not say so.

It skips fenced code, lines that begin with `>`, front matter, and any line that contains `slop-ignore`. A line that only *starts* with inline code in three backticks counts as the start of fenced code, and then everything down to the next such line, or to the end of the draft, is skipped without a word, spelling included. If the draft has such a line, change it in a copy and scan that.

## Reading the answer

- **Use the lines, not the verdict.** The headline (`verdict`, `slop score`, and phrases such as "AI tells") reads like a finding about who wrote the text. It is not one. Leave it out of your report. Two rules are named after an AI model for the same reason; describe the phrase instead.
- **The authors' own figures say so.** On 2,000 texts by people and 2,000 by machines, its vocabulary rule fired on 11.80% of the first and 21.70% of the second, and `the-opener` on 41.10% and 38.00%. That was measured on 3 September 2026 with the rules of that day, and the vocabulary rule has changed since. They call it "a **style linter with an evidence base**, not a detector" ([README of `prose-sanitiser-slop` at v0.1.8](https://github.com/DreamLab-AI/prose-sanitiser/blob/09daddd1daeb3edc50707a8589f3dd65c47d6c3f/crates/slop/README.md)).
- **Judge each hit in its sentence.** *Unlock* is the right word for a door. "High" is the rule's weight, and not how bad the sentence is.
- **"Sense-dependent spelling" is a guess at the grammar.** It rightly reports *All he does is practice*, where UK English wants *practise*, and wrongly reports *The work they do is practice for the exam*. Decide whether the word is a noun or a verb yourself.
- **Ignore "See SKILL.md B4"** and the like. They point into a document that is not part of this skill.
- **Silence is not a pass.** It did not report "It is important to note" or "I hope this helps", which are both in the editing guide's list. It knows nothing of facts, structure or sense.

Do not edit until the count reaches zero. Fix what helps the reader and leave the rest.
