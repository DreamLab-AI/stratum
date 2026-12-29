# Checks on the source

Twelve checks that run on the project's files and need no browser. Checks 1 to 5 look at the characters in prose; checks 6 to 12 look at style sheets. They were run on 29 December 2026 on a small set of files made to hold the cases each is meant to find and cases it must leave alone, and each printed the lines shown under it and nothing else. They were run with two programs as `grep`: GNU grep 3.8, and the ugrep 7.8.4 that a coding harness supplies in place of `grep`, started as that harness starts it, with `--ignore-files --hidden -I`. Both printed the same lines for every check. ugrep searches files in parallel and does not promise their order: in eight runs it listed the files of two or of four of the twelve command blocks in another order than GNU grep, so pipe a result through `sort` where the order matters. The two `awk` programs were run with mawk 1.3.4 and gawk 5.4.1, the latter also with `--posix`, and gave the same bytes. `find` was GNU findutils 4.9.0 and `xargs` GNU's. The locale was `C.UTF-8`. The commands use the `grep` options `-r`, `-n`, `-h`, `-o`, `-i`, `-l`, `-L`, `-E`, `--null` and `--include`, `xargs` with `-0` and `-r`, `find` with `-exec ... {} +`, and `sort` and `uniq`. No other `grep`, `awk`, `xargs` or `find` was tried, BusyBox's among them.

[`design-audit`](../../design-audit/references/source-checks.md) says what that ugrep does differently (it skips files a `.gitignore` names) and why `--null` is written out. In a pipeline the `grep` after `xargs` is always the system's own.

**A hit is a lead.** Open the file and decide. An empty result means the pattern is absent from the files searched; it does not mean the text is correct. Record every check with its count, zero included.

```sh
SRC=src
```

Checks 1 to 5 search only `.html`, `.md` and `.txt` files, because in program source the same keystrokes are correct. Add an `--include` for the project's templates if its prose lives in them, and say that you did. In an HTML file they also see scripts, styles and attribute values: read each hit.

## Characters

**1. A straight apostrophe inside a word** (U+0027 where Unicode prefers U+2019; [characters](characters.md#apostrophe-and-quotation-marks)).

```sh
grep -rnE "[[:alpha:]]'[[:alpha:]]" --include='*.html' --include='*.md' --include='*.txt' "$SRC"
```

```
src/pages/notes.md:3:The team's notes. "Quoted" at the start of a line.
src/pages/page.html:6:<p>It's a straight apostrophe, and the reader's eye catches it.</p>
```

It does not find an apostrophe at the start or end of a word, and it left the line with U+2019 alone.

**2. A straight double quotation mark opening a word.** The pattern wants the mark after a space, a `>`, an opening bracket or the start of the line, so an attribute value (`class="note"`, where the mark follows `=`) is not a hit.

```sh
grep -rnE '(^|[[:space:]>(])"[[:alpha:]]' --include='*.html' --include='*.md' --include='*.txt' "$SRC"
```

```
src/pages/notes.md:3:The team's notes. "Quoted" at the start of a line.
src/pages/page.html:8:<p>She said "hello" with straight marks.</p>
```

**3. Two hyphens standing for a dash**, closed up between words or spaced on both sides.

```sh
grep -rnE '[[:alnum:]]--[[:alnum:]]|[[:alnum:]] -- [[:alnum:]]' --include='*.html' --include='*.md' --include='*.txt' "$SRC"
```

```
src/pages/page.html:4:<body class="page page--wide">
src/pages/page.html:5:<!-- a comment -- with two hyphens -->
src/pages/page.html:11:<p>A dash--typed as two hyphens. Another -- with spaces.</p>
```

The first two lines are the false hits to expect: a class name with a double hyphen, and a comment. A command-line option in a `pre` block (`grep --include`), which has a space before the hyphens and none after, was not printed; a bare `--` between two words of a command (`git log -- file`) is printed, and is a third false hit.

**4. Three full stops.**

```sh
grep -rnE '\.\.\.' --include='*.html' --include='*.md' --include='*.txt' "$SRC"
```

```
src/pages/notes.md:5:Wait...
src/pages/page.html:12:<p>And so on... to the end.</p>
```

Three full stops are not an error by Unicode; replacing them is a convention ([characters](characters.md#ellipsis)).

**5. A hyphen between two numbers, and a letter x between two numbers.** The first pattern takes a pair of numbers of up to four digits with nothing numeric on either side, so an ISO date, a telephone number and a version were left alone; a standard's number such as "9241-110" would be a false hit. The second left a hexadecimal number and "2x" alone.

```sh
grep -rnE '(^|[^0-9./:-])[0-9]{1,4}-[0-9]{1,4}([^0-9./:-]|$)' --include='*.html' --include='*.md' --include='*.txt' "$SRC"
grep -rnE '(^|[^[:alnum:]])[1-9][0-9]* ?x ?[0-9]' --include='*.html' --include='*.md' --include='*.txt' "$SRC"
```

```
src/pages/notes.md:4:A range of 3-4 days.
src/pages/page.html:14:<p>Open 9-5 on weekdays, pages 10-12.</p>
src/pages/page.html:17:<p>A target of 44x44 pixels, or 3 x 4 metres.</p>
```

Whether a range takes an en dash or the word "to" is the house style's choice ([characters](characters.md#what-is-convention)).

## Fonts

**6. A web font face with no `font-display`** ([CSS Fonts 4](css.md#how-a-web-font-arrives-font-display)). It reads each rule that holds `@font-face` and a `url(`, and prints the file with the line that names the family. A face made only from `local()` is not printed.

```sh
find "$SRC" -type f \( -name '*.css' -o -name '*.scss' \) -exec awk 'BEGIN { RS = "}" } /@font-face/ && /url\(/ && !/font-display[ \t]*:/ { n = split($0, a, "\n"); fam = "(family not on a line of its own)"; for (i = 1; i <= n; i++) if (a[i] ~ /font-family[ \t]*:/) fam = a[i]; gsub(/^[ \t]+|[ \t;]+$/, "", fam); print FILENAME ": " fam }' {} +
```

```
src/styles/type.css: font-family: "Body Face"
```

**7. Style sheets that declare a face and no adjusted fallback anywhere in the file** ([CSS Fonts 5](css.md#a-fallback-that-takes-the-same-room-size-adjust-and-the-metric-overrides)). `font-size-adjust` and `-webkit-text-size-adjust` are different things and do not count: the pattern refuses a hyphen before `size-adjust`. The fallback face may be in another file: read before reporting.

```sh
grep -rlE --null '@font-face' --include='*.css' --include='*.scss' "$SRC" | xargs -0 -r grep -LE '(^|[^-])size-adjust[[:space:]]*:|ascent-override[[:space:]]*:'
```

```
src/styles/type.css
src/styles/adjust-only.css
```

## Sizes and spacing

**8. Font sizes in pixels, as an inventory, and text inflation switched off.** A pixel size does not follow the reader's default font size; page zoom still enlarges it, so this is not by itself a failure of WCAG 1.4.4 ([CSS Values 4](css.md#css-values-and-units-module-level-4)). `text-size-adjust: none` stops a phone's browser from enlarging small text, and is a lead for 1.4.4 on a page that is not laid out for a narrow screen.

```sh
grep -rhoiE 'font-size:[[:space:]]*[0-9.]+px' "$SRC" | sort | uniq -c | sort -rn
grep -rniE 'text-size-adjust:[[:space:]]*none' "$SRC"
```

```
      2 font-size: 12px
      1 font-size: 32px
      1 font-size: 14px
src/styles/type.css:12:html { -webkit-text-size-adjust: none; text-size-adjust: none; }
```

Zoom blocked in the viewport declaration and sizes in viewport units are checks of [`design-audit`](../../design-audit/references/source-checks.md#focus-keyboard-and-zoom) and are not repeated here.

**9. A line height fixed in pixels or points**, which does not grow with the text (a lead for 1.4.12, and for overlapping lines wherever the font size changes).

```sh
grep -rniE 'line-height:[[:space:]]*[0-9.]+(px|pt)' "$SRC"
```

```
src/styles/type.css:13:body { font-size: 14px; line-height: 20px; }
```

**10. Files that justify text and never mention `hyphens`** ([CSS Text 3](css.md#css-text-module-level-3)). `hyphens` is inherited, so one rule on an ancestor serves the whole file, which is why this looks at files and not at rules.

```sh
grep -rlE --null 'text-align:[[:space:]]*justify' "$SRC" | xargs -0 -r grep -LE 'hyphens[[:space:]]*:'
```

```
src/styles/type.css
```

**11. Tracking on text that is not capitals.** It prints each rule that sets `letter-spacing` to something other than zero and holds neither `text-transform: uppercase` nor `small-caps`.

```sh
find "$SRC" -type f \( -name '*.css' -o -name '*.scss' \) -exec awk 'BEGIN { RS = "}" } /letter-spacing[ \t]*:[ \t]*-?[0-9.]*[1-9]/ && !/text-transform[ \t]*:[ \t]*uppercase/ && !/small-caps/ { r = $0; gsub(/[ \t\n]+/, " ", r); sub(/^ /, "", r); print FILENAME ": " r "}" }' {} +
```

```
src/styles/type.css: h1 { font-size: 32px; line-height: 1.1; letter-spacing: -0.02em; }
src/styles/type.css: .lede { letter-spacing: 0.03em; }
```

Tighter tracking on a large heading is ordinary practice and the first line is not a defect; the second, on running text, is the one to read. Rules that set capitals and tracking (`.label`, with `text-transform: uppercase`), `letter-spacing: normal` and `letter-spacing: 0` were not printed. A value given through a custom property is not seen.

**12. Font features set by tag that have a property of their own** ([CSS Fonts 4](css.md#numerals-capitals-ligatures-and-kerning-the-font-variant--properties)). The pattern holds single quotes, written `'"'"'` so that the shell passes them through.

```sh
grep -rnE 'font-feature-settings:[^;}]*["'"'"'](kern|liga|clig|smcp|c2sc|lnum|onum|pnum|tnum|frac|zero)["'"'"']' "$SRC"
```

```
src/styles/type.css:21:.nums { font-feature-settings: "tnum" 1, "ss01" 1; }
```

A rule that set only a stylistic set (`'ss02'`) was not printed: stylistic sets have no simpler property and `font-feature-settings` is the right tool for them.

## What these cannot see

- **Locale.** Check 1 uses `[[:alpha:]]`. Under GNU grep with `LC_ALL=C` a letter outside ASCII is not a letter, and an apostrophe between two accented letters is missed; with a UTF-8 locale it is found. ugrep found it in both. Run the checks in a UTF-8 locale.
- **A file with a NUL byte.** GNU grep reads it and, in check 7, lists it; the harness's ugrep, started with `-I`, passes over it as binary. A style sheet should hold none; if a count differs between two machines, look for one.
- **Comments.** No check removes comments. A `font-display` that is commented out inside a face silences check 6 for that face, and commented-out declarations are printed by the others.
- **Letter case.** CSS keywords and units may be written in any case. Checks 8 and 9 ignore case (`-i`). The others match lower case only: check 11 prints a rule whose capitals are set with `text-transform: UPPERCASE`, and a property written in capitals is not seen by checks 6, 7, 10, 11 and 12.
- **Computed values.** Check 11 wants a number straight after the colon, so `letter-spacing: calc(...)` is missed, like a value given through a custom property.
- Both `awk` checks split the file at each `}`. A rule nested inside another (a media query, Sass nesting) is read as its own record without its parent's declarations, and a `}` inside a string or a comment splits a rule in two.
- A declaration spread over two lines, styles built in JavaScript, and utility classes (`tracking-wide`, `text-justify`) are not matched. Adapt the pattern and say so.
- Text that arrives from a content system, an API or a translation file is not in the files searched.
- Whether a font has the feature a rule asks for, and what the fallback looks like, need the font file or a rendering.
