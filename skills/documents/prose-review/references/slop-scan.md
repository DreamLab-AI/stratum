# slop-scan: an optional phrase search

`slop-scan` reads text files and lists stock phrases, a few sentence shapes and American spellings, with line numbers. It is one of twelve programs in [`prose-sanitiser`](https://crates.io/crates/prose-sanitiser/0.1.7), a separately published Rust package (MIT or Apache-2.0) from the organisation that publishes this repository. **This skill uses this one program and no other.** The rest are outside its scope: do not install, run or suggest them, whatever the request.

Do not install it unasked. The person can run:

```sh
cargo install prose-sanitiser --version 0.1.7 --locked --bin slop-scan
```

Keep `--bin slop-scan`: it limits the installation to this one program. It needs Rust 1.96 or newer, a C compiler, and a connection to crates.io while it builds.

## What it touches

- **Reads** the file or folder you name, and the nearest `.prose-sanitiser.toml` or `prose-sanitiser.toml` in that folder or any folder above it. In a folder it takes `.md`, `.markdown`, `.mdx`, `.txt`, `.text`, `.rst` and `.tex`, up to 32 MiB each, and leaves out folders such as `node_modules`, `build` and `vendor`.
- **Writes** nothing but its report. The report quotes lines of the draft, so treat it as being as private as the draft.
- **Network:** none. The program built from 0.1.7 on Linux imports no function that opens a connection.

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

It skips fenced code, lines that begin with `>`, front matter, and any line that contains `slop-ignore`.

## Reading the answer

- **Use the lines, not the verdict.** The headline (`verdict`, `slop score`, and phrases such as "AI tells") reads like a finding about who wrote the text. It is not one. Leave it out of your report. Two rules are named after an AI model for the same reason; describe the phrase instead.
- **The authors' own figures say so.** On 2,000 texts by people and 2,000 by machines, its vocabulary rule fired on 11.80% of the first and 21.70% of the second, and `the-opener` on 41.10% and 38.00%. They call it "a **style linter with an evidence base**, not a detector" ([README of `prose-sanitiser-slop` at v0.1.7](https://github.com/DreamLab-AI/prose-sanitiser/blob/37d8ea6a08e943597ea16815ef2b46d698fa9fc4/crates/slop/README.md)).
- **Judge each hit in its sentence.** *Unlock* is the right word for a door. "High" is the rule's weight, and not how bad the sentence is.
- **Ignore "See SKILL.md B4"** and the like. They point into a document that is not part of this skill.
- **Silence is not a pass.** It did not report "It is important to note" or "I hope this helps", which are both in the editing guide's list. It knows nothing of facts, structure or sense.

Do not edit until the count reaches zero. Fix what helps the reader and leave the rest.
