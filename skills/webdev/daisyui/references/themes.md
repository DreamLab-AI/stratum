# Colours and themes

Built with `daisyui` 5.8.3 and `tailwindcss` 4.3.5 unless marked *read* ([what was checked](checked.md)).

## Colour names

A theme gives a value to twenty colour names. Each is a CSS variable (`--color-primary`), so one class shows a different colour under each theme.

| Surface | Its content colour | Meant for (*read*, daisyUI's colour guide) |
|---|---|---|
| `base-100`, `base-200`, `base-300` | `base-content` | The page and its raised or sunken areas |
| `primary` | `primary-content` | The main brand colour |
| `secondary` | `secondary-content` | A second brand colour |
| `accent` | `accent-content` | An accent |
| `neutral` | `neutral-content` | Dark, unsaturated areas |
| `info`, `success`, `warning`, `error` | `info-content`, `success-content`, `warning-content`, `error-content` | Messages of each kind |

They are used like any Tailwind colour, in a utility or through a component's own modifier:

```html
<div class="rounded-box bg-primary p-4 text-primary-content">Primary</div>
<div class="rounded-box bg-neutral p-4 text-neutral-content">Neutral</div>
<div class="rounded-box border border-base-300 bg-base-100 p-4 text-base-content">Base</div>
```

Rules that follow from how the names work:

- Put content on a surface in that surface's content colour. `text-primary-content` on `bg-primary` is a pair the theme's author chose together; `text-white` on `bg-primary` is a guess that one theme can break.
- A fixed colour (`text-gray-800`, `bg-white`) does not change with the theme. Use one only for something that must look the same everywhere, and check it on every enabled theme.
- A pair being chosen together does not mean it was measured. No theme's contrast was measured for this guide: measure the pairs you use, in each theme you enable.

## Which themes are emitted

Only enabled themes are in the output. With no options there are two, `light` as the default and `dark` for a dark system setting.

In the built CSS, the default theme's variables are set on `:root` and on `[data-theme=light]`. The `--prefersdark` theme is set inside `@media (prefers-color-scheme: dark)` on `:root:not([data-theme])`, and on `[data-theme=dark]`. So the system's preference chooses between the two only while the root element has no `data-theme` attribute; once the attribute is there, it decides.

To enable more, list them. `themes: all;` enables every built-in theme, 35 in this version, and `themes: false;` none:

```css
@import "tailwindcss";
@plugin "daisyui" {
  themes: nord, light --default, dark --prefersdark;
}
```

The order of the list does not matter to which theme is the default; the two flags decide that. Built this way, `nord` is in the output and is used only where `data-theme="nord"` is set.

The 35 names, as the build emitted them: `abyss`, `acid`, `aqua`, `autumn`, `black`, `bumblebee`, `business`, `caramellatte`, `cmyk`, `coffee`, `corporate`, `cupcake`, `cyberpunk`, `dark`, `dim`, `dracula`, `emerald`, `fantasy`, `forest`, `garden`, `halloween`, `lemonade`, `light`, `lofi`, `luxury`, `night`, `nord`, `pastel`, `retro`, `silk`, `sunset`, `synthwave`, `valentine`, `winter`, `wireframe`.

## Applying a theme

Set `data-theme` on the root element for the whole page, or on any element for that element and what it contains. Themes nest:

```html
<section data-theme="harbour" class="rounded-box bg-base-100 p-4 text-base-content">
  <button class="btn btn-primary">The custom theme</button>
  <div data-theme="nord" class="rounded-box bg-base-100 p-4">
    <button class="btn btn-primary">A built-in theme inside it</button>
  </div>
</section>
```

A `data-theme` that names a theme the build did not enable matches no theme's rule, and nothing warns of it. Check the name against the entry file.

The attribute sets variables; it does not paint anything. An element shows its theme's surface only if it also has a background class such as `bg-base-100`.

### Switching in the page

A checkbox or radio input with the class `theme-controller` switches the page to the theme named in its `value` while it is checked. The build emits the selector `:root:has(input.theme-controller[value=dark]:checked)` beside `[data-theme=dark]` for each enabled theme:

```html
<label class="label">
  Dark
  <input type="checkbox" value="dark" class="toggle theme-controller" />
</label>
```

This is CSS only: the choice is gone when the page reloads. Keeping it needs a script that stores the choice and sets `data-theme` on the root element, which is the project's own code. Whether the switch behaves in a browser was not checked here.

## A theme of your own

A new theme is a second `@plugin` block, after the first:

```css
@import "tailwindcss";
@plugin "daisyui";
@plugin "daisyui/theme" {
  name: "harbour";
  default: false;
  prefersdark: false;
  color-scheme: light;

  --color-base-100: oklch(98% 0.01 230);
  --color-base-200: oklch(95% 0.015 230);
  --color-base-300: oklch(90% 0.02 230);
  --color-base-content: oklch(24% 0.03 240);
  --color-primary: oklch(45% 0.13 245);
  --color-primary-content: oklch(98% 0.01 245);
  --color-secondary: oklch(55% 0.1 195);
  --color-secondary-content: oklch(98% 0.01 195);
  --color-accent: oklch(75% 0.15 75);
  --color-accent-content: oklch(22% 0.04 75);
  --color-neutral: oklch(32% 0.03 240);
  --color-neutral-content: oklch(96% 0.01 240);
  --color-info: oklch(62% 0.13 235);
  --color-info-content: oklch(18% 0.03 235);
  --color-success: oklch(62% 0.15 150);
  --color-success-content: oklch(18% 0.03 150);
  --color-warning: oklch(80% 0.15 85);
  --color-warning-content: oklch(22% 0.04 85);
  --color-error: oklch(58% 0.2 25);
  --color-error-content: oklch(98% 0.01 25);

  --radius-selector: 0.5rem;
  --radius-field: 0.25rem;
  --radius-box: 0.5rem;
  --size-selector: 0.25rem;
  --size-field: 0.25rem;
  --border: 1px;
  --depth: 0;
  --noise: 0;
}
```

- `name` is what `data-theme` uses. `default: true` makes it the theme with no attribute, `prefersdark: true` the one for a dark system setting, and `color-scheme` tells the browser whether its own controls should be light or dark.
- **Define every variable.** For a new name nothing is inherited: a block with only `name` and two colours was built, and its rule held those two colours and `color-scheme: normal`, so every other colour would fall through to whatever theme surrounds the element.
- The values above are an example made for this guide and were **not** measured for contrast. daisyUI's documentation says a colour may be written in any CSS colour syntax (*read*); only `oklch()` values were built.
- The three `--radius-*` variables round selectors (checkbox, toggle, badge), fields (button, input, select, tab) and boxes (card, modal, alert); `--size-selector` and `--size-field` scale the first two groups; `--border` is the border width; `--depth` and `--noise` switch a shading and a grain effect on with `1` (*read*, from the comments in daisyUI's theme example).

To change a built-in theme, use its name and give only what changes. This was built: the output gained a second pair of rules for `dark`, after the first, one inside `@media (prefers-color-scheme: dark)` and one on `[data-theme="dark"]`, each with the theme's other values and the new `--color-accent`. Repeat the flag the theme had (`prefersdark: true` here): built without it, only the `[data-theme="dark"]` rule took the new value, and a reader who gets `dark` from the system setting kept the old accent.

```css
@import "tailwindcss";
@plugin "daisyui";
@plugin "daisyui/theme" {
  name: "dark";
  prefersdark: true;
  --color-accent: oklch(75% 0.15 75);
}
```

## Tailwind's `dark:` variant

Without more, `dark:` follows the system setting (`@media (prefers-color-scheme: dark)`) and knows nothing of `data-theme`, so it can disagree with the theme on screen. Colour names from the theme need no `dark:` at all. Where a utility other than a colour must change with a dark theme, tie the variant to that theme in the entry file:

```css
@import "tailwindcss";
@plugin "daisyui" {
  themes: nord, light --default, dark --prefersdark;
}
@custom-variant dark (&:where([data-theme=dark], [data-theme=dark] *));
```

With that line, `dark:p-6` was emitted as `.dark\:p-6:where([data-theme=dark], [data-theme=dark] *)`. It then applies only where the attribute is set: a reader who gets the dark theme from the system setting alone, with no attribute on the root element, does not match it.
