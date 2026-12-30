---
name: design-audit
description: "Audit an existing interface for defects that stop or slow the people using it: contrast, focus and keyboard operation, target size, zoom and reflow, motion, labels and errors, and inconsistent styling. Finds leads in source with commands, measures colour contrast, cites WCAG 2.2 by criterion, and reports what was not checked. Also critiques whether a design holds together, in words and with evidence, never as a score. Not for choosing a visual direction or generating a design."
license: "AGPL-3.0-only (see NOTICE)"
---
# Design audit

An audit answers one question: what in this interface stops someone from doing the task, or makes it harder, and what is the smallest change that removes it. It produces a list of findings, each with its evidence and the check that would show it fixed, and a list of what was not looked at.

It is not a redesign and not a conformance evaluation. It proposes changes to presentation: colour, type, spacing, layout, states, focus, motion, labels. It does not change what the product does.

## Before starting

Write these down; they head the report.

1. **The task.** One or two things a person comes to do ("book a berth", "find last month's invoice"). An audit of "the design" with no task has no way to rank a finding.
2. **The scope.** Which screens, which states (loading, empty, error, disabled as well as the filled-in default), which widths and which themes.
3. **The target.** The standard and level the project works to, if any. If nobody has said, write "none stated" and cite criteria with their level so the reader can decide.
4. **The evidence available.** Source only; source and built CSS; or a rendered interface with a browser you can drive. This decides which of the passes below you can run. Do not pretend to a kind of evidence you do not have.
5. **The project's own rules.** Design tokens, a component library, a written style guide. Where they exist, a finding about consistency is measured against them and not against taste.

## The passes

Run them in order. Each one that you cannot run goes into the report under **NOT CHECKED**, with the reason.

### 1. Source sweep

Run [the checks on the source](references/source-checks.md). They need `grep` and the ordinary text tools (`sort`, `uniq`, `comm`, `tr`, `xargs`), and no browser. Each prints leads; open each one and decide. Keep the count of hits for every check, zero included.

### 2. Contrast

From the colour inventory and the components in scope, write the pairs that meet (text on its background, a border or icon on what is beside it, a focus ring on both sides of it), per theme, and compute them: with `stratum-uiux contrast` where that command is installed (version 0.4.0 or later), and otherwise with `awk` and the script beside this guide, which prints the same columns. [Contrast](references/source-checks.md#contrast) has both commands and how to tell which you have. Say in the report which one computed the pairs. Report failures against 1.4.3 and 1.4.11 with the ratio, and report every pair you could not compute.

### 3. States and consistency, by reading

For each component in scope, read its styles and markup and list which states exist: hover, focus, active, disabled, loading, empty, error, selected. A missing state on the task's path is a finding. Then compare like with like across screens: the same control with two looks, the same action in two places, the same error shown two ways (3.2.4 where it applies). Compare values with the project's tokens.

What is found here is evidence of the kind **read**.

### 4. The journey (needs a rendered interface)

With a browser you can drive, do the task from its first screen to its end **using the keyboard only**, then once more with a pointer at the narrowest width in scope. At each step note:

- whether focus is visible, where it goes next, and whether anything covers it;
- what happens on Enter, Space, Escape and the arrow keys where a component implies them;
- for a dialog or menu: that focus moves into it, cannot leave it while it is open, and returns to the control that opened it;
- the loading, empty and error state of each step: force an error and read its message.

### 5. Layout under stress (needs a rendered interface)

- Width of 320 CSS pixels: no loss of content and no sideways scrolling of the page (1.4.10).
- Browser zoom to 200 per cent (1.4.4), and the text spacing of 1.4.12 applied with a user style.
- Pointer targets on the task's path measured in CSS pixels (2.5.8; the platform's own figure for a native application).
- The system's reduced-motion setting on: what still moves (2.3.3, 2.2.2).
- Each theme in scope, and the system's high-contrast or forced-colours mode if the project supports one.
- The longest realistic content: a long name, a long translated label, a large number.

### Without a rendered interface

Passes 4 and 5 cannot be done from source, and nothing in passes 1 to 3 stands in for them. List every item of both under **NOT CHECKED** as "not checked: no rendered interface". Do not start a browser that has no sandbox, and do not install one, to avoid that list. A source-only audit is still worth having; it is not a complete one, and its summary says so.

## Writing it up

[Findings and the report](references/report.md) has the seven parts of a finding, the four kinds of evidence, the three levels of severity and the report's layout. [What a finding may cite](references/criteria.md) has the criteria, quoted and dated. Two rules matter most:

- **Never claim conformance.** The audit reports failures found and what was not checked. It does not say a page meets, passes or conforms to a standard.
- **Say which findings are judgement.** A preference stated as a rule, or a number with no source, weakens every other finding in the report.

## If asked whether it is any good

That is not an audit, and the answer is judgement. [A critique](references/critique.md) has five questions (use, order, direction, finish, character), an answer in one word with its evidence for each, and the order in which to mend what is weak. It is written up apart from the audit's report and gives no score. Run the audit first: what stops people comes before what looks unfinished.

## If asked to fix as well

Change presentation only, in order of severity. After each change run that finding's own check and record the result with the same kind of evidence as the finding had. If a fix needs different behaviour, content or data, stop and hand that finding to whoever owns it.

## Limits

- The source checks are patterns. They miss what is written another way and they flag what is harmless.
- The contrast calculation, by the command or by the script, reads two hexadecimal colours. It cannot see transparency, gradients, images or what a browser finally paints.
- The criteria listed are a selection of WCAG 2.2, read on 29 December 2026. Media, captions, timing and several other areas are not covered here.
- Nothing in this skill tests with assistive technology or with people. Both find what no audit does.
