# What was checked

On 29 December 2026, by the author of this guide, on Linux x86-64 with Node 22.23.3 and npm 10.9.9.

## Versions

Read from `registry.npmjs.org` that day:

| Package | Version built | Published | Licence | Tag |
|---|---|---|---|---|
| `daisyui` | 5.8.3 | 26 November 2026 | MIT | `latest` |
| `tailwindcss` | 4.3.5 | 6 November 2026 | MIT | `latest` |
| `@tailwindcss/cli` | 4.3.5 | 6 November 2026 | MIT | `latest` |

The registry records commit `42c76795161d81b723988e5b7848c07697abbce0` for `daisyui` 5.8.3, which is the tag `v5.8.3` of <https://github.com/saadeghi/daisyui>. The documentation was read in that repository at that commit, not on the website.

The packages were installed into an empty directory with `npm install --save-dev --save-exact --ignore-scripts`, so no package's install script ran. `npm ls daisyui tailwindcss` then listed the three versions above; in a directory with nothing installed it printed `(empty)` and exited with status 1.

## Built

Every build was `./node_modules/.bin/tailwindcss -i app.css -o out.css`, run from a directory that held only the entry file and the page being tested. All exited with status 0 unless noted. A class "has a rule" when the output holds a selector with that class.

| What | Result |
|---|---|
| The sample, `assets/sample` | All 144 class names in the page have a rule. Themes in the output: `nord`, `light`, `dark`, `harbour` |
| Every HTML example in `SKILL.md` and the references | All 106 class names are in the sample page and have a rule there |
| The other class names in `references/components.md` (its tables and notes), in a second page | All have a rule |
| Every CSS example in the references that begins with `@import` (seven) | Each built, with the sample page beside it |
| The two-line entry file | Two themes. `light` on `:where(:root)` and `[data-theme=light]`; `dark` on `:root:not([data-theme])` inside `@media (prefers-color-scheme: dark)`, and on `[data-theme=dark]`. Each theme also on `:root:has(input.theme-controller[value=NAME]:checked)` |
| `themes: all;` | 35 themes |
| `themes: false;` | No theme rule |
| `include: button, badge;` with `root: "#widget";` | `btn` and `badge` have rules, `card` and `alert` none; theme variables on `#widget` |
| `prefix: d-;` with `exclude: checkbox, rootscrollgutter;` and `logs: false;` | `.d-btn` and no `.btn`; no rule for `d-checkbox`; `d-toggle` has one; `bg-base-100` and `text-primary` unprefixed; `input.d-theme-controller` in the theme selectors; no `scrollbar-gutter`; no banner line |
| `prefix: ;` (empty, as in the documentation's block of defaults) | `input.0theme-controller` in every theme selector; `.btn` unaffected. `prefix: "";` built correctly |
| An option name that does not exist (`colours: blue;`) | Status 0, output identical to no options |
| A theme block nested inside `themes` | Status 1, `Unexpected @plugin option` |
| A new theme with `name` and two colours | Its rule holds `color-scheme: normal` and those two variables |
| A `@plugin "daisyui/theme"` block named `dark` with `prefersdark: true` and one colour | A second pair of `dark` rules after the first, inside `@media (prefers-color-scheme: dark)` and on `[data-theme="dark"]`, each with the theme's other values and the new accent. Without `prefersdark: true`, only the `[data-theme="dark"]` rule |
| `@custom-variant dark (&:where([data-theme=dark], [data-theme=dark] *));` | `dark:p-6` emitted as `.dark\:p-6:where([data-theme=dark], [data-theme=dark] *)`; without the line, inside `@media (prefers-color-scheme: dark)` |
| daisyUI 4 names: `input-bordered`, `select-bordered`, `file-input-bordered`, `form-control`, `label-text`, `label-text-alt`, `btm-nav`, `btm-nav-active`, `card-bordered`, `card-compact`, `tabs-bordered`, `tabs-lifted`, `tabs-boxed`, `btn-group`, `input-group`, and `active`, `focus` and `hover` as bare classes | None has a rule. `.disabled` appears only inside `:not()` in the menu's selectors |
| A page outside the working directory, with and without `@source` | `btn-accent`, used only there: no rule without the line, a rule with it |
| A class assembled in a script (`"btn-" + kind`) | No rule for `btn-primary` |
| `--minify` | Status 0, one line of output |
| Empty `include: ;` and empty `exclude: ;` | Output identical to no options |
| A page added in a sibling directory of the entry file, with the CLI run from their parent | `btn-accent`, used only in that page: no rule before the page existed, a rule after |
| The three commands of the guide's step 3 (a dot before the name, no name character after), with GNU grep 3.8 and with the harness's `grep`, on the sample: `btn-primary`, `input-bordered`, `lg:drawer-open` | 1, 0 and 5 |
| The same anchored check under `prefix: d-;`, for `btn` and for `d-btn`, beside a bare `grep -c 'btn'` | 0 and 23; the bare pattern prints 86 |
| The same anchored check for the old bare class `active`, and for `sm:modal-middle` on the sample, beside a bare `grep -c 'active'` | 0 and 2; the bare pattern prints 15 on the page of daisyUI 4 names |

## Inspected in the built CSS

Read in the sample's `out.css`, not seen working:

- The tooltip's rule shows its text for `.tooltip:hover` and `.tooltip:has(:focus-visible)`.
- The skeleton's `animation` and the spinner's animated image are inside `@media (prefers-reduced-motion: no-preference)`.
- `.card` sets no background; `.card-sm` changes the body's padding and font size; `.dock` is `position: fixed` at the bottom.

## Read, not run

- That daisyUI 5 needs Tailwind CSS 4: the quoted sentence in [setup](setup.md). No build with Tailwind CSS 3 was tried.
- The defaults of the plugin options, the meaning of each colour name and of the `--radius-*`, `--size-*`, `--depth` and `--noise` variables, and the names `include` and `exclude` accept.
- The daisyUI 4 to 5 changes, from the upgrade guide. What was run is only that the old names emit nothing in 5.8.3.
- Everything about behaviour in a browser: that `validator` shows its hint, that a `modal-backdrop` form closes a dialog, that a drawer's labels open and close it, that `theme-controller` switches the theme. The selectors that would do it are in the built CSS; nobody watched them work.
- `--watch`, the CDN stylesheet, every bundler and framework integration, the Tailwind standalone executable.

## Not checked at all

- Any rendering: appearance, focus rings, contrast in any theme, layout at any width, motion. The sample's CSS mentions `prefers-reduced-motion` 31 times; what that covers was not examined.
- Accessibility of the sample page with assistive technology. Its labels, names and roles were written with care and tested by nobody.
- Other versions, other platforms, and Windows paths in `@source`.
