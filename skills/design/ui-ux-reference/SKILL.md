---
name: ui-ux-reference
description: "Look up interface design references offline before or during UI work, or generate a starting design system for a product. Styles, colour palettes by product type, font pairings, UX guidelines, chart types, landing page patterns, icons, motion presets, React performance rules and implementation notes for 23 technology stacks. Use to choose a visual direction or to check a UX rule; not for critiquing a finished design."
license: "AGPL-3.0-only; the two references are MIT (see NOTICE and LICENSE)"
---
# UI and UX reference lookup

`stratum-uiux` searches reference tables that are compiled into it and prints the best rows, and its `design-system` subcommand combines rows into one recommendation for a product. The tables, the method of `design-system` and the two reference files beside this guide come from the open-source UI/UX Pro Max skill ([notice](NOTICE), [licence](LICENSE)). The command reads no file and contacts nothing. It writes a file only when `design-system` is given `--output-dir`.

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
| `react` | 44 | React and Next.js performance rules: what to do, what to avoid, a good and a bad code fragment, a severity |
| `app` | 32 | Interface guidelines for iOS, Android and React Native applications |

`--stack NAME` searches one of 23 tables of implementation notes, 1,355 rows in all: `angular`, `astro`, `avalonia`, `flutter`, `html-tailwind`, `javafx`, `jetpack-compose`, `laravel`, `nextjs`, `nuxt-ui`, `nuxtjs`, `pyside6-qss`, `react`, `react-native`, `shadcn`, `svelte`, `swiftui`, `threejs`, `uno`, `uwp`, `vue`, `winui`, `wpf`.

`react` is two tables. `--domain react` searches the 44 performance rules (waterfalls, bundle size, server and client fetching, re-renders, rendering, JavaScript); `--stack react` searches the 64 active implementation notes for React. Earlier versions of this guide and of the command had no `--domain react`: it is there from `stratum-uiux` 0.3.0, and `stratum-uiux list` shows it. For a React or Next.js project search both.

## Search

```sh
stratum-uiux search "beauty spa wellness" --domain product
stratum-uiux search "keyboard focus modal" --domain ux -n 5
stratum-uiux search "memo props" --stack react
stratum-uiux search "barrel import bundle" --domain react
stratum-uiux search "#2563EB" --domain colour -n 50
```

Give one table and two to five plain words about one thing. The command prints three rows unless `-n` asks for more, up to 50, best first, each with every non-empty column. `--json` prints the same rows as JSON.

- The ranking counts whole words. It knows no synonyms, corrects no spelling and does not reduce a word to its stem: `modal` finds rows that `modals` does not. The tables are written in American English, so write `color` and `optimization`.
- A query and the tables are split at every character that is not a letter, a digit or an underscore, and a single letter is dropped. `e-commerce` is therefore searched as `commerce`. The tables write "e-commerce" 26 times and "ecommerce" 3 times: search `commerce` or `e-commerce`. `ecommerce` matches nothing in the `colour`, `style` and `landing` tables.
- When nothing matches, the command exits with status 1 and names the words the table does not contain. Try other words once, then say that the catalogue has no match. Do not present general advice as a result.
- A hex value given to the colour table finds the palettes that use exactly that colour, in table order. `#2563EB` is in 41 of them; three are printed unless `-n` asks for more.
- Only rows the source marks `active` are searched. `--any-status` adds the 29 styles it marks supplemental, which are variants of another style, and the deprecated rows: 9 styles, each naming its replacement, and 71 stack notes. Every row of the `uwp` table is deprecated. Tell the member when a row you use is not active.
- Check that the top row is about the member's product and platform before using it. A high score means shared words, not fitness.

## A design system for a new interface

```sh
stratum-uiux design-system "veterinary clinic appointments" -p "Harbour Vets"
stratum-uiux design-system "veterinary clinic appointments" -p "Harbour Vets" -f markdown
stratum-uiux design-system "financial dashboard light mode" --json
```

`design-system` does steps 2 and 3 of the next section in one call. From the product, its industry and its tone in plain words it prints a page pattern with its sections, a style, a palette of 16 colour roles with CSS variable names, a font pairing, effects, what to avoid, and a `Sources` list naming the table and row of each part. The same query always prints the same text.

1. Read the `Type` line first. The product type is found by counting shared words, and everything else follows from it: `"SaaS dashboard"` is matched to "SaaS (General)", but `"SaaS dashboard dark mode"` to "Smart Home/IoT Dashboard". If the type is wrong, change the words (name the industry, drop the generic ones) and run it again, or find the type with `search --domain product` and give its name as the query. When no type matches well enough, the command exits with status 1, names the nearest type and prints nothing to use: do not invent a recommendation in its place, and do not pass the nearest type's name back unless it really is the member's product. Synonyms and British spellings are not understood: write `dark mode`, not `darkmode`.
2. Words in the query change the result where the source's rules say so. "dark mode" or "light mode" sets the mode and the palette's surfaces; "without dark mode" is understood. "accessibility", "luxury", "data heavy" and some thirty other cues fire a rule for product types that have one. "admin", "console", "back office" and similar words mean an internal tool: blur-heavy styles are dropped and the page pattern becomes an application shell, unless the query also says "landing" or "marketing". `--json` lists the rules that fired under `activated_rules`.
3. Show the member the recommendation and what it rests on before building from it. It is a starting point from a general catalogue. Where the project has tokens or brand rules, they replace the matching parts.
4. To look further at a part, search its table with the name the `Sources` list gives, or search for alternatives as the next section describes.

**Saving it.** Only when the member wants the files, and only into the project folder they name:

```sh
stratum-uiux design-system "veterinary clinic appointments" -p "Harbour Vets" -o .
stratum-uiux design-system "veterinary clinic appointments" -p "Harbour Vets" -o . --page "Appointments"
```

The first writes `design-system/harbour-vets/MASTER.md` under the folder given to `-o`, which must exist: the recommendation with spacing, shadow and component specifications. The second adds `pages/appointments.md` beside it, notes for one page that override the master file, and leaves `MASTER.md` alone. The command prints each file it wrote or kept.

- An existing file is never overwritten. The command refuses and names the file. Read that file, tell the member what would be lost, and give `--replace` only if they agree. `--replace` with `--page` rewrites the page file only. A read-only file is not replaced at all: do not change its permissions to get round that without asking.
- A project or page name becomes a folder or file name: lower case, spaces as hyphens. A name with a slash, `..`, a leading dot or hyphen, a trailing dot or other punctuation is refused, as are the names Windows keeps for devices (`con`, `nul`, `com1`) and a symbolic link anywhere below the folder. Do not work around a refusal by writing the file yourself somewhere else; choose a plain name.
- Without `-p` the query names the project and its folder.
- When building a page later, read `pages/<page>.md` if it exists and `MASTER.md` for everything it does not override.
- A saved file is the catalogue's suggestion at the time, not a decision. Edit it as decisions are made; the command will not overwrite the edits.

## A direction by hand

Use this when `design-system` picks the wrong product type, when the project already has part of a design system, or to see alternatives to one part.

1. Establish the product type, the audience, the tone, the platform and the stack. Read the stack from the project (its package manifest or build files); ask if it cannot be told. Do not assume one.
2. Search `product` with the product type and industry. The row names a style, a landing pattern and a palette focus, and gives an `rtl_level`: `full` survives mirroring, `partial` needs each component checked, `caveats` means the product or style depends on reading direction.
3. Search `style` with the first style the product row names, `colour` with the product type as the row writes it, `typography` with the tone, and `landing` with the pattern the row names if there is a landing page. Take one of each. The usual search leaves supplemental styles out, and some product rows name one: in six it is the first style named, and in eight it is somewhere in the primary recommendation. If the named style is not the first result, repeat the search with `--any-status`. Four product rows name no landing pattern.
4. Search `ux` for each interaction the interface has (forms, navigation, loading, modals), `chart` for each kind of data it plots, and `icons`, `motion` or `app` where they apply.
5. Search the project's `--stack` for how to build what was chosen, and for React or Next.js also `--domain react` for what makes it slow.
6. Write the direction down where the project keeps design decisions: the rows used, with their table and row number, and what was changed and why. `search` saves nothing.

For a single question, such as which chart suits a funnel or how large a touch target must be, one search of the right table is enough.

## Before delivery

Read the [quick reference](references/quick-reference.md) for the categories the work touched, in its priority order: accessibility and touch first. For a native or mobile application also read the [application rules and checklist](references/pro-rules.md). Both are the source project's lists. Where a rule cites a standard or a platform guideline, the standard governs: check the criterion itself before stating that something conforms.

## Limits

- **The design system is assembled, not designed.** `design-system` matches words and applies the source's fixed rules. It does not know the member's users or brand, and a wrong product type gives a confident wrong answer. It exports no design tokens (from version 0.5.0 `stratum-uiux tokens FILE` checks a token file written by hand, and [`design-specification`](../design-specification/references/tokens.md) says how to write one), renders no preview and has none of the source script's "design dials". Its page files are thin.
- **Some looks are not in it.** The style table has no row of its own for art deco, a layout against the grid, a storybook manner or a Nordic one, and a search for one of them returns something else or nothing. [`design-specification`](../design-specification/references/direction.md#when-the-candidates-come-out-alike) describes those four.
- **Contrast is not measured.** Palettes give hex pairs; measure the contrast of the pairs you use. From version 0.4.0 the command does that for hex colours: `stratum-uiux contrast '#5f6b7a #ffffff'` prints the WCAG 2.2 ratio and whether it reaches 4.5:1 and 3:1. No palette in the tables was measured with it. That holds for `design-system` too, and most of all when its output says the palette was derived for dark or light: the surfaces were replaced with a fixed set and the brand colours kept.
- **Some rows would have a page fetch from another host.** Nothing is fetched here, but code copied from these rows sends each visitor's browser, or the build, to someone else's server. All 74 font rows give import lines for `fonts.googleapis.com`, and every `design-system` result repeats one, with a sentence saying so. In the `threejs` stack, rows 1, 5, 35 and 51 show script tags for `cdnjs.cloudflare.com` (three of them as the example to avoid) and row 5 an import map for `cdn.jsdelivr.net`. In the `nextjs` stack, row 22 recommends `next/font/google`, which downloads from Google Fonts when the site is built. Where the project keeps its assets local, install the package or the font family from its own source instead, and check its licence.
- **Some rows describe other companies' design systems.** Seven style rows are named for one: Liquid Glass and Apple Native Experience (Apple), Material 3 Expressive (Google), Fluent 2 (Microsoft), Shopify Polaris, Adobe Spectrum and Spectrum 2. Other rows say "Apple-style", "Figma-style" or "Notion-style", and three product rows recommend Liquid Glass, which `design-system` then gives as the style for luxury e-commerce, luxury brands and hotels, with that row's words about Apple platforms. These are the source project's descriptions, not those companies' guidance, and the names are their owners'. Before imitating one, read its owner's own guidelines and terms, and do not present the result as that company's.
- **The React performance rules are a shortened copy of someone else's.** Rows 1 to 42 of the `react` domain are the source project's one-line summaries of Vercel's React Best Practices, and rows 43 and 44 follow pages of the React documentation; `stratum-uiux source` prints the credit and the licences. Where a row matters, read the full rule or the page it comes from: a line cannot carry the conditions the original states, and the rules date from January 2026. Do not present a row as Vercel's or the React team's wording. The fragments name libraries (lucide-react, SWR, better-all, an LRU cache, `@vercel/analytics`) as examples, not as recommendations for the project.
- **Third-party libraries.** Icon rows name Phosphor icons, motion rows show GSAP calls and chart rows recommend charting libraries by name. Each library has its own licence and is not part of this skill.
- **Stack notes are dated.** Each row carries the version it applies to and the date the source checked it, and 1,177 of the 1,355 carry a documentation link. Check the current documentation before relying on a row for a newer release.
- **The catalogue is general.** It was not written for the member's users, brand or market, and nothing here has been tested with users.
