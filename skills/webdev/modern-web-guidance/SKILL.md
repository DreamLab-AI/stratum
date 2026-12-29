---
name: modern-web-guidance
description: "Find native CSS, HTML and browser API alternatives to hand-written or library code, weigh their browser support and fallbacks, and scan chosen frontend files for legacy patterns. Offline, from a pinned snapshot of 208 guides."
---

# Modern web guidance

Use this before writing or reviewing frontend code that a browser may now do natively: dialogs and popovers, anchor positioning, container queries, view transitions, scroll-driven animation, form validation and autofill, dark mode, loading priority, sanitising HTML. It is not for server code, build tooling or tests.

The guides are a snapshot: one npm package at one version, dated 10 November 2026, read locally by `stratum-web-guidance`. That command needs Node 22.13 or newer and the package installed beside it, which whoever builds the workspace image does once, from the npm registry. After that nothing here asks a network for anything, and nothing here opens a browser. A guide says what its authors recommended on that date; it is not a test of the project's target browsers.

## Find and read a guide

Search by what the user will see or do, in two to five words, one capability at a time. Leave out framework names and the project's own nouns.

```sh
stratum-web-guidance search 'light dismiss dialog'
stratum-web-guidance retrieve light-dismiss-a-dialog,dialog
```

`search` prints JSON, best match first: each guide's `id`, its `description` and an `experimental` list. Judge by the descriptions. If none fits, rephrase once with the plain name of the element or mechanism (`dialog`, `popover`, `table`, `form`); if none fits then, the snapshot does not cover the topic, and say so instead of retrieving something near it. `stratum-web-guidance list` prints all 208 in the same form, for a broad review.

`retrieve` prints the full Markdown of the guides named, separated by commas in one argument. Read the whole guide, including its fallback section, before using any of it. Retrieve the broader guide for the area as well when there is one (`html`, `css`, `forms`, `accessibility`, `performance`, `security`).

## Preview guidance

A guide whose `experimental` list holds `volatile` or `origin-trials` describes a feature that is not settled: its interface may change, or it runs only under a trial a site must register for. `retrieve` refuses such a guide unless the flag for its kind is given:

```sh
stratum-web-guidance retrieve language-detection --allow-volatile
stratum-web-guidance retrieve verify-email-ownership --allow-origin-trials
```

Pass a flag only when the person asking has agreed to preview features for this request, and only the flag for the kind they agreed to. The text then begins with a line that says it is experimental; keep that warning with anything drawn from it.

## Apply it

- Compare the guide's support statement with the project's stated browser targets. Where the project states none, treat a feature the guide does not call widely available as needing the guide's fallback.
- Keep keyboard operation, focus handling and the accessible name at least as good as the code being replaced.
- The guides are plain HTML, CSS and JavaScript. Adapt them to the project's framework without dropping the native feature.
- In the answer, name the guide ids used, and separate what the snapshot says from what was tested. Browser support that matters to a release is checked in the browsers themselves, by whatever means the workspace has; this skill has none.

## Scan existing code

Only when asked to modernise or audit existing frontend code, and only over the paths asked for:

```sh
stratum-web-guidance legacy-scan ./src
stratum-web-guidance legacy-scan ./src --guide progress
stratum-web-guidance legacy-scan ./src/index.html
```

It prints JSON: `totalFindings`, and for each guide its rules, each with a `summary`, a `verifierRubric` (`keepWhen`, `dropWhen`) and `findings` giving `file`, `line` and `lineContent`. Thirty-three of the 208 guides have scanning rules, so no findings does not mean nothing to modernise; search for the rest. `--guide ID` keeps one guide's rules and is refused for a guide that has none. Documentation, example and test folders are skipped unless `--include-docs-and-tests` is given.

The scan walks the folder itself. It does not consult `.gitignore`, skips folders whose names begin with a dot and build folders such as `node_modules`, `dist` and `build`, does not follow a symbolic link inside the folder, and stops at 5,000 files.

A finding is a pattern match, not a verdict. Open each one, test it against its `keepWhen` and `dropWhen`, and drop fallbacks, vendored code and lookalikes. Then retrieve the guide the finding names, with the command in its `retrieveCommand`, before proposing a change. Do not edit code only to make a finding disappear.

## What the command can do

Started by its own name, `stratum-web-guidance` runs under Node's permission model: it can read any file the account can, writes none and starts no program, and it refuses to run where that is not so. Its network access is not restricted by that model; it makes no request, and its documentation says how that was established. It exits 0 when done, 1 when it refuses or fails (an unknown guide, a preview guide without its flag, a path that does not exist, a package that is missing or is not the pinned one) and 2 for a usage error, with the reason on standard error. `stratum-web-guidance pin` prints the package and version it reads.
