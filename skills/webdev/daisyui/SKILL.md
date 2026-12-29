---
name: daisyui
description: "Build or review interface markup that uses daisyUI 5 component classes and themes in a Tailwind CSS 4 project: the CSS entry file, plugin options, semantic colours, built-in and custom themes, forms, dialogs and drawers. Checked by building with daisyUI 5.8.3 and Tailwind CSS 4.3.5. Not a design critique and not a guide to daisyUI 4 or earlier."
license: "AGPL-3.0-only (see NOTICE; nothing of daisyUI or Tailwind CSS is carried)"
---
# daisyUI 5 in a Tailwind CSS 4 project

daisyUI is a third-party plugin for Tailwind CSS (<https://github.com/saadeghi/daisyui>, MIT). It adds class names for components (`btn`, `card`, `modal`) and a set of colour names whose values change with a theme. This guide covers **daisyUI 5 with Tailwind CSS 4** only. Everything it shows was built on 29 December 2026 with `daisyui` 5.8.3, `tailwindcss` 4.3.5 and `@tailwindcss/cli` 4.3.5; [what was checked](references/checked.md) lists the runs, and says which statements were read in the documentation and not run. Nothing here was opened in a browser.

The skill carries no part of daisyUI. The project's own documentation, at <https://daisyui.com/docs/>, is the authority for a version other than the one above, and for the components this guide leaves out.

## 1. Find out what the project has

Do this before writing a class name. In the project's directory:

```sh
npm ls daisyui tailwindcss
grep -rn '@plugin "daisyui' --include='*.css' --exclude-dir=node_modules .
```

The first prints the installed versions, or `(empty)` when neither is installed. The second (GNU grep) finds the CSS entry file of a daisyUI 5 setup.

- **daisyUI 5 and Tailwind CSS 4:** carry on.
- **Neither installed:** say so and ask before installing anything. [Setup](references/setup.md) has the entry file and the build command.
- **daisyUI 4 or earlier** (a `tailwind.config.js` that lists `require("daisyui")` under `plugins`, or `daisyui` at 4.x in the lock file; the first sign is as daisyUI's upgrade guide describes that setup, and no such project was built here): this guide does not apply. Keep to the class names the installed version has, and do not upgrade as a side effect of another task. The class names that changed between 4 and 5 are in [components](references/components.md#names-that-changed-from-daisyui-4).
- **A `prefix` in the plugin options:** every component class in the project carries it (`d-btn` for `prefix: d-;`). The colour utilities do not. Match what is there.

## 2. Write markup

1. Choose the component by what the element does, and take its class names from [components](references/components.md) or from the project's documentation for the installed version. Do not invent a class by analogy: a name daisyUI does not have produces no CSS and no error (step 3 catches it).
2. Use the native element the component is styled for: `button` for an action, `a` for a link, `dialog` for a modal, `fieldset` and `label` for a form group. The classes style an element; they add no behaviour, no role and no label.
3. Colour with the theme's names (`bg-base-100`, `text-base-content`, `btn-primary`), and pair each surface with its content colour: `bg-primary` with `text-primary-content`. A fixed Tailwind colour such as `text-gray-800` keeps its value when the theme changes. [Themes](references/themes.md) has the names and how a theme is enabled, applied and written.
4. Give every control a name a person can read or an accessible name, every form field a label bound to it, and every error a text message. daisyUI's `validator` and `input-error` classes change a colour and nothing else.

## 3. Build, and look at the output

Run the project's own build script if it has one. With the Tailwind CLI installed in the project, the direct form is:

```sh
./node_modules/.bin/tailwindcss -i app.css -o out.css
```

Use the installed executable as shown. `npx @tailwindcss/cli` runs the same program when it is installed, and by npm's documented behaviour fetches it from the registry when it is not (not tried here).

Then confirm that each class you wrote has a rule in the output:

```sh
grep -cE '\.btn-primary([^A-Za-z0-9_-]|$)' out.css
grep -cE '\.input-bordered([^A-Za-z0-9_-]|$)' out.css
grep -cE '\.lg\\:drawer-open([^A-Za-z0-9_-]|$)' out.css
```

The pattern asks for a dot before the name and no name character after it. A bare `grep -c 'btn'` proves nothing: it also counts `d-btn`, `btn-primary` and every other name that contains the letters. In the built CSS the colon of a variant is written with a backslash (`.lg\:drawer-open`), so the pattern has two.

A count of 0 means the build emitted no rule for that name: it is misspelt, belongs to another version (`input-bordered` is a daisyUI 4 name), is excluded by the plugin options, or lacks the project's prefix. The build still exits with status 0, so the exit status alone shows nothing about class names. On the sample the three commands print 1, 0 and 5.

The sample in [`assets/sample`](assets/sample/index.html) is one page and one entry file that use every class in this guide; [setup](references/setup.md#the-sample) says how to build it in a project that has the packages.

## 4. What the build does not show

These need a rendered page and a person or a browser tool. If no browser is available, do not infer them from the source: list each as **not checked**.

- Keyboard: each control is reachable and operable, focus is visible on every theme, a modal takes focus when opened, closes on Escape and returns focus to the control that opened it, and a drawer's overlay closes it.
- Colour contrast of each surface and content pair, in every enabled theme, and of a custom theme most of all. The built-in themes were not measured here.
- Layout at narrow widths, with long labels, at 200 per cent zoom, and with the reader's preference for less motion.
- Form validation messages as a screen reader announces them.

## Report

State the installed versions, the entry file and its plugin options, the build command and its result, any class that produced no CSS, and the list above with what was checked and what was not.

## Limits

- One version. daisyUI adds and renames classes between releases; this text is true of 5.8.3.
- A selection. It shows the components most pages need, not all of them.
- No browser. Behaviour that needs one is stated from the documentation and marked so in [what was checked](references/checked.md).
- daisyUI's own repository holds a skill of the project's own, with a guide for each component. It is not carried or adapted here; [NOTICE](NOTICE) says so.
