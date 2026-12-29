# The CSS that controls type

What each property asks a browser to do, module by module, with the module's status. All were read on 29 December 2026 in the dated versions named. None of them is a requirement on an author: a finding rests on [a criterion or a convention](requirements.md), and this page says which rule to change.

**Read, not run.** No browser was started for this skill. Every statement here about what a browser does is the specification's, and a Working Draft may describe what no browser yet does. Before relying on a property, look up its support (MDN's compatibility tables, <https://developer.mozilla.org/>, are the usual secondary source; where the skill `modern-web-guidance` of the module `webdev` is installed it has support data offline) and write the rule so that a browser without it still shows readable text.

**The examples parse.** Each `css` block on this page was checked on 29 December 2026 by two parsers, installed from the npm registry without their install scripts and run under Node 22.23.3. Lightning CSS 1.33.0 (`lightningcss`), with error recovery off, parsed all five blocks without an error; it treats `font-variant-numeric`, `text-wrap` and `hyphenate-limit-chars` as properties it does not know and passes them through, and it keeps a wrong value of a property it does know without complaint, so it shows only that the syntax is sound. CSSTree 3.2.1 (`css-tree`, with the dictionary of `mdn-data` 2.27.1) then matched each of the 22 declarations and `@font-face` descriptors against its grammar for that property: none was rejected and none was missing from its dictionary. A block with a wrong value and a block with a stray brace, made as a control, were both reported. That is validity to two parsers' grammars. It shows nothing about rendering.

## CSS Fonts Module Level 4

W3C Working Draft, 3 December 2026, <https://www.w3.org/TR/2026/WD-css-fonts-4-20261203/>.

### How a web font arrives: `font-display`

A descriptor of `@font-face`, with the values `auto | block | swap | fallback | optional`. A face that has not loaded passes through a block period, in which text using it is drawn invisibly, then a swap period, in which a fallback is drawn and replaced when the face loads.

| Value | The specification's description | Its advice |
|---|---|---|
| `block` | "a short block period (3s is recommended in most cases) and an infinite swap period" | "must only be used when rendering text in a particular font is required for the page to be usable" |
| `swap` | "an extremely small block period (100ms or less is recommended in most cases) and an infinite swap period" | "It should only be used for small pieces of text." |
| `fallback` | "an extremely small block period (100ms or less is recommended in most cases) and a short swap period (3s is recommended in most cases)" | "This value should be used for body text, or any other text where the use of the chosen font is useful and desired, but it’s acceptable for the user to see the text in a fallback font." |
| `optional` | Used only if it is ready for the first paint of the text; otherwise the fallback stays for the life of the page | An optional font must never make the layout move as it loads in (the specification's word is jump) |

With no descriptor the value is `auto` and "The font display policy is user-agent-defined." A face with no `font-display` is therefore a lead, not a defect: the question is whether the text is invisible while the font loads, and for how long. [Source check 6](source-checks.md) finds such faces.

### Numerals, capitals, ligatures and kerning: the `font-variant-*` properties

These switch on features that the font itself must contain. The names in brackets are OpenType feature tags.

| To get | Write | Tag |
|---|---|---|
| Digits of one width, for columns that must align | `font-variant-numeric: tabular-nums` | `tnum` |
| Digits of their own widths, for running text | `font-variant-numeric: proportional-nums` | `pnum` |
| Digits at capital height | `font-variant-numeric: lining-nums` | `lnum` |
| Digits with ascenders and descenders | `font-variant-numeric: oldstyle-nums` | `onum` |
| A zero that cannot be read as the letter O | `font-variant-numeric: slashed-zero` | `zero` |
| Fractions built from digits and a slash | `font-variant-numeric: diagonal-fractions` | `frac` |
| Small capitals drawn by the type designer | `font-variant-caps: small-caps`, or `all-small-caps` | `smcp`, `c2sc` |
| Standard ligatures | `font-variant-ligatures: common-ligatures` | `liga` |
| Kerning | `font-kerning: normal` | `kern` |

The low-level property `font-feature-settings` reaches the same features by tag, and the specification tells authors not to use it for these: "Authors should not use font-feature-settings to set any of the font features in the table below." Its two reasons are that the higher-level properties cascade one at a time, where a `font-feature-settings` declaration replaces the whole list, and that some of them can be synthesised when the font lacks the feature. [Source check 12](source-checks.md) finds the tags above set the low-level way.

The tag names and their friendly names are those of the OpenType specification's registered features (Microsoft Typography, "Registered features", pages dated 31 May 2024, <https://learn.microsoft.com/en-us/typography/opentype/spec/featurelist>): `kern` Kerning, `liga` Standard Ligatures, `smcp` Small Capitals, `c2sc` Small Capitals From Capitals, `lnum` Lining Figures, `pnum` Proportional Figures, `tnum` Tabular Figures, `frac` Fractions, `zero` Slashed Zero, and `onum` Oldstyle Figures. Only the tag and the friendly name of each were taken; what the registry says of each feature's function was not used.

Where a font has no small capitals, a browser may make them by shrinking capitals. Whether a font has the feature cannot be seen in a style sheet: it needs the font file or a rendering.

```css
table.figures td {
  font-variant-numeric: tabular-nums lining-nums;
  text-align: end;
}

abbr.caps {
  font-variant-caps: all-small-caps;
  letter-spacing: 0.05em;
}
```

The `0.05em` is an illustration, not a recommended value: [requirements](requirements.md#convention) has what one published guide says about tracking capitals.

## CSS Fonts Module Level 5

W3C Working Draft, 17 December 2026, <https://www.w3.org/TR/2026/WD-css-fonts-5-20261217/>.

### A fallback that takes the same room: `size-adjust` and the metric overrides

When the web font arrives late or not at all, the text is set in a fallback whose letters are a different width and height, so lines break elsewhere and blocks change size. Four descriptors of `@font-face` let a locally installed font be declared as a fallback face with adjusted measurements:

- `size-adjust`, a percentage: "The size-adjust descriptor defines a multiplier for glyph outlines and metrics associated with this font, to allow the author to harmonize the designs of various fonts when rendered at the same font-size."
- `ascent-override`, `descent-override` and `line-gap-override`, each `[ normal | <percentage [0,∞]> ]{1,2}`, that is one or two values, the first for the x axis and the second for the y axis: "The corresponding metric is replaced by the given percentage multiplied by the effective font size after adjustment."

```css
@font-face {
  font-family: "Body Fallback";
  src: local("Arial");
  size-adjust: 100%;
  ascent-override: 90%;
  descent-override: 22%;
  line-gap-override: 0%;
}

body {
  font-family: "Body Face", "Body Fallback", sans-serif;
}
```

**The four percentages above are placeholders that show the form.** The real ones are computed from the two font files: the web font's ascent, descent and line gap as fractions of its units per em, and the ratio of the two fonts' average character widths for `size-adjust`. Read them from the font's tables with a font tool, or let the build tool that already handles the project's fonts generate the face; several do. This skill ships no calculator and names no tool, because none was run. web.dev's article "CSS size-adjust for @font-face" (<https://web.dev/articles/css-size-adjust>) is a secondary account of the technique.

A style sheet that loads a web font and declares no adjusted fallback is a lead for the rendered check of how far text moves when the font swaps ([source check 7](source-checks.md)).

### `font-size-adjust`

A property, where `size-adjust` is a descriptor. In Level 5 its value is `none | [ ex-height | cap-height | ch-width | ic-width | ic-height ]? [ from-font | <number [0,∞]> ]`: it scales whichever font is used so that the chosen metric matches a number, or with `from-font` matches the first available font. The specification's own comparison: "The size-adjust descriptor functions similarly to the font-size-adjust property, which essentially calculates an adjustment per font by matching ex heights, but likewise does not affect the computed font-size."

## CSS Values and Units Module Level 4

W3C Working Draft, 12 March 2024, <https://www.w3.org/TR/2024/WD-css-values-4-20240312/>.

- `rem`: "Equal to the computed value of the em unit on the root element." A size in `rem` follows the font size the reader has set as their browser's default, provided the root element's own size is not fixed in pixels. A size in `px` does not follow that setting; page zoom enlarges both. So a `px` font size is not by itself a failure of WCAG 1.4.4, and it is a reasonable **judgement** finding where readers are likely to rely on a larger default.
- `ch`: "Represents the typical advance measure of European alphanumeric characters, and measured as the used advance measure of the “0” (ZERO, U+0030) glyph in the font used to render it." It is the unit for a line length: `max-inline-size: 66ch` allows about that many characters, more or fewer as the text's letters are narrower or wider than a zero.

```css
html {
  font-size: 100%;
}

main p {
  font-size: 1rem;
  line-height: 1.5;
  max-inline-size: 66ch;
}
```

## CSS Inline Layout Module Level 3

W3C Working Draft, 18 December 2024, <https://www.w3.org/TR/2024/WD-css-inline-3-20241218/>.

- `line-height: normal | <number [0,∞]> | <length-percentage [0,∞]>`. For a number: "The preferred line height is this number multiplied by the element’s computed font-size." A number is inherited as a number, so a heading inside the block gets the multiple of its own size; a length or a percentage is computed once and inherited as that length, which is how a large heading comes to have overlapping lines. Prefer the number. A line height fixed in `px` is a lead for WCAG 1.4.12 ([source check 9](source-checks.md)).
- `text-box-trim: none | trim-start | trim-end | trim-both` with `text-box-edge` removes the space above the first line and below the last, so that text aligns with what is beside it by its letters and not by its line box. It is a Working Draft feature: use it only as an enhancement, with a layout that is correct without it.

## CSS Text Module Level 3

W3C Candidate Recommendation Draft, 14 August 2026, <https://www.w3.org/TR/2026/CRD-css-text-3-20260814/>.

- `hyphens: none | manual | auto`, initially `manual`: words break only at a soft hyphen. With `auto` the browser hyphenates by a dictionary for the language, and only if it knows the language: "The UA must therefore only automatically hyphenate text for which the content language is known and for which it has an appropriate hyphenation resource." and "Authors should correctly tag their content’s language (e.g. using the HTML lang attribute or XML xml:lang attribute) in order to obtain correct automatic hyphenation." Automatic hyphenation without a correct `lang` is a defect of the markup; [`design-audit`](../../design-audit/references/source-checks.md#names-labels-and-language) has the check for a page with no `lang`.
- `text-align: justify` distributes the space left on each line. In a narrow column with no hyphenation that space has nowhere to go but between words. A justified block with no `hyphens` rule is a lead ([source check 10](source-checks.md)); WCAG 1.4.8 (Level AAA) asks for a way to read blocks of text unjustified.
- `letter-spacing: normal | <length>` adds space between characters ("commonly called tracking"). Two things follow from the specification. Ligatures are dropped: when the spacing is not zero, "user agents should not apply optional ligatures". And joined scripts are protected: justification "must not introduce gaps between the joined typographic letter units of cursive scripts such as Arabic", and for tracking, a browser that cannot stretch a cursive script without breaking its joins "must not apply spacing between any pair of that script’s typographic letter units at all". Tracking on lower-case running text is a **convention** matter ([requirements](requirements.md#convention)); [source check 11](source-checks.md) lists the rules to read.

```css
article p {
  hyphens: auto;
  text-align: start;
}

article p.justified {
  text-align: justify;
  hyphens: auto;
}
```

## CSS Text Module Level 4

W3C Working Draft, 14 August 2026, <https://www.w3.org/TR/2026/WD-css-text-4-20260814/>.

- `text-wrap-style: auto | balance | stable | pretty | avoid-short-last-line`. With `balance`, "Line breaks are chosen to balance the remaining (empty) space in each line box", and "UAs may treat this value as auto if there are more than ten lines to balance", so it is for headings and short captions. With `pretty`, the specification says "the UA should bias for better layout over speed", and it names avoiding a very short last line among the things a browser may do. `text-wrap` is the shorthand that takes either keyword.
- `hyphenate-limit-chars` sets the least number of characters in a hyphenated word, before the break and after it: "If the word does not meet the required minimum number of characters in the word / before the hyphen / after the hyphen, then the word must not be hyphenated."

```css
h1, h2, h3 {
  text-wrap: balance;
}

article p {
  text-wrap: pretty;
  hyphenate-limit-chars: 6 3 2;
}
```

The `6 3 2` is an illustration of the three positions, not a recommended setting.
