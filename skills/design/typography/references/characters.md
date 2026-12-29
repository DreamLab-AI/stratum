# Characters

Which character a mark is. Everything in the first two sections is read from the Unicode Standard and quoted where the wording matters; the last two sections say what is convention and what to leave alone. All of it was read on 29 December 2026.

Sources, and the short names used for them below:

- **Core specification**: The Unicode Standard, Version 18.0.0, Core Specification, Chapter 6, "Writing Systems and Punctuation", section 6.2 "General Punctuation", <https://www.unicode.org/versions/Unicode18.0.0/core-spec/chapter-6/>.
- **Names list**: `NamesList-18.0.0.txt` of the Unicode Character Database, <https://www.unicode.org/Public/UCD/latest/ucd/NamesList.txt>, which gives each character's name and annotations.
- **UAX #14**: Unicode Standard Annex #14, "Unicode Line Breaking Algorithm", revision 57, dated 2026-09-01, for Unicode 18.0.0, <https://www.unicode.org/reports/tr14/tr14-57.html>.
- **HTML**: the named character references of the HTML Living Standard, <https://html.spec.whatwg.org/multipage/named-characters.html>, read from its data file `entities.json`.

## What Unicode says

### Apostrophe and quotation marks

| Character | Code point and name | Named reference |
|---|---|---|
| ' | U+0027 APOSTROPHE | `&apos;` |
| " | U+0022 QUOTATION MARK | `&quot;` |
| ‘ | U+2018 LEFT SINGLE QUOTATION MARK | `&lsquo;` |
| ’ | U+2019 RIGHT SINGLE QUOTATION MARK | `&rsquo;` |
| “ | U+201C LEFT DOUBLE QUOTATION MARK | `&ldquo;` |
| ” | U+201D RIGHT DOUBLE QUOTATION MARK | `&rdquo;` |
| ′ | U+2032 PRIME | `&prime;` |
| ″ | U+2033 DOUBLE PRIME | `&Prime;` |

- The apostrophe in a contraction or a possessive is U+2019. Core specification, 6.2.7: "U+2019 ’ RIGHT SINGLE QUOTATION MARK is preferred where the character is to represent a punctuation mark, as for contractions". The names list annotates U+2019 with "this is the preferred character to use for apostrophe" and U+0027 with "2019 is preferred for apostrophe".
- The straight double mark is the keyboard's character, and the core specification (6.2.6) says of it that "typographically it is mainly appropriate for typewritten manuscripts, programming text, or similar usage". The names list annotates U+0022 with "preferred characters in English for paired quotation marks are 201C & 201D", and U+0027 with the same sentence for 2018 & 2019.
- Which marks open and close a quotation is a matter of language, not of the standard: "The use of quotation marks differs systematically by language and by medium." (6.2.6). The marks are encoded by shape, so the same character opens a quotation in one language and closes it in another. Do not apply English pairs to text in another language.
- A system that converts straight marks does so by guessing from context. The core specification records the practice: "Software commonly offers a facility for automatically converting the U+0027 ' APOSTROPHE to a contextually selected curly quotation glyph." (6.2.7). A mark at the start of a word that stands for omitted letters (a shortened year, a dropped first syllable) is an apostrophe, U+2019, and a converter that decides by position commonly produces U+2018 there. That observation is not in the standard and no primary source was read for it; the earlier text for this slot made the same point.
- Feet and minutes, inches and seconds have their own characters. The names list gives U+2032 PRIME the aliases "minutes, feet" and U+2033 DOUBLE PRIME "seconds, inches". Neither a straight nor a curly quotation mark is that character.

### Hyphens and dashes

| Character | Code point and name | Named reference |
|---|---|---|
| - | U+002D HYPHEN-MINUS | |
| ‐ | U+2010 HYPHEN | `&hyphen;` |
| ‑ | U+2011 NON-BREAKING HYPHEN | |
| – | U+2013 EN DASH | `&ndash;` |
| — | U+2014 EM DASH | `&mdash;` |
| − | U+2212 MINUS SIGN | `&minus;` |
| × | U+00D7 MULTIPLICATION SIGN | `&times;` |

- The keyboard's hyphen is U+002D, which the core specification (6.2.4) describes as having "ambiguous semantic value". It adds: "When typesetting text, U+2010 HYPHEN is preferred over U+002D HYPHEN-MINUS." In practice web text keeps U+002D for the hyphen, because that is what people type and search for; this guide does not ask for U+2010. That is this guide's choice, and it is a **convention** of the web, not the standard's preference.
- A range: "U+2013 – EN DASH is used to indicate a range of values, such as 1973–1984, although in some languages hyphen is used for that purpose." (6.2.4).
- A break in a sentence: "U+2014 — EM DASH is used to make a break—like this—in the flow of a sentence. (Some typographers prefer to use U+2013 – EN DASH set off with spaces – like this – to make the same kind of break.)" (6.2.4). The standard records both practices and chooses neither. Which one a text uses is the house style's decision; using both in one text is an inconsistency.
- Two hyphens in a row are a typewriter's substitute: "This kind of dash is commonly represented with a typewriter as a double hyphen." (6.2.4).
- Subtraction and negative numbers: "The en dash should be distinguished from the U+2212 − MINUS SIGN, which is an arithmetic operator." (6.2.4). In running text a negative temperature or a difference takes U+2212. In anything a program will parse (a CSS value, a number in a data attribute, a spreadsheet cell) the character must stay U+002D.
- Dimensions and multiplication take U+00D7, not the letter x. The names list cross-references U+00D7 to "latin small letter x - 0078": related in appearance, and a different character.
- U+2011 keeps a hyphenated compound on one line. UAX #14: "This is the preferred character to use where words need to be hyphenated but may not be broken at the hyphen."

### Ellipsis

| Character | Code point and name | Named reference |
|---|---|---|
| … | U+2026 HORIZONTAL ELLIPSIS | `&hellip;` |

Core specification, 6.2.9: "U+2026 … HORIZONTAL ELLIPSIS is the ordinary Unicode character intended for the representation of an ellipsis in text". Three full stops are not an error in Unicode's terms: "A sequence of three U+002E . FULL STOP characters can also be used to indicate an ellipsis, in which case the space between the dots will depend on the font used for rendering." The practical difference is that three full stops can be split across two lines and the single character cannot. Preferring U+2026 is a **convention**.

### Spaces

| Code point and name | Named reference | Breaks a line (UAX #14) |
|---|---|---|
| U+0020 SPACE | | yes |
| U+00A0 NO-BREAK SPACE | `&nbsp;` | no (class GL) |
| U+202F NARROW NO-BREAK SPACE | | no (class GL) |
| U+2009 THIN SPACE | `&thinsp;` | yes (class BA) |
| U+2007 FIGURE SPACE | `&numsp;` | no (class GL) |
| U+00AD SOFT HYPHEN | `&shy;` | marks an optional break inside a word |

- UAX #14 on the no-break space: "NO-BREAK SPACE is the preferred character to use where two words are to be visually separated but kept on the same line". Use it between a number and its unit, inside a name that must not split, and before a short last word that would be stranded; each of those uses is a **convention**, and the character is the means.
- A thin space is not a no-break space. UAX #14 lists U+2009 THIN SPACE among the breaking spaces of class BA. Where a narrow space must not break (the French spacing before certain punctuation, a thousands separator), the character is U+202F. Core specification, 6.2.3: "The NNBSP can be used to represent the narrow space occurring around punctuation characters in French typography".
- The soft hyphen is invisible until a line breaks at it. UAX #14: "SHY is an invisible format character with no width. It marks the place where an optional line break may occur inside a word." It stays in the text: a search or a copy may carry it along, so use it sparingly and prefer the language-aware hyphenation in [the CSS reference](css.md#css-text-module-level-3).

## Writing them in HTML

A page served and saved as UTF-8 can hold every character above as itself, and that is the form to prefer: the source then reads as the page does. A named reference is worth using for a character that looks like another in an editor or cannot be seen at all: `&nbsp;`, `&thinsp;`, `&shy;`, and U+202F and U+2011, which have no name in HTML and are written `&#x202F;` and `&#x2011;`.

The named references in the tables were each compared by a script with `entities.json`: every one maps to the code point beside it. The four characters with an empty cell (U+002D, U+2011, U+0020 and U+202F) have no named reference in that file.

In a template language or in JSX, find out where named references are resolved before relying on one: a reference inside a string that the framework inserts as text may be shown letter for letter. A character typed as itself needs no resolving, which is another reason to type it. No framework was run for this skill, so this is a caution and not a finding about any of them.

## What is convention

No standard decides these. A review cites the house style in use; the table shows that published guides differ, which is why a finding must name one.

| Question | One published answer | Another |
|---|---|---|
| Single or double marks first | GOV.UK: "Only use double quotes in body text for direct quotations of something that a person has said or written." and single marks for unusual terms, for words quoted from an interface and for publication titles | BBC News: single marks "in headlines and cross-heads", and double "in regular text, summaries and picture captions" |
| A full stop or comma at the end of a quotation | US Government Publishing Office: "The comma and the final period will be placed inside the quotation marks." | Not stated in the GOV.UK or BBC passages read for this skill; cite the house style |
| A range of dates or numbers | GOV.UK: "use ‘to’ in date ranges and not hyphens, en rules or em dashes" | US Government Publishing Office, rule 8.76: an en dash "In a combination of figures and/or letters" |
| Em dash or spaced en dash | Unicode records both (above) | |

The guides, with what was read: the "A to Z style guide" of the GOV.UK content and publishing guidance, entries "Quotes and speech marks" and "Dates", <https://guidance.publishing.service.gov.uk/writing-to-gov-uk-standards/style-guides/a-to-z-style-guide/> (Open Government Licence v3.0; the text read shows no date); the BBC News style guide, "Grammar, spelling and punctuation", entry "Quotation marks", <https://www.bbc.co.uk/newsstyleguide/grammar-spelling-punctuation> (the BBC's copyright; two fragments are quoted, from two sentences of that entry); and the U.S. Government Publishing Office Style Manual, 2016 edition, rules 8.76 and 8.138, <https://www.govinfo.gov/content/pkg/GPO-STYLEMANUAL-2016/pdf/GPO-STYLEMANUAL-2016.pdf> (a work of the United States government).

## What to leave alone

- Code, in any form: source listings, inline code, command lines, file paths, regular expressions, configuration. A curly quotation mark in a shell command breaks it.
- Values a program reads: attribute values, URLs, JSON and CSV, numbers that will be parsed, CSS.
- Identifiers and names as their owners write them, including product names with a straight apostrophe.
- Text the reader types and will see again, unless the product has said it will tidy it.
- Quotations from a source whose exact characters matter: legislation, a standard, a citation to be searched for.
- Text in a language whose conventions you have not been given.
