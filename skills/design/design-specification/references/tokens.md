# Tokens

The values of a specification, and the names they go by. [Sources](sources.md) has each document cited here with its date, address and terms; quotations are in quotation marks and are from those documents as fetched on 29 December 2026.

## What a token is

The Design Tokens Format Module 2025.10 defines it in section 3.1: "A (Design) Token is information associated with a human readable name, at minimum a name/value pair." The U.S. Web Design System describes the same thing from the other side, as a deliberate narrowing: its tokens are "a limited set of discrete options". The point of both is that a component is built from a short list of named choices and not from whatever value suited the day.

The Format Module is a Final Community Group Report of 28 October 2025. Its status section says: "It is not a W3C Standard nor is it on the W3C Standards Track." It also says "This specification is considered stable." Treat it as a file format that several tools read, not as a requirement on anybody.

## Where a project keeps its values

Look in all of these before concluding that a project has no specification.

- A token file. The format recommends the extensions `.tokens` and `.tokens.json` (section 4.2); older files may have any name.
- Custom properties in a style sheet (`--name: value`), which CSS Custom Properties for Cascading Variables Module Level 1 defines.
- Variables or a theme block in whatever the project builds its styles with, and the configuration of its component library.
- A file saved by `stratum-uiux design-system` under `design-system/`, where [`ui-ux-reference`](../../ui-ux-reference/SKILL.md) was used before. That file is a catalogue's suggestion until somebody agreed to it.
- Brand guidelines as a document or a page. They state rules that no token file holds: which colour may sit on which, what must not be altered, what clear space a mark needs.
- The components themselves. The colour and font-size inventories of [`design-audit`](../../design-audit/references/source-checks.md) print every value in use with its count. A value used two hundred times is part of the specification whether or not anyone wrote it down.

Record what was found and where. Where two of these disagree, that is an open point for the owner, not something to resolve by picking the newer file.

## Two layers: values and roles

A specification that can be followed has two kinds of name.

- **Values.** The palette, the steps of the spacing scale, the font sizes. Named for what they are.
- **Roles.** What a component may use: the colour of body text, the edge of an input, the smallest size of a pointer target. Named for what they are for, and each defined as a reference to a value.

The format supports this directly. Section 3.8: "A design token's value can be a reference to another token." Section 7.1.1 gives the syntax, a path in curly braces such as `{palette.ink-900}`, and its limit: "Curly brace references can ONLY target complete tokens".

The GOV.UK Design System states the rule for its own colours in two sentences that apply to any system with roles: "Do not copy the specific hexadecimal (hex) colour values." and "Only use the variables in the context they’re designed for." The first is why a component names a role and not a value: when the value changes, the component follows. The second is why a role for an error message is not borrowed because something else happens to need red.

Design systems published by companies arrange their tokens in the same two or three layers under their own names. IBM's Carbon, Google's Material Design 3 and Apple's Human Interface Guidelines are named here and not quoted; [sources](sources.md#named-and-not-quoted) says why. Where a project follows one of them, read that system's own pages and use its names.

## Writing a token file

These are the rules of the format that a hand-written file most often breaks. Section numbers are those of the Format Module unless the Color Module is named.

| Rule | Where |
|---|---|
| "An object with a $value property is a token." Anything else with children is a group | 5.1 |
| "Token names are case-sensitive", and the format warns that names differing only in case collide once a tool converts them | 5.1 |
| "token and group names MUST NOT begin with the $ character", and a name may not contain `{`, `}` or `.` | 5.1.1 |
| Every token has a type: set with `$type`; failing that, the type of the token it references; failing that, inherited from the nearest group that sets one. "Tools MUST NOT attempt to guess the type of a token by inspecting the contents of its value." | 5.2.2 |
| "Groups are arbitrary and tools SHOULD NOT use them to infer the type or purpose of design tokens." A group named `error` means nothing to a tool | 3.7 |
| A colour is an object with `colorSpace` and `components`, and optionally `alpha` and a `hex` fallback. "If omitted, the alpha value of the color MUST be assumed to be 1 (fully opaque)." | Color Module, 4.1 |
| A `dimension` is an object with a `value` and a `unit`, and the unit is `px` or `rem` | 8.2 |
| A `duration` is an object with a `value` and a `unit`, and the unit is `ms` or `s` | 8.5 |
| `$description` is a plain string. Use it for the rule that goes with the token | 5.2.1 |
| `$deprecated` is `true`, `false` or a string that gives the reason | 5.2.4 |
| Data of one's own goes under `$extensions`, under a key that will not clash with another tool's. "Tools that process design token files MUST preserve any extension data they do not themselves understand." | 5.2.3 |

A small complete file:

```json
{
  "palette": {
    "$type": "color",
    "ink-900": {
      "$value": { "colorSpace": "srgb", "components": [0.078, 0.125, 0.169], "hex": "#14202b" }
    },
    "paper-0": {
      "$value": { "colorSpace": "srgb", "components": [1, 1, 1], "hex": "#ffffff" }
    }
  },
  "role": {
    "text": {
      "$type": "color",
      "default": {
        "$value": "{palette.ink-900}",
        "$description": "Body text and headings."
      }
    },
    "surface": {
      "$type": "color",
      "page": { "$value": "{palette.paper-0}" }
    },
    "control": {
      "min-size": {
        "$type": "dimension",
        "$value": { "value": 2.75, "unit": "rem" }
      }
    }
  }
}
```

[`examples/brand.tokens.json`](../examples/brand.tokens.json) is a fuller one: seven colour values, and roles for text, surfaces, borders, the primary action, the focus indicator, control size, spacing, type and motion, thirty tokens in all. It is made up, it is not a recommendation, and its focus indicator is the way it is because of a failure that [the gate](gate.md#an-example) found in its first draft.

**Check the file with a tool that reads the format.** A JSON parser shows only that it is JSON. From version 0.5.0 the command of [`ui-ux-reference`](../../ui-ux-reference/SKILL.md) holds a file to the rules in the table above and to those of each type, and names the section for every error:

```sh
stratum-uiux tokens brand.tokens.json
```

It exits 0 when it found no error, 1 when it found one, and 2 when it could not check. It does not read two parts of the format, `$extends` and JSON Pointer references with `$ref`, and refuses a file that has either, so for such a file use another tool. `stratum-uiux tokens --help` has its limits.

Section 3.4 of the Format Module names two translation tools as examples, Style Dictionary and Terrazzo. Both files here were checked with the second, version 2.11.0, which reported no error, and later with `stratum-uiux` 0.5.0, which reported none either. A tool's silence is not the format's approval, though. With its settings as installed, that version stopped at a reference to a missing token and at a duration in an unknown unit, and it passed three files that the format forbids: a token with no type, a dimension in `em`, and a name with a full stop in it. `stratum-uiux tokens` reports all three as errors. So read the table above as well as running a tool. None of the three is needed by this skill. Use the one the project already has beside the command above, and where there is neither say that the file was not checked.

**What the format does not hold.** It has no field for which colour may sit on which, for the contrast a pair must reach, or for who agreed to a value. Put the rule of use in `$description`, keep the pairs in the list that [the gate](gate.md#the-pairs) measures, and keep agreement in [the decision record](decisions.md#the-record).

**Themes.** One file per theme with the same role names is the simplest arrangement and the one used here: a dark theme changes what `role.text.default` refers to, never the name. The group's Resolver Module, of the same date, describes a way to hold several contexts together; it was not read for this skill.

## From tokens to a style sheet

On the web the roles usually arrive as custom properties. A component then reads only role names:

```css
:root {
  --palette-ink-900: #14202b;
  --palette-paper-0: #ffffff;
  --palette-brand-600: #0b5c7a;
  --role-text-default: var(--palette-ink-900);
  --role-surface-page: var(--palette-paper-0);
  --role-action-primary-background: var(--palette-brand-600);
  --role-action-primary-text: var(--palette-paper-0);
  --role-focus-ring: var(--palette-ink-900);
  --role-focus-gap: var(--role-surface-page);
  --role-control-min-size: 2.75rem;
  --role-motion-quick: 150ms;
}

.button-primary {
  min-block-size: var(--role-control-min-size);
  min-inline-size: var(--role-control-min-size);
  color: var(--role-action-primary-text);
  background-color: var(--role-action-primary-background);
  transition: background-color var(--role-motion-quick);
}

.button-primary:focus-visible {
  outline: 3px solid var(--role-focus-ring);
  outline-offset: 2px;
  box-shadow: 0 0 0 2px var(--role-focus-gap);
}

@media (prefers-reduced-motion: reduce) {
  :root {
    --role-motion-quick: 0ms;
  }
}
```

The media feature `prefers-reduced-motion` is defined in Media Queries Level 5, a Working Draft; the same draft defines `prefers-color-scheme` and `forced-colors`, which a theme answers in the same way, by changing what a role refers to. A specification says what a rule asks a browser to do. What each browser does with it was not tested for this skill.

How to write a theme for one component library is that library's business. For daisyUI and Tailwind CSS the skill `daisyui` in the module `webdev` has it.

## Reading somebody else's token file

- Resolve every reference before judging a value: a role may pass through two or three names.
- A token marked `$deprecated` is not to be used in new work. If the work needs it, that is an open point.
- Do not rename, reorder or reformat a file that a design tool writes, and keep every `$extensions` entry. The file is that tool's as much as the project's.
- Count the values that the components use and the file does not hold. Each is either a missing token or a mistake, and the owner says which.
