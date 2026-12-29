---
name: typography
description: "Review and correct type in web interfaces and documents: quotation marks, apostrophes, dashes and spaces by their Unicode characters; font loading and fallback metrics, sizes, line length, line spacing, wrapping, hyphenation and numerals by the CSS that controls them; and the WCAG 2.2 criteria a finding may cite. Finds leads in source with commands and says which rules are a standard and which are convention. Not for choosing typefaces or a visual direction."
license: "AGPL-3.0-only (see NOTICE)"
---
# Typography

A statement about type rests on one of four things, and this skill keeps them apart:

| Basis | What it settles | Read here from |
|---|---|---|
| **A character standard** | Which character a mark is, and how lines may break around it | The Unicode Standard 18.0.0 and its Annex #14 |
| **A specification** | What a style rule asks a browser to do. A mechanism, never a requirement on the author | W3C CSS modules, each with its status and date; the OpenType feature registry |
| **An accessibility requirement** | What the reader must be able to do with the text | WCAG 2.2, by criterion and level |
| **A convention** | What a publisher's house style prefers, where no standard decides | Published style guides, named each time |

Anything else is **judgement**, and is written with that word. A review that presents a convention as a rule, or a number with no source as a requirement, cannot be checked by the person who receives it.

## Before starting

Write these down; they head the review.

1. **The text and its languages.** Which pages or components, and the language of each (`lang` in the markup). Quotation marks, hyphenation and the spaces around punctuation depend on the language.
2. **The house style.** The project's own style guide if it has one, or the published one it follows. Where it has none, say "none stated": the conventions in [what a finding may cite](references/requirements.md) are then suggestions.
3. **Where the words come from.** Written in source, held in a content system, typed by users, or produced at run time. A correction to the source does nothing for the other three.
4. **The fonts.** Which families are loaded, from where, under what licence, and what the fallback stack is. A font file is somebody's licensed work: do not add or swap one without the project's say.
5. **The evidence available.** Source only, or a rendering you can drive. This decides which passes below can be run.

## The passes

Each pass that cannot be run goes into the review under **NOT CHECKED**, with the reason.

### 1. Characters

Read the visible text against [characters](references/characters.md): apostrophes and quotation marks, hyphens and dashes, the ellipsis, the minus and multiplication signs, primes, and the spaces that must not break. The first five [checks on the source](references/source-checks.md) find leads; each lead is read before it is reported, because the same keystrokes are correct in code, in data and in a quotation of somebody else's text.

### 2. Style sheet sweep

Run the remaining [checks on the source](references/source-checks.md): font faces without a display policy or fallback metrics, fixed sizes, blocked text inflation, justification without hyphenation, tracking, and low-level feature settings. They need `grep`, `awk` and `xargs`, and no browser. Keep the count of every check, zero included.

### 3. The style sheet, by reading

Read the rules that set body text, headings, tables of figures and form controls against [the CSS that controls type](references/css.md): how a web font arrives and what stands in for it, what unit sizes are in, how long a line may grow, how lines are spaced, wrapped and hyphenated, and which numerals a table gets. What is found here is evidence of the kind **read**.

### 4. Rendered (needs a browser you can drive)

- Each web font blocked, so that the fallback is what is seen: the text still fits, and nothing overlaps or is cut.
- The page with the font arriving late: how far the text moves when it swaps.
- Zoom to 200 per cent, and a width of 320 CSS pixels (WCAG 2.2, 1.4.4 and 1.4.10).
- The text spacing of 1.4.12 applied with a user style: nothing clipped or overlapping.
- The longest realistic content in each narrow place: a long word, a long name, a translated label, a large number.
- Columns of figures: digits line up; headings and short lines: where they break.

Without a rendering, list every item above as "not checked: no rendered interface". Do not start a browser that has no sandbox, and do not install one, to shorten that list.

## Writing a finding

Use the finding and report of [`design-audit`](../design-audit/references/report.md) where that skill is present: where, what was seen, evidence, effect, basis, change, check. The **basis** of a typographic finding is one of:

- a WCAG criterion, with its level and the date of the Recommendation;
- a character standard ("U+0027 where Unicode prefers U+2019 for an apostrophe");
- **convention**, with the style guide that states it;
- **judgement**, with the reason in terms of the reader's task.

A CSS specification is never the basis of a failure. It says what `hyphens: auto` does; it does not say a page must use it.

Never report that text "meets" or "conforms to" WCAG. Report failures found and what was not checked.

## Correcting

- Change characters only in prose a person reads. Leave code, identifiers, attribute values, URLs, data files, command lines and anything inside `code`, `pre`, `kbd` or `samp` as they are.
- Do not alter the words or marks inside a quotation of somebody else's text beyond what the house style allows, and never in a legal text or a citation.
- If a build step or a content system already converts punctuation, fix its configuration, not each string.
- Type literal characters in UTF-8 source. Use a named reference only for a character that cannot be seen in the editor, such as a no-break space ([characters](references/characters.md#writing-them-in-html)).
- After each change, run that finding's check again and record the result with the same kind of evidence.

## Limits

- The checks are patterns: they miss what is written another way and flag what is harmless.
- The CSS modules cited are drafts at different stages, read on 29 December 2026. What each browser does was not tested for this skill; every statement about browser behaviour here is read from a specification, not observed.
- The conventions come from four English-language guides, two British and two American. Other languages have their own, and this skill does not state them.
- No type scale, font pairing or "ideal" size is given as a rule, because no primary source for one was read. [`ui-ux-reference`](../ui-ux-reference/SKILL.md) holds a looked-up catalogue of pairings, as suggestions.
- Nothing here was tested with readers.
