# Checks on the source

These run on the project's files and need no browser. They were run on 29 December 2026 on a small set of files made to hold the cases each is meant to find and some it must leave alone, and each printed those cases and nothing else. They were run with two programs as `grep`: GNU grep 3.8, and the ugrep 7.8.4 that a coding harness supplies in place of `grep`, which that harness starts with `--ignore-files --hidden -I` and which therefore skips any file a `.gitignore` names. The contrast script was run with mawk 1.3.4 and with gawk 5.4.1, and the contrast command, `stratum-uiux contrast` of version 0.4.0, was compared with the script under both the same day. The commands need a `grep` that has `-r`, `-E`, `-o`, `-L`, `--null` and `--include`, an `xargs` that has `-0` and `-r`, and `sort`, `uniq`, `comm` and `tr`; the contrast pass needs `stratum-uiux`, or without it `awk`. The harness passes a command that has `--null` to the system's `grep`, so for the language check ugrep was run by its own path. No other `grep` or `xargs` was tried, BusyBox's among them.

If your `grep` honours `.gitignore`, as that harness's does, a source file the project ignores is not searched: say so in the report, or run the system's own `grep` by its path.

**A hit is a lead.** Each command finds a pattern that often goes with a defect. Open the file, decide whether it is one, and only then write a finding. An empty result means the pattern is absent from the files searched, written that way; it does not mean the criterion is met. Record every check you ran with its count, zero included, and every check you skipped.

Set `SRC` to the directory that holds the interface's own source, so that dependencies and build output are not searched:

```sh
SRC=src
```

The patterns expect a tag or a declaration on one line. Markup spread over several lines, styles built in JavaScript, and utility-class frameworks (where `outline-none` is a class, not a declaration) need the pattern adapted: say so in the report when you adapt one.

## Focus, keyboard and zoom

Focus indicator removed (WCAG 2.2, 2.4.7 Focus Visible), as a declaration in a style sheet or in a `style` attribute: `outline`, `outline-style` or `outline-width` set to `none`, `0` or a zero length. A hit is a failure only if nothing replaces the outline for keyboard focus; look for a `:focus-visible` rule on the same selector. The pattern holds one single quote, written `'"'"'` so that the shell passes it through.

```sh
grep -rnE 'outline(-style|-width)?:[[:space:]]*(none|0(px|em|rem)?)[[:space:]]*(;|!|\}|"|'"'"'|$)' --include='*.css' --include='*.scss' --include='*.html' --include='*.vue' --include='*.svelte' --include='*.jsx' --include='*.tsx' "$SRC"
```

Click handlers on elements that take no keyboard focus (2.1.1 Keyboard, 4.1.2 Name, Role, Value). A hit needs a role, a `tabindex` and key handling, or better a `button`.

```sh
grep -rnE '<(div|span|li|td|p|img)[^>]*[[:space:]](onclick|onClick|@click|on:click|\(click\))=' "$SRC"
```

A positive `tabindex`, which takes an element out of the document's focus order (2.4.3 Focus Order), in HTML or as JSX's `tabIndex={5}`:

```sh
grep -rnE 'tab[iI]ndex=["'"'"'{]?[1-9]' "$SRC"
```

Zoom blocked in the viewport declaration (1.4.4 Resize Text):

```sh
grep -rnE 'user-scalable[[:space:]]*=[[:space:]]*(no|0)|maximum-scale[[:space:]]*=[[:space:]]*1(\.0*)?([^0-9.]|$)' "$SRC"
```

Type sized in viewport units, which may not grow when the reader zooms (1.4.4):

```sh
grep -rnE 'font-size:[^;}]*[0-9](vw|vh|vmin|vmax)' "$SRC"
```

Fixed and sticky elements, which can cover the element that has focus (2.4.11 Focus Not Obscured) and take room at a narrow width (1.4.10 Reflow). Each hit is something to look at in a rendering, not a defect:

```sh
grep -rnE 'position:[[:space:]]*(fixed|sticky)' "$SRC"
```

## Names, labels and language

Image tags with no `alt` attribute (1.1.1 Non-text Content). The first `grep` prints each `<img ...>` tag by itself, so two images on one line are judged separately. An empty `alt=""` is correct for decoration and is not reported. A tag that runs over several lines is not printed at all, and a tag with a `>` inside an attribute (an arrow function in JSX) is cut short there: read those by hand.

```sh
grep -rnoE '<img[^>]*>' "$SRC" | grep -v 'alt='
```

Inputs that have a placeholder and, on the same line, neither an `id` a label could point to nor an accessible name (3.3.2 Labels or Instructions, 4.1.2). An input wrapped in its `label` is a false hit.

```sh
grep -rnE '<input[^>]*placeholder=' "$SRC" | grep -vE 'aria-label|aria-labelledby|[[:space:]]id='
```

Pages whose `html` element has no `lang` (3.1.1 Language of Page):

```sh
grep -rlE --null '<html' "$SRC" | xargs -0 -r grep -LE '<html[^>]*[[:space:]]lang='
```

`--null` and `-0` pass the file names with a zero byte between them (ugrep's `-Z` is its fuzzy search, so the long option is used), so a path with a space in it survives, and `-r` (GNU `xargs`) runs nothing when no file contains `<html`; without `-r`, GNU `xargs` 4.9.0 runs the second `grep` once with no file and prints `(standard input)`, which is not a finding.

## Motion

Style sheets that animate and say nothing of the reader's motion preference (2.3.3 Animation from Interactions, Level AAA; 2.2.2 Pause, Stop, Hide for motion that starts by itself). The third command prints the files that are in the first list and not in the second. A project may handle the preference once, globally, in another file: read that file before reporting any of these. The first two commands write `motion.txt` and `reduced.txt` in the current directory; run them somewhere that is not the project's tree, or delete the two files afterwards.

```sh
grep -rlE '(animation|transition)(-[a-z-]+)?[[:space:]]*:' --include='*.css' --include='*.scss' "$SRC" | sort > motion.txt
grep -rl 'prefers-reduced-motion' "$SRC" | sort > reduced.txt
comm -23 motion.txt reduced.txt
```

Media that plays by itself, and two obsolete moving elements (2.2.2):

```sh
grep -rnE '<(video|audio)[^>]*[[:space:]]autoplay|<marquee|<blink' "$SRC"
```

## Consistency: what values are in use

These two print an inventory, not defects. They show whether the interface draws on a small set of values or on many near-duplicates, and they give the colours to measure.

Every hexadecimal colour in the style sheets, with how often it occurs:

```sh
grep -rhoE '#[0-9a-fA-F]{3,8}' --include='*.css' --include='*.scss' "$SRC" | tr 'A-F' 'a-f' | sort | uniq -c | sort -rn
```

Every font size:

```sh
grep -rhoE 'font-size:[[:space:]]*[^;}]+' "$SRC" | sort | uniq -c | sort -rn
```

The first also matches an `id` selector made only of the letters a to f and digits (`#add`), and it does not see colours written as `rgb()`, `hsl()`, `oklch()` or a name. Compare the lists with the project's design tokens if it has any: a value outside the tokens is a **judgement** finding about consistency, not a failure of a standard.

## Contrast

Write the pairs that occur together, foreground first, one to a line, with a note of where:

```
#1b2a3a #ffffff body text on the page
#5f6b7a #ffffff muted caption
#ffffff #1d5fa8 label on the save button
```

and compute them. Where `stratum-uiux` is installed, at version 0.4.0 or later:

```sh
stratum-uiux contrast < pairs.txt
```

```
ratio	text	large	non-text	fg	bg	label
14.59	pass	pass	pass	#1b2a3a	#ffffff	body text on the page
5.42	pass	pass	pass	#5f6b7a	#ffffff	muted caption
6.45	pass	pass	pass	#ffffff	#1d5fa8	label on the save button
```

`text` is the 4.5:1 of 1.4.3, `large` its 3:1 for large-scale text, `non-text` the 3:1 of 1.4.11; [criteria](criteria.md) has the definitions. The ratio is cut to two decimal places and never rounded up, and each `pass` or `FAIL` is decided before it is cut. Which column applies to a pair is yours to say: the calculation does not know whether a colour is text, a border or decoration.

The command reads the pairs from standard input and opens no file: `stratum-uiux contrast pairs.txt` would read the file's name as a pair and report it as unchecked. A pair or two can be given as arguments instead, each line as one quoted argument, because an unquoted `#` starts a comment in a shell:

```sh
stratum-uiux contrast '#5f6b7a #ffffff muted caption'
```

This skill does not require the command. Where `command -v stratum-uiux` prints nothing, or the command is older than 0.4.0 (it then answers `error: unrecognized subcommand 'contrast'`, prints no table and exits with status 2), the script beside this guide reads the same file and prints the same table:

```sh
awk -f scripts/contrast.awk pairs.txt
```

The path is relative to the skill's directory; give the full path when you run it from the project. On the 362 pair lines kept with the command's tests, and on 136,656 more pairs and 180,000 damaged lines made for the comparison, the command printed byte for byte what the script prints under mawk 1.3.4 and under gawk 5.4.1. The two differ on purpose in what they do with input that is not plain text: the command never prints as it is a character that cannot be seen, that is blank without being the ASCII space, or that acts on a terminal (a byte order mark, a carriage return, an escape, a direction override, a no-break space), and writes it as `\u{...}` in the table, where the script prints it as it is; and it refuses, with nothing computed, input that is not UTF-8 or is over 1 MiB or 10,000 pairs. Prefer the command where you have it, for that reason: a pairs file copied from a page or a document can hold such characters, and with the script you would not see them. Say in the report which of the two computed the pairs.

What it cannot do, and what to report then:

- Only `#rgb` and `#rrggbb` are computed. Any other form is printed as `unchecked` and the exit status is 2, from the command and from the script alike; the status is 0 when every pair was computed, whether it passes or fails. A file with no pair in it ends with `nothing checked: no colour pair was read` and status 2, so an empty list cannot pass for a clean one. Convert the colour first with a tool you trust and say which, or report the pair as not measured.
- A file saved with Windows line endings keeps a carriage return in the last field of each line, so a pair with no label is `unchecked` under both. Remove them first (`tr -d '\r' < pairs.txt`).
- The script as first published, earlier on 29 December 2026, could compute a ratio under mawk 1.3.4 for a colour field with a NUL byte in it, where it should have printed `unchecked`. The script beside this guide does not: it prints `unchecked` for such a field under mawk 1.3.4 and gawk 5.4.1. If you have an older copy, replace it.
- A colour with alpha, a gradient, text over an image, and a colour that results from `opacity` or a blend have no single value in the source. They need a rendering and a colour picked from it.
- A pair is only as real as your claim that the two colours meet. In a themed interface, list the pairs per theme.
- The value in the source may not be the value on screen: a later rule, a theme or a user style can replace it. A measured pair is "measured from source".
