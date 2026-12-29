# Setup: packages, entry file, options and build

Versions are those of [what was checked](checked.md): `daisyui` 5.8.3, `tailwindcss` 4.3.5, `@tailwindcss/cli` 4.3.5. Statements marked *read* come from the daisyUI documentation at the tag `v5.8.3` (commit `42c76795161d81b723988e5b7848c07697abbce0`) and were not run.

## What must be installed

daisyUI 5 is a plugin for Tailwind CSS 4. daisyUI's own installation guide at that tag says: "You must use Tailwind CSS 4 with daisyUI 5." The `daisyui` 5.8.3 package declares no peer dependency, so npm does not warn when Tailwind CSS is missing or is another major version: check with `npm ls daisyui tailwindcss`.

The three packages were installed for the check with exact versions and without running any package's install script:

```sh
npm install --save-dev --save-exact --ignore-scripts tailwindcss@4.3.5 @tailwindcss/cli@4.3.5 daisyui@5.8.3
```

That reaches `registry.npmjs.org`. Installing changes the project's `package.json` and lock file, so do it only when asked. The Tailwind CLI built CSS after an install made this way on Linux x86-64 with Node 22.23.3; `@tailwindcss/oxide` 4.3.5, which the CLI depends on, declares Node 20 or newer.

A project that builds through a bundler (Vite, PostCSS, a framework's own pipeline) installs Tailwind CSS the way that tool's guide says and does not need `@tailwindcss/cli`. Only the CLI was run here. daisyUI's documentation lists a guide for each of some three dozen frameworks and for the Tailwind standalone executable (*read*).

## The entry file

Tailwind CSS 4 is configured in CSS. The smallest entry file is two lines:

```css
@import "tailwindcss";
@plugin "daisyui";
```

Built as it stands, this enables two themes, `light` as the default and `dark` for a reader whose system asks for a dark scheme ([themes](themes.md)). There is no `tailwind.config.js` in this setup; a project that still has one with `require("daisyui")` in it is on an earlier daisyUI.

## Plugin options

Options go in braces after the plugin's name, each ended by a semicolon:

```css
@import "tailwindcss";
@plugin "daisyui" {
  themes: nord, light --default, dark --prefersdark;
  exclude: rootscrollgutter;
  logs: false;
}
```

| Option | Default (*read*, from the configuration page) | What it does | Built here |
|---|---|---|---|
| `themes` | `light --default, dark --prefersdark` | The themes to emit: a comma-separated list, `all`, or `false`. `--default` marks the theme used with no attribute; `--prefersdark` the one used when the system asks for dark | A list of three, `all` (35 themes), `false` (none) |
| `root` | `":root"` | The selector that receives the theme variables | `root: "#widget";` moved them from `:root` to `#widget` |
| `include` | empty | Emit only the named parts | `include: button, badge;` left `card` and `alert` without CSS |
| `exclude` | empty | Leave the named parts out | `exclude: checkbox, rootscrollgutter;` removed the checkbox and the `scrollbar-gutter` rule |
| `prefix` | empty | A prefix for every daisyUI component class | `prefix: d-;` gave `.d-btn` and no `.btn`, and `input.d-theme-controller` in the theme selectors; `bg-base-100` and `text-primary` kept their names |
| `logs` | `true` | Whether the build prints the daisyUI banner | `logs: false;` removed the banner line that names daisyUI 5.8.3 |

The names `include` and `exclude` accept are the file names under `packages/daisyui/src` in daisyUI's repository (*read*): `button`, `fileinput` and `radialprogress`, not always the class name.

Three things the builds showed that the documentation does not say:

- **Leave an option out to get its default.** daisyUI's configuration page prints the defaults as a block that includes the line `prefix: ;`. Built with these versions, that empty `prefix` turned the theme selectors into `:root:has(input.0theme-controller[value=dark]:checked)`, which no element matches, so a [theme switch](themes.md#switching-in-the-page) would stop working; component classes were unaffected. `prefix: "";` and no `prefix` line both built correctly. Empty `include: ;` and `exclude: ;` lines changed nothing.
- **A misspelt option name is not reported.** `colours: blue;` built with status 0 and the same output as no options.
- **A theme's colours are never written inside `themes`.** A nested block there stops the build with `Unexpected @plugin option`. A theme of your own is a second `@plugin` block ([themes](themes.md#a-theme-of-your-own)).

## Which files are scanned

Tailwind CSS emits a class only if it finds the name in a source file. With the CLI, the files under the directory the command is run from were scanned: a page added in a sibling directory of the entry file changed the output of the next build. A page outside that directory was not found (`btn-accent`, used only there, had no rule) until the entry file named its directory, relative to the entry file:

```css
@import "tailwindcss";
@plugin "daisyui";
@source "../templates";
```

A class name assembled at run time from pieces is not found, because the whole name never appears in a file: a script holding `"btn-" + kind` and no other mention gave `btn-primary` no rule. Write the names out in full.

## Building

```sh
./node_modules/.bin/tailwindcss -i app.css -o out.css
./node_modules/.bin/tailwindcss -i app.css -o out.css --minify
```

Both were run. The first prints the Tailwind version, the daisyUI banner and the time taken, and exits with status 0; the second writes the same rules on one line. `--watch` rebuilds on change (*read*, from the CLI's `--help`; not run).

## The sample

[`assets/sample`](../assets/sample/app.css) is an entry file and one page. To build it, copy the two files into an empty directory inside a project that has the three packages installed, and run the CLI from that directory, so that only the sample is scanned:

```sh
../node_modules/.bin/tailwindcss -i app.css -o out.css
```

The page links `./out.css`. Built with the versions above, each of the 144 class names in the page has a rule in `out.css`, and the output holds four themes: `nord`, `light`, `dark` and the sample's own `harbour`.

## Without a build step

daisyUI also publishes a prebuilt stylesheet for use from a CDN, with Tailwind's browser build (*read*; not run here). A page set up that way makes every visitor's browser fetch from the CDN's host, and the check in step 3 of the guide does not apply to it. Prefer the installed packages unless the project already works the other way.
