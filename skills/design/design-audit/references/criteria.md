# What a finding may cite

A finding that says an interface fails a standard names the standard, the criterion and the date of the text. This page lists the criteria this audit most often meets, with the words that carry a number quoted from the source. Everything here was read on 29 December 2026 from the pages named. If the audit matters after that, open the page again: a standard is revised and a platform's guidance changes without notice.

Three rules for citing:

1. Cite a criterion only for what it says. "Contrast" in WCAG is a ratio between two colours, not an opinion that text is faint.
2. Give the level. Level AAA criteria are listed here because they give useful numbers; a project that targets Level AA has not failed by missing them. Say which level the project targets, and if nobody has said, say that.
3. A finding with no criterion is still a finding. Mark it **judgement** and give the reason in terms of the task ([report](report.md)).

## WCAG 2.2

Web Content Accessibility Guidelines (WCAG) 2.2, W3C Recommendation of 12 December 2024, <https://www.w3.org/TR/2024/REC-WCAG22-20241212/>. Quotations are from that text; the rest of each row is this guide's summary and is not a substitute for the criterion.

### Seeing

| Criterion | Level | What it asks | How this audit checks it |
|---|---|---|---|
| 1.1.1 Non-text Content | A | A text alternative for images and controls that are not text | Source sweep for images without `alt`; names of icon controls, rendered |
| 1.4.1 Use of Color | A | "Color is not used as the only visual means of conveying information, indicating an action, prompting a response, or distinguishing a visual element." | Read the states (error, selected, required, link in text); rendered |
| 1.4.3 Contrast (Minimum) | AA | Text "has a contrast ratio of at least 4.5:1"; large-scale text "at least 3:1". No requirement for inactive components, decoration or logotypes | Measured, from colour values |
| 1.4.11 Non-text Contrast | AA | "a contrast ratio of at least 3:1 against adjacent color(s)" for what identifies a component and its states, and for the parts of a graphic needed to understand it. For components the Recommendation adds: "except for inactive components or where the appearance of the component is determined by the user agent and not modified by the author" | Measured, for borders, icons and focus rings whose colours are known |
| 1.4.4 Resize Text | AA | "text can be resized without assistive technology up to 200 percent without loss of content or functionality" | Source sweep for blocked zoom; rendered |
| 1.4.10 Reflow | AA | No loss and no scrolling in two directions "at a width equivalent to 320 CSS pixels" for content that scrolls vertically, "Except for parts of the content which require two-dimensional layout for usage or meaning." Its note gives as examples "images required for understanding (such as maps and diagrams), video, games, presentations, data tables (not individual cells), and interfaces where it is necessary to keep toolbars in view while manipulating content" | Rendered |
| 1.4.12 Text Spacing | AA | No loss when the reader sets "Line height (line spacing) to at least 1.5 times the font size", paragraph spacing to 2 times, "Letter spacing (tracking) to at least 0.12 times the font size" and "Word spacing to at least 0.16 times the font size" | Rendered |
| 1.3.4 Orientation | AA | Not locked to portrait or landscape unless that is essential | Rendered |

Large-scale text is defined as "with at least 18 point or 14 point bold or font size that would yield equivalent size for Chinese, Japanese and Korean (CJK) fonts". The definition's own note puts those at roughly 1.5 em and 1.2 em of a default body size, and tells authors to check the fonts in use.

### Operating

| Criterion | Level | What it asks | How this audit checks it |
|---|---|---|---|
| 2.1.1 Keyboard | A | Everything works from a keyboard | Source sweep for click handlers on elements that take no focus; the journey, rendered |
| 2.1.2 No Keyboard Trap | A | Focus that can enter a component by keyboard can leave it by keyboard | The journey, rendered |
| 2.4.3 Focus Order | A | Focus moves in an order that keeps meaning and operation | Source sweep for positive `tabindex`; rendered |
| 2.4.7 Focus Visible | AA | "Any keyboard operable user interface has a mode of operation where the keyboard focus indicator is visible." | Source sweep for removed outlines; rendered |
| 2.4.11 Focus Not Obscured (Minimum) | AA | "When a user interface component receives keyboard focus, the component is not entirely hidden due to author-created content." New in 2.2 | Source sweep for fixed and sticky elements; rendered |
| 2.4.13 Focus Appearance | AAA | A focus indicator at least as large as "a 2 CSS pixel thick perimeter" of the component, with "a contrast ratio of at least 3:1 between the same pixels in the focused and unfocused states". New in 2.2 | Measured where the ring's colours are known; rendered |
| 2.5.8 Target Size (Minimum) | AA | "The size of the target for pointer inputs is at least 24 by 24 CSS pixels", with exceptions for spacing, an equivalent control, targets in a sentence, sizes the browser sets and essential presentation. New in 2.2 | Rendered |
| 2.5.5 Target Size (Enhanced) | AAA | "at least 44 by 44 CSS pixels", with exceptions | Rendered |
| 2.5.7 Dragging Movements | AA | What is done by dragging can also be done with a single pointer without dragging, unless dragging is essential. New in 2.2 | Rendered |
| 2.2.2 Pause, Stop, Hide | A | A way to pause, stop or hide anything moving that "(1) starts automatically, (2) lasts more than five seconds, and (3) is presented in parallel with other content" | Source sweep for autoplay and animation; rendered |
| 2.3.3 Animation from Interactions | AAA | "Motion animation triggered by interaction can be disabled, unless the animation is essential to the functionality or the information being conveyed." | Source sweep for motion with no reduced-motion rule; rendered |
| 1.4.13 Content on Hover or Focus | AA | Content that appears on hover or focus can be dismissed, can be hovered, and stays until dismissed | Rendered |

### Understanding

| Criterion | Level | What it asks | How this audit checks it |
|---|---|---|---|
| 1.3.1 Info and Relationships | A | Structure shown visually (headings, lists, labels, table headers) is also in the markup | Read in source |
| 2.4.6 Headings and Labels | AA | "Headings and labels describe topic or purpose." | Read |
| 3.1.1 Language of Page | A | The page's language is in the markup | Source sweep |
| 3.2.3 Consistent Navigation | AA | Repeated navigation keeps its order from page to page | Read across pages; rendered |
| 3.2.4 Consistent Identification | AA | "Components that have the same functionality within a set of web pages are identified consistently." | Read across pages |
| 3.3.1 Error Identification | A | A detected input error is identified and "described to the user in text" | The error states of the journey |
| 3.3.2 Labels or Instructions | A | "Labels or instructions are provided when content requires user input." | Source sweep for inputs with only a placeholder; read |
| 3.3.3 Error Suggestion | AA | A known correction is suggested | The error states of the journey |
| 3.3.7 Redundant Entry | A | What was already entered in a process is filled in or offered for selection, not asked again. New in 2.2 | The journey |
| 3.3.8 Accessible Authentication (Minimum) | AA | No step of signing in rests on a cognitive function test without an alternative or a mechanism to help, such as a password manager or paste. New in 2.2 | The sign-in journey |
| 4.1.2 Name, Role, Value | A | Every control has a name and a role that software can read, and its state can be read and set | Read in source; an accessibility tree, rendered |
| 4.1.3 Status Messages | AA | A status message can be announced without taking focus | Read in source; rendered |

### What the audit must not say

WCAG's conformance requirements say that a level "is met in full" and that conformance "is for full web page(s) only, and cannot be achieved if part of a web page is excluded." An audit by this method looks at chosen screens against chosen criteria. It reports failures found and criteria not checked. It never reports that a page, a product or a component "conforms to", "meets" or "passes" WCAG.

## Contrast: the definition

The contrast ratio is defined by WCAG 2.2 as "(L1 + 0.05) / (L2 + 0.05), where L1 is the relative luminance of the lighter of the colors, and L2 is the relative luminance of the darker of the colors", with relative luminance for sRGB "L = 0.2126 * R + 0.7152 * G + 0.0722 * B" and each channel linearised with the threshold 0.04045. `stratum-uiux contrast` and [`scripts/contrast.awk`](../scripts/contrast.awk) both compute exactly that. The ratio is not rounded up to reach a threshold: 4.49 is below 4.5.

The definition also says that when a text colour is specified and no background is, or the reverse, that is a failure, because the reader's default cannot be known.

## Motion preference

The media feature `prefers-reduced-motion` has the values `no-preference` and `reduce`, the second meaning that the reader has asked the system for less motion. It is specified in Media Queries Level 5, a W3C Working Draft (version of 19 February 2026, <https://www.w3.org/TR/2026/WD-mediaqueries-5-20260219/>). A working draft is not a standard to fail: cite 2.3.3 or 2.2.2 above for the requirement and this feature as the means.

## Platform guidance

For a native application, or a web page meant to feel native, the platform's own guidance applies as guidance. Each is a publisher's recommendation, not a standard, and each uses its own unit.

| Platform | Source | What it says |
|---|---|---|
| Apple platforms | Human Interface Guidelines, "Accessibility", <https://developer.apple.com/design/human-interface-guidelines/accessibility>; the page's change log ends at June 9, 2025 | "Strive to meet the recommended minimum control size for each platform". Its table gives, as default and minimum control size: iOS and iPadOS "44x44 pt" and "28x28 pt"; macOS "28x28 pt" and "20x20 pt"; watchOS "44x44 pt" and "28x28 pt"; visionOS "60x60 pt" and "28x28 pt"; tvOS "66x66 pt" and "56x56 pt". For motion: "People who are prone to these effects can turn on the Reduce Motion accessibility setting." |
| Android | Android accessibility Help, "Touch target size", <https://support.google.com/accessibility/android/answer/7101858?hl=en-GB>, the British English edition; the page shows no date | "Consider making sure that these elements have a width and height of at least 48 dp, as described in the Material Design Accessibility guidelines." |

A point, a density-independent pixel and a CSS pixel are three units. Do not apply a figure from one platform to another, and do not cite 44 points as a WCAG requirement: WCAG's Level AA figure is 24 CSS pixels and its 44 is Level AAA.

## Not listed

Usability heuristics, typographic rules of thumb (line length, type scales) and "best practice" numbers for spacing or animation timing are not in this page, because no primary source was read for them. A finding may still rest on one as a judgement, with its reason, and without a number presented as a rule.
