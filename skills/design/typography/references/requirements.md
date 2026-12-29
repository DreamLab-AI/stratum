# What a finding may cite

Two kinds of basis: a requirement, which is a success criterion of WCAG 2.2, and a convention, which is what a named publisher's guide says. Everything here was read on 29 December 2026. A finding with neither is **judgement** and says so.

## Requirement

Web Content Accessibility Guidelines (WCAG) 2.2, W3C Recommendation of 12 December 2024, <https://www.w3.org/TR/2024/REC-WCAG22-20241212/>. Quotations are from that text; the rest of each row is this guide's summary. [`design-audit`](../../design-audit/references/criteria.md) lists more criteria and the rules for citing one; the seven below are those a review of type meets most.

| Criterion | Level | What it asks | What in the type can fail it |
|---|---|---|---|
| 1.4.4 Resize Text | AA | "text can be resized without assistive technology up to 200 percent without loss of content or functionality" | Zoom blocked in the viewport declaration; a container of fixed height that cuts enlarged text; sizes in viewport units alone |
| 1.4.5 Images of Text | AA | "text is used to convey information rather than images of text", with exceptions for text the reader can customise and for presentation that is essential | A heading or a quotation set as a picture to get a typeface |
| 1.4.8 Visual Presentation | AAA | For blocks of text "a mechanism is available" to achieve, among other things: "Width is no more than 80 characters or glyphs (40 if CJK).", "Text is not justified (aligned to both the left and the right margins).", and "Line spacing (leading) is at least space-and-a-half within paragraphs, and paragraph spacing is at least 1.5 times larger than the line spacing." | A layout that breaks when the reader narrows the column, turns off justification or opens the leading |
| 1.4.10 Reflow | AA | No loss and no scrolling in two directions "at a width equivalent to 320 CSS pixels" for content that scrolls vertically | A long unbreakable word, a wide table of figures or a fixed line length that forces sideways scrolling |
| 1.4.12 Text Spacing | AA | No loss when the reader sets "Line height (line spacing) to at least 1.5 times the font size", "Spacing following paragraphs to at least 2 times the font size", "Letter spacing (tracking) to at least 0.12 times the font size" and "Word spacing to at least 0.16 times the font size" | Line heights and box heights fixed in pixels; text clipped by `overflow: hidden` |
| 3.1.1 Language of Page | A | "The default human language of each web page can be programmatically determined." | No `lang`: automatic hyphenation and the choice of quotation glyphs then have nothing to go on |
| 3.1.2 Language of Parts | AA | "The human language of each passage or phrase in the content can be programmatically determined", with exceptions for proper names, technical terms and words that have entered the surrounding language | A quotation in another language with no `lang` of its own |

Three things these criteria do **not** say, which reviews often claim they do:

- 1.4.8 and 1.4.12 set no line length, leading or spacing that a page must use. The note to 1.4.8 says so in terms: "Content is not required to use these values. The requirement is that a mechanism is available for users to change these presentation aspects." 1.4.12 is about surviving the reader's own settings. A paragraph with a line height of 1.4 fails nothing.
- No criterion sets a minimum font size.
- No criterion forbids capitals, italics, a typeface or a style of quotation mark.

So "the measure is too long", "the body text is too small" and "the quotation marks are straight" are findings by **convention** or **judgement**, never by WCAG.

## Convention

What published guides say, for use where the project has no house style of its own or follows one of these. Each is one publisher's practice.

| Subject | Guide | What it says |
|---|---|---|
| Line length | U.S. Web Design System, "Typography" | "Most lines of text should be 45–90 characters." and "A good target for long texts is 66 characters (measure 2)." |
| Line spacing | the same | "Longer texts should have a line height of at least 1.5 (line-height 4)." |
| Body size | the same | "For most text, including body copy, use at least an effective size of 16px (font-size 5)." |
| Capitals | the same | "Avoid long sections of uppercase text." and "Text set in uppercase or small caps should use looser letterspacing." |
| Tracking in general | the same | "Typically, letterspacing is defined by the type designer and shouldn’t be modified." |
| Emphasis | GOV.UK, "A to Z style guide", entry "bold" | "Use bold sparingly - using too much will make it difficult for users to know which parts of your content they need to pay the most attention to." |
| Quotation marks, ranges, punctuation inside quotations | GOV.UK, BBC News, U.S. Government Publishing Office | See [characters](characters.md#what-is-convention), where they are quoted side by side |

The U.S. Web Design System page is "Typography", <https://designsystem.digital.gov/components/typography/>, whose metadata field `article:published_time` gives 20 October 2026; the site's repository states that it is in the public domain in the United States as a work of that government and dedicated under CC0 1.0 elsewhere. The token names in brackets in its sentences ("measure 2", "line-height 4", "font-size 5") are that system's own and mean nothing outside it. The GOV.UK guide is at <https://guidance.publishing.service.gov.uk/writing-to-gov-uk-standards/style-guides/a-to-z-style-guide/> under the Open Government Licence v3.0.

Not here, because no openly readable primary source was read for them: a ratio for a type scale, a number of typefaces a page may use, rules for pairing them, a paragraph indent, and how many words may stand alone on a last line. A finding about any of these is **judgement**: give the two sizes, the two faces or the stranded word, and the effect on the reader.
