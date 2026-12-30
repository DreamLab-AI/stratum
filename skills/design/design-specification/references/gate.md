# The gate

What is measured or read before an option is shown to anyone, and again on what was built. It is narrower than an audit: it takes the specification's tokens one kind at a time and asks what each must satisfy. [`design-audit`](../../design-audit/SKILL.md) audits the finished interface, and [its list of criteria](../../design-audit/references/criteria.md) quotes each criterion named here at greater length.

The criteria are those of Web Content Accessibility Guidelines (WCAG) 2.2, W3C Recommendation of 12 December 2024, by number, name and level. Quotations are from that text as fetched on 29 December 2026. A row of the table is this skill's reading of where a criterion bears on a specification; it is not a substitute for the criterion.

Use the level the project works to. Where it has stated none, report Level A and AA rows as failures against the criterion and its level, report AAA rows as notes, and let the owner decide.

## By kind of token

| In the specification | Criterion | What to do |
|---|---|---|
| A text colour and each surface it may sit on, in each theme | 1.4.3 Contrast (Minimum), AA: "a contrast ratio of at least 4.5:1" | Measure every pair. [The pairs](#the-pairs) |
| The edge of an input, an icon that carries meaning, a focus indicator, against what is beside each | 1.4.11 Non-text Contrast, AA: "a contrast ratio of at least 3:1 against adjacent color(s)" | Measure every pair, and read the third column of the output |
| Colours for states: error, success, warning, selected, visited | 1.4.1 Use of Color, A: "Color is not used as the only visual means of conveying information" | Each state role has a second cue written into its description: words, an icon, an underline, a shape |
| A focus indicator | 2.4.7 Focus Visible, AA: "the keyboard focus indicator is visible" | The specification defines one, as tokens. If it defines none, that is the first open point |
| The same, where the level worked to is AAA | 2.4.13 Focus Appearance, AAA | Read the criterion; it sets an area and a contrast between focused and unfocused states |
| Fixed headers, footers and banners | 2.4.11 Focus Not Obscured (Minimum), AA: "the component is not entirely hidden due to author-created content" | Needs a rendering. Without one, not checked |
| The smallest size of a control | 2.5.8 Target Size (Minimum), AA: "at least 24 by 24 CSS pixels" | Read the size token against the figure, and the criterion's exceptions |
| The same, where the level worked to is AAA | 2.5.5 Target Size (Enhanced), AAA: "at least 44 by 44 CSS pixels" | As above |
| Font sizes | 1.4.4 Resize Text, AA: "text can be resized without assistive technology up to 200 percent" | This guide's reading, not the criterion's requirement: size tokens for text are in `rem`, not `px`, so that they follow the reader's own setting. [`typography`](../../typography/SKILL.md) has the rest |
| Line height and the spacing of letters, words and paragraphs | 1.4.12 Text Spacing, AA | No component depends on a fixed height for a line of text. Needs a rendering to confirm |
| Breakpoints and fixed widths | 1.4.10 Reflow, AA: "at a width equivalent to 320 CSS pixels" | No token sets a minimum width wider than that for content that scrolls vertically. Needs a rendering to confirm |
| Durations and easings | 2.3.3 Animation from Interactions, AAA: "Motion animation triggered by interaction can be disabled" | The specification says what each motion token becomes when the reader asks for less |
| Anything that starts by itself, moves for more than five seconds and sits beside other content | 2.2.2 Pause, Stop, Hide, A | The specification gives the control that stops it, or has no such motion |
| The same role on different screens | 3.2.4 Consistent Identification, AA: "Components that have the same functionality within a set of web pages are identified consistently." | One role, one look. A second look for the same function is an open point |

The figure of 44 by 44 pixels is often given as a general minimum. In WCAG 2.2 it is the Level AAA criterion, and the Level AA criterion gives 24 by 24 CSS pixels with exceptions. Platform guidance has its own figures; [`design-audit`](../../design-audit/references/criteria.md#platform-guidance) quotes two. State which figure a size token answers to.

## The pairs

A specification's colours are checked as pairs, and the pairs come from its roles: each text role on each surface it may sit on, each border and icon role beside each surface, the text of each filled control on its fill, and the focus indicator beside everything it can touch. Write them one to a line, foreground then background then the names of the two roles, per theme, and keep the file beside the tokens.

```sh
stratum-uiux contrast < pairs.txt
```

The command is that of [`ui-ux-reference`](../../ui-ux-reference/SKILL.md), from version 0.4.0, and it reads the pairs from standard input. Where it is not installed, [`design-audit`](../../design-audit/references/source-checks.md#contrast) carries a script that prints the same columns. Say in the record which computed the pairs.

From version 0.5.0 the command also takes the pairs by name from the token file, so that no colour is copied by hand. Each line of the list is two role names in curly braces and, if wanted, a label:

```sh
stratum-uiux tokens brand.tokens.json --pairs brand.pairs.txt | stratum-uiux contrast
```

[`examples/brand.pairs.txt`](../examples/brand.pairs.txt) is the list for the example. The list is still yours to write: the format does not say which colour sits on which, and the command does not guess. A role with no opaque colour comes out as `unchecked` and not as a pass.

- It prints a ratio and three verdicts for each pair, against 4.5:1, 3:1 for large text and 3:1 for what is not text. Read the column that fits the role. A border at 3.67 to 1 fails as text and passes as a border, and a border is all it is for.
- It reads hexadecimal colours. A token given in another colour space needs its `hex` fallback filled in, and that fallback is then what was measured.
- It cannot see transparency over an unknown background, a gradient, an image or what a browser finally paints. List such pairs as not computed.
- Resolve every alias before writing a pair. The pair is two values; the label is two role names.

## An example

The first draft of [`examples/brand.tokens.json`](../examples/brand.tokens.json) drew the focus indicator in the brand colour. Its eleven pairs, measured on 29 December 2026 with `stratum-uiux` 0.4.0:

```text
ratio	text	large	non-text	fg	bg	label
16.51	pass	pass	pass	#14202b	#ffffff	text.default on surface.page
15.37	pass	pass	pass	#14202b	#f5f7f8	text.default on surface.raised
7.40	pass	pass	pass	#4a5763	#ffffff	text.muted on surface.page
6.89	pass	pass	pass	#4a5763	#f5f7f8	text.muted on surface.raised
6.53	pass	pass	pass	#b3261e	#ffffff	text.error on surface.page
6.08	pass	pass	pass	#b3261e	#f5f7f8	text.error on surface.raised
7.43	pass	pass	pass	#ffffff	#0b5c7a	action.primary-text on action.primary-background
3.67	FAIL	pass	pass	#7a8793	#ffffff	border.control beside surface.page
3.41	FAIL	pass	pass	#7a8793	#f5f7f8	border.control beside surface.raised
7.43	pass	pass	pass	#0b5c7a	#ffffff	focus.ring beside surface.page
1.00	FAIL	FAIL	FAIL	#0b5c7a	#0b5c7a	focus.ring beside action.primary-background
```

The two border lines fail only in the column for text, which a border is not. The last line is a real failure: on the primary button the indicator would have been the colour of the button. The draft was not shown. The file as published draws the indicator in the darkest ink outside a gap in the page colour, so that the indicator is always seen against the gap, and the gap against the control. These are three of the twelve pairs that the list above names:

```text
ratio	text	large	non-text	fg	bg	label
16.51	pass	pass	pass	#14202b	#ffffff	focus.ring beside focus.gap
7.43	pass	pass	pass	#ffffff	#0b5c7a	focus.gap beside action.primary-background
15.37	pass	pass	pass	#14202b	#f5f7f8	focus.ring beside surface.raised
```

That is a decision, and its entry in [the record](decisions.md#the-record) holds both outputs. It was measured from values. Nobody has seen it drawn.

## Components the specification adds

A token file says nothing about how a control behaves. Where the work adds a component:

1. **Use the element HTML already has** for it, where there is one. The skill `modern-web-guidance` in the module `webdev` finds what browsers now do natively, where that module is installed.
2. **Otherwise follow the pattern for it in the ARIA Authoring Practices Guide,** and read that guide's first principle before using any role: "A role is a promise". A role says to assistive technology that the keyboard behaviour expected of it has been built. The guide's pattern for a modal dialog shows the kind of thing a pattern settles: "When a dialog opens, focus moves to an element inside the dialog." and "Escape: Closes the dialog."
3. **Write the behaviour into the specification** beside the component's tokens: which keys do what, where focus goes when it opens and closes, what its accessible name is. These bear on 2.1.1 Keyboard, 2.1.2 No Keyboard Trap and 4.1.2 Name, Role, Value, all Level A.
4. **Say that it was not tried with assistive technology,** unless it was. The guide itself says: "Testing assistive technology interoperability is essential before using code from this guide in production."

## Without a rendered interface

The pairs, the sizes and what the specification says about focus, motion and states can all be read from files. Whether focus is hidden behind a header, whether text survives enlargement and spacing, and whether the layout holds at a narrow width cannot. List each such row as *not checked: no rendered interface*, as [`design-audit`](../../design-audit/SKILL.md) does. Do not start a browser that has no sandbox, and do not install one, to shorten that list.

## What the gate does not say

- That anything conforms to WCAG. It reports what was measured against which criterion, what failed and what was not checked.
- Anything about media, captions, time limits, forms, language or the many criteria that no token bears on.
- Anything about people. Nothing here tests with assistive technology or with anyone who uses it.
