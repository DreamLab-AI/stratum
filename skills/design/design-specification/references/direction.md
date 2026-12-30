# A direction, where there is no specification

A product with no brand guidelines, no tokens and no component library still has to look like something. A direction is the smallest set of choices from which everything else can be derived: the colours and what each is for, the type, the shape and spacing of controls, and how much moves. Arriving at one is a decision like any other in [decisions](decisions.md), with more of it open.

Everything on this page not attributed to a source is **judgement**.

## What is not open

Write these down before looking at any style. They remove most of the possibilities, which is their use.

- **The task and the people.** What somebody comes to do, on what device, how often, under what conditions. A screen read once a year and a screen worked in all day want different things.
- **The content.** The real words, their real lengths, the languages and reading directions, the kinds of data. A direction chosen on placeholder text is chosen for the placeholder.
- **The standard and level worked to,** from "Before starting" in the guide. It sets the floor that [the gate](gate.md) measures.
- **The stack.** What the project builds with and what component library it has. A direction the stack cannot build is a proposal to change the stack; say so.
- **What already exists.** A name, a mark, product photographs, a colour on the packaging or the van. These are given even when nobody calls them a brand.
- **What may be used.** Which fonts, icons and images the project has a licence for, and whether assets may be fetched from another host or must be served from the project's own. A font file is somebody's licensed work.
- **What it must not be taken for.** Competitors, and any organisation the product could be mistaken for.

## References

People say what they want by pointing at something else. Use that, and keep to its limits.

- Ask what it is about the reference that they like: how much is on the screen, how strongly things contrast, how formal it is, how it moves. Write down the property, not the product.
- A reference is evidence of a preference. It is not a source of material: its marks, artwork, photographs, wording and layout belong to someone else.
- A design system published by a company has its own terms of use and its own rules about what may be called by its name. Before following one, read its owner's pages, and do not present the result as that company's. The limits section of [`ui-ux-reference`](../../ui-ux-reference/SKILL.md) lists the rows of its catalogue that describe other companies' systems.

## Candidates

Use the catalogue for raw material; it is what [`ui-ux-reference`](../../ui-ux-reference/SKILL.md) is for, and that guide has the commands in full.

```sh
stratum-uiux design-system "community library events booking"
stratum-uiux search "calm editorial" --domain style -n 5
stratum-uiux search "library" --domain colour -n 5
stratum-uiux search "quiet readable" --domain typography -n 5
```

The first assembles one candidate from the catalogue's rules. The others find alternatives to its parts. A catalogue row is a suggestion written for no product in particular: check that its product type is the member's before using it, and say which row each part came from. Run as printed with `stratum-uiux` 0.4.0, these four show why: the first takes the product for a coworking space, the first style row of the second is named for another company's design system, and the third matches the word *library* in a row for component libraries.

Make two or three candidates that differ in something nameable, as [showing options](decisions.md#showing-options) asks. Differences that change what the product is like to use, and so are worth a decision:

- **Density.** How much is on a screen before scrolling, and how much space separates it.
- **What colour does.** Whether it marks only actions and states, or also carries the identity across large areas.
- **Type.** One family in a few sizes, or a second family for headings. Which faces is a matter of what the project may use; [`typography`](../../typography/SKILL.md) covers how a web font is loaded and what stands in for it.
- **Shape.** Square or rounded controls, lines or filled areas to separate things.
- **Motion.** None beyond state changes, or transitions between views. Every candidate with motion says what it does when the reader asks for less.

### When the candidates come out alike

Three candidates that differ by a shade are one candidate. Three ways out, in the order to try them:

**Treat the product as another object.** Ask what it would be if it were not an interface, and what that object does well for the same need. Take its way of organising things and leave its looks behind.

| If it were | Take from it |
|---|---|
| a timetable | One order that everybody can predict, and alignment doing the work of lines |
| a field guide | The same few facts about each thing in the same place, so that two can be compared |
| a poster | One thing seen from a distance, and the rest for those who come closer |
| a recipe card | What is needed first, then numbered steps, readable at arm's length with the hands full |
| an instrument panel | Fixed positions, a reading known by where it is, silence while all is well |
| a letter | One voice, one column, no furniture |
| a museum label | A few words beside the thing itself, with the thing much larger |

Choose the object for the task and not for its charm: a recipe card suits a procedure and does not suit a search. Name it in the description of the candidate, so that the owner can say whether it fits. If the result looks like a picture of the object, too much was taken.

**Go to one end.** Each difference in the list above is a line with two ends. A candidate that sits in the middle of every line is what everybody has already, and choosing between two of those teaches nothing. Give each candidate one line on which it goes as far as the task and the gate allow, say which, and keep the other lines quiet so that the one can be seen. The owner may well choose something nearer the middle afterwards, and will then know why. A tool that is used all day usually earns its one end in density and not in decoration.

**Take a look the catalogue does not have.** Four that were searched for in its style table on 30 December 2026 have no row of their own. The descriptions are this skill's, in general terms, and the last column is what the gate has to be asked about first.

| Look | What makes it | Ask the gate about |
|---|---|---|
| Art deco | Symmetry, stepped and fanned geometry, fine metallic lines on a deep ground, tall capitals | The fine lines, where they carry meaning (1.4.11). Long text in capitals, which is a matter of reading and not of a criterion |
| Against the grid | Things overlap, turn or leave the column on purpose, and size does the ordering | Whether the keyboard still moves through it in the order of meaning (2.4.3), and whether the source has that order too. What it becomes at 320 CSS pixels (1.4.10) |
| Storybook | A drawn picture carries the page, with lettering of its own and uneven, warm colour | Text drawn into the picture (1.1.1). Text over the picture, whose contrast cannot be computed from two colours |
| Nordic calm | A great deal of empty space, few and pale natural colours, one weight of type, photographs of materials | Pale text on a pale ground (1.4.3), and the edges of inputs (1.4.11). How far apart the empty space puts a label and its field |

A look is a starting point for tokens, like a row of the catalogue. It names no designer to imitate: a living person's style is not a property to be specified, and "in the manner of" tells a builder nothing that a token can hold.

Write each candidate as a token file from the start, in the form of [`examples/brand.tokens.json`](../examples/brand.tokens.json). A candidate that exists only as a picture has to be reverse-engineered by whoever builds it, and its pairs cannot be measured.

## Putting them through the gate

What the product is met on may settle some of this already: [surfaces](surfaces.md) has the decisions that a dashboard, a phone, a deck and an email each need.

Before anyone sees a candidate, list its pairs and measure them as [the gate](gate.md#the-pairs) describes, and read its sizes, focus indicator and motion against the table there. Repair what fails or drop the candidate. The owner is then choosing among candidates that can all be built accessibly, and the choice can be about what they are choosing.

## Showing them

- The main task's screen in each candidate, with the real content, and one state that is not the comfortable one: an error, an empty result, the longest name.
- Each theme the product will have. A candidate drawn only in light has not been drawn in dark.
- The narrowest width in scope beside the widest.
- With each, its token file, its measured pairs and what was not checked.

With no rendering available, say so, and show the token files, the measured pairs and a description. Do not describe how a candidate looks as though it had been seen.

## Choosing

In this order. The first two are not matters of taste.

1. **The gate.** Already applied: what is on the table has passed what could be measured.
2. **The constraints above.** A candidate that needs a font the project has no licence for is not chosen and then fixed.
3. **The task.** Which candidate makes the main action easiest to find and the main content easiest to read. If people tried them, what happened; if not, whose opinion this is.
4. **What it costs** to build and to keep.
5. **Whether it is distinct** from what the product must not be taken for, and whether the owner recognises their organisation in it.

Record the choice as [the record](decisions.md#the-record) asks, the reason in the chooser's own words, and the candidates not chosen. The chosen token file becomes the specification, and from then on the first row of the guide's table applies.

## What a direction does not establish

- That people will prefer it, or do better with it. Only trying it with them shows that.
- That it is accessible. The gate measured what it lists; [`design-audit`](../../design-audit/SKILL.md) is the audit, on what gets built.
- That it is original. Nothing here searches for resemblance to an existing brand; where that matters, the owner needs someone whose job it is.
