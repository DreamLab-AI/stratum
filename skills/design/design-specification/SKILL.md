---
name: design-specification
description: "Build or restyle an interface to a written design specification: find the brand rules and design tokens a project already has, write the missing ones as a token file in the Design Tokens format, have each open decision agreed by the person who owns it before building, and hold every option to an accessibility gate before it is offered. Covers the case with no specification, where two or three directions are shown on real content and the chosen one is written down, and the decisions that a dashboard, a phone or mobile app screen, a deck and an email each need. Not a catalogue of styles, not an audit of a finished interface and not a guide to one component library."
license: "AGPL-3.0-only (see NOTICE)"
---
# Design specification

A design specification is what an interface is built to: the values it may use, the names those values go by, the rules for using them, and a record of who agreed to each. Some projects have one in full, as brand guidelines and a token file. Most have part of one. Some have none, and the first job is to arrive at one.

This skill covers three things in order: reading what the project already has, settling what it does not, and building only from what was settled. It holds every proposal to an accessibility gate before anyone is asked to choose, because an option that cannot be built accessibly is not an option.

It does not supply styles, palettes or font pairings: [`ui-ux-reference`](../ui-ux-reference/SKILL.md) has a catalogue of those and a generator, and this skill uses both. It does not audit a finished interface: [`design-audit`](../design-audit/SKILL.md) does. The detail of type is in [`typography`](../typography/SKILL.md), and the conduct of an AI assistant towards the person using it in [`relationship-design`](../relationship-design/SKILL.md). How one component library or one browser feature works is the business of the skills `daisyui` and `modern-web-guidance` in the module `webdev`, where that module is installed.

## Before starting

Write these down; they head the specification or the change to it.

1. **Who decides.** The person or body that owns the brand or the design system, and who in this conversation can say yes for them. If nobody can, every decision below is recorded as proposed and none as agreed.
2. **What is given.** Brand guidelines, a token file, a theme in the build configuration, a component library, a design system the organisation is required to use. Give the path or address and the version of each.
3. **The standard and level worked to.** If nobody has said, write *none stated* and give each criterion with its level, so that the owner can decide.
4. **Where it runs.** Platforms, themes (light, dark, forced colours), languages and reading directions.
5. **The evidence available.** Source only, or a rendering you can drive. This decides how much of [the gate](references/gate.md) can be run.

## Which case this is

| What the project has | What to do | Read |
|---|---|---|
| **A specification.** Guidelines and tokens that cover the work in hand | Follow it. Use its names, add no value of your own, and report anything in it that fails the gate to its owner | [Tokens](references/tokens.md), [the gate](references/gate.md) |
| **Part of one.** Tokens with gaps, or guidelines with no tokens, or a component the library lacks | Write down what is there, list what is open, and settle each open point with the owner | [Tokens](references/tokens.md), [decisions](references/decisions.md) |
| **None.** | Arrive at a direction, have it chosen, and write it down. From then on it is the first case | [A direction](references/direction.md) |

Find out which by reading the project, not by asking first: [where a project keeps its values](references/tokens.md#where-a-project-keeps-its-values) lists the places to look.

## The work, in order

1. **Read what is given.** List the values in use and the names they go by. Where the project has no token file, write one from what its style sheets and guidelines already say, changing nothing: [`examples/brand.tokens.json`](examples/brand.tokens.json) shows the form, and [tokens](references/tokens.md) the rules of the format and the command that checks them.
2. **List what is open.** Anything the work needs that the specification does not settle: a role with no value, a state with no rule, a component that is not in the library, a theme that was never drawn. [Surfaces](references/surfaces.md) lists what a dashboard, a screen on a phone, a deck and an email leave open when the specification was written for something else.
3. **Settle each open point.** [Decisions](references/decisions.md) says which need the owner's yes and which do not, how to show options, and what the record of a decision holds. Where there is no specification at all, [a direction](references/direction.md) comes first.
4. **Run the gate on every option before showing it,** and again on what was built. [The gate](references/gate.md) ties each kind of token to the WCAG 2.2 criterion that bears on it and says what can be measured without a browser.
5. **Build from the names.** A component uses a role, never a raw value and never a palette value that has a role. A value the build needs and the specification lacks goes back to step 2; it is not typed in.
6. **Say what was not checked.** Always: nothing was tested with the people who will use it, unless it was.

## Rules that do not bend

- **No silent decisions.** A choice of colour, typeface, layout or motion that the specification does not settle is shown and recorded before it is built on. Applying a token that exists is not a decision.
- **No silent departures.** Where the specification is wrong, say so to its owner with the evidence. Do not quietly correct it and do not quietly follow it.
- **An option that fails the gate is not offered.** Repair it first or leave it out. Do not show it with a warning attached.
- **A reference is not a source of material.** What a person likes about another product is evidence of what they want. Its marks, artwork, text and layout are somebody else's.
- **Never claim conformance.** The gate reports what was measured and what was not. It does not say that an interface meets, passes or conforms to a standard.

## Limits

- Nothing in this skill was tested with users, and no interface has been built by this method.
- The Design Tokens format is a report of a W3C Community Group, not a W3C standard, read in its version of 28 October 2025. Tools differ in how much of it they read.
- The sources on how to decide are two governments' guidance for public services, read on 29 December 2026 and applied here to any product, which is a reading. No research on how design alternatives are best compared was reviewed.
- The gate is a selection of WCAG 2.2 by the kind of token each criterion bears on. It is not an audit and it sees nothing that needs a rendered interface unless one is available.
- No design system's own rules are reproduced here. Where the project must follow one, that system's documentation governs.
