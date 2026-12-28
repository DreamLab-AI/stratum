---
name: ui-ux-reference
description: "Look up interface design references offline before or during UI work. Styles, colour palettes by product type, font pairings, UX guidelines, chart types, landing page patterns, icons, motion presets and implementation notes for 23 technology stacks. Use to choose a visual direction or to check a UX rule; not for critiquing a finished design."
license: "AGPL-3.0-only; the two references are MIT (see NOTICE and LICENSE)"
---
# UI and UX reference lookup

`stratum-uiux` searches reference tables that are compiled into it and prints the best rows. The tables, and the two reference files beside this guide, come from the open-source UI/UX Pro Max skill ([notice](NOTICE), [licence](LICENSE)). The command reads no file, writes none and contacts nothing.

A row is a suggestion from a general catalogue. The project's own design tokens, brand rules and component library come first: read them before searching, and use a result only where they are silent. Say where each choice came from.

## What can be searched

Run `stratum-uiux list` for the current tables. At the pinned source they are:

| `--domain` | Rows | Holds |
|---|---|---|
| `product` | 194 | Product types, each naming a recommended style, a landing pattern and a palette focus |
| `style` | 89, of which 51 active | Interface styles: colours, effects, what they suit and do not suit, a checklist, CSS variables |
| `colour` | 194 | One palette per product type: primary, secondary, accent, background, foreground and other roles as hex values |
| `typography` | 74 | Font pairings: heading and body family, mood, import and configuration lines |
| `ux` | 141 | UX guidelines: do, do not, a short example, a severity |
| `chart` | 25 | Chart types by kind of data, with accessibility notes and a fallback |
| `landing` | 34 | Landing page patterns: section order, call-to-action placement |
| `icons` | 105 | A curated icon list by purpose, with allowed contexts |
| `motion` | 20 | Motion presets: trigger, duration, easing, a snippet, limits |
| `app` | 32 | Interface guidelines for iOS, Android and React Native applications |

`--stack NAME` searches one of 23 tables of implementation notes, 1,355 rows in all: `angular`, `astro`, `avalonia`, `flutter`, `html-tailwind`, `javafx`, `jetpack-compose`, `laravel`, `nextjs`, `nuxt-ui`, `nuxtjs`, `pyside6-qss`, `react`, `react-native`, `shadcn`, `svelte`, `swiftui`, `threejs`, `uno`, `uwp`, `vue`, `winui`, `wpf`.

## Search

```sh
stratum-uiux search "beauty spa wellness" --domain product
stratum-uiux search "keyboard focus modal" --domain ux -n 5
stratum-uiux search "memo props" --stack react
stratum-uiux search "#2563EB" --domain colour -n 50
```

Give one table and two to five plain words about one thing. The command prints three rows unless `-n` asks for more, up to 50, best first, each with every non-empty column. `--json` prints the same rows as JSON.

- The ranking counts whole words. It knows no synonyms, corrects no spelling and does not reduce a word to its stem: `modal` finds rows that `modals` does not. The tables are written in American English, so write `color` and `optimization`.
- A query and the tables are split at every character that is not a letter, a digit or an underscore, and a single letter is dropped. `e-commerce` is therefore searched as `commerce`. The tables write "e-commerce" 26 times and "ecommerce" 3 times: search `commerce` or `e-commerce`. `ecommerce` matches nothing in the `colour`, `style` and `landing` tables.
- When nothing matches, the command exits with status 1 and names the words the table does not contain. Try other words once, then say that the catalogue has no match. Do not present general advice as a result.
- A hex value given to the colour table finds the palettes that use exactly that colour, in table order. `#2563EB` is in 41 of them; three are printed unless `-n` asks for more.
- Only rows the source marks `active` are searched. `--any-status` adds the 29 styles it marks supplemental, which are variants of another style, and the deprecated rows: 9 styles, each naming its replacement, and 71 stack notes. Every row of the `uwp` table is deprecated. Tell the member when a row you use is not active.
- Check that the top row is about the member's product and platform before using it. A high score means shared words, not fitness.

## A direction for a new interface

1. Establish the product type, the audience, the tone, the platform and the stack. Read the stack from the project (its package manifest or build files); ask if it cannot be told. Do not assume one.
2. Search `product` with the product type and industry. The row names a style, a landing pattern and a palette focus, and gives an `rtl_level`: `full` survives mirroring, `partial` needs each component checked, `caveats` means the product or style depends on reading direction.
3. Search `style` with the first style the product row names, `colour` with the product type as the row writes it, `typography` with the tone, and `landing` with the pattern the row names if there is a landing page. Take one of each. The usual search leaves supplemental styles out, and some product rows name one: in six it is the first style named, and in eight it is somewhere in the primary recommendation. If the named style is not the first result, repeat the search with `--any-status`. Four product rows name no landing pattern.
4. Search `ux` for each interaction the interface has (forms, navigation, loading, modals), `chart` for each kind of data it plots, and `icons`, `motion` or `app` where they apply.
5. Search the project's `--stack` for how to build what was chosen.
6. Write the direction down where the project keeps design decisions: the rows used, with their table and row number, and what was changed and why. The command saves nothing.

For a single question, such as which chart suits a funnel or how large a touch target must be, one search of the right table is enough.

## Before delivery

Read the [quick reference](references/quick-reference.md) for the categories the work touched, in its priority order: accessibility and touch first. For a native or mobile application also read the [application rules and checklist](references/pro-rules.md). Both are the source project's lists. Where a rule cites a standard or a platform guideline, the standard governs: check the criterion itself before stating that something conforms.

## Limits

- **No design-system generator.** The source project's script can combine several tables into one recommendation, save it as files and export design tokens. This command only searches. Combine the rows yourself, as above.
- **Contrast is not measured.** Palettes give hex pairs; measure the contrast of the pairs you use.
- **Some rows would have a page fetch from another host.** Nothing is fetched here, but code copied from these rows sends each visitor's browser, or the build, to someone else's server. All 74 font rows give import lines for `fonts.googleapis.com`. In the `threejs` stack, rows 1, 5, 35 and 51 show script tags for `cdnjs.cloudflare.com` (three of them as the example to avoid) and row 5 an import map for `cdn.jsdelivr.net`. In the `nextjs` stack, row 22 recommends `next/font/google`, which downloads from Google Fonts when the site is built. Where the project keeps its assets local, install the package or the font family from its own source instead, and check its licence.
- **Some rows describe other companies' design systems.** Seven style rows are named for one: Liquid Glass and Apple Native Experience (Apple), Material 3 Expressive (Google), Fluent 2 (Microsoft), Shopify Polaris, Adobe Spectrum and Spectrum 2. Other rows say "Apple-style", "Figma-style" or "Notion-style", and three product rows recommend Liquid Glass. These are the source project's descriptions, not those companies' guidance, and the names are their owners'. Before imitating one, read its owner's own guidelines and terms, and do not present the result as that company's.
- **Third-party libraries.** Icon rows name Phosphor icons, motion rows show GSAP calls and chart rows recommend charting libraries by name. Each library has its own licence and is not part of this skill.
- **Stack notes are dated.** Each row carries the version it applies to and the date the source checked it, and 1,177 of the 1,355 carry a documentation link. Check the current documentation before relying on a row for a newer release.
- **The catalogue is general.** It was not written for the member's users, brand or market, and nothing here has been tested with users.
