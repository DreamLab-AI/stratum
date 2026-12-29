# Annotated screenshot

Circles, arrows, numbers and short notes on a **real** picture of an interface, for a tutorial, a bug report or a walkthrough.

**Never generate the screen.** An invented interface is not a screenshot, and one run through a generator may come back with changed labels. Take the capture, then add the marks as a separate layer in a drawing or screenshot program. If a mock-up is wanted, label it as one.

## Before marking

1. **Remove what is private at the source.** Use a test account with made-up data. Names, addresses, keys, account numbers, browser tabs, notifications and file paths all show.
2. If something must be covered, cover it with a **solid block and export a flattened picture**. Blur and pixelation can sometimes be reversed, and a tint hides nothing. Keep the original out of what you share.
3. Put the interface in the state you are explaining; crop to enough context to find one's way.
4. Capture at twice the display size, with one window size for a series.

## Plan

```
SCREEN       [product, version, page, state, date of capture]
FOCUS        [the most important element]
MARKS        1. [element]: [circle / arrow / number / note], "[text]"
             2. ...
ORDER        [numbered steps, or none]
```

| You are explaining | Marks |
|---|---|
| One element | A circle and one note |
| A sequence | Numbers in circles, and an arrow only where the order is not obvious |
| An overview | Notes without numbers |
| A fault | A box round the fault, and a note: expected, and what happened |

## Drawing

- Keep one style of mark throughout. A slightly rough line sets the marks apart from the interface; it is a taste and not a rule.
- Put each note in a box with a solid ground, outside the area it describes, with a line to the element. Text straight on a screenshot has whatever contrast the screen gives it.
- Give the lines a light edge or halo where the interface is dark or busy.
- A tint over a region, at about 20%, lowers the contrast of what is under it. A box does not.
- Mark an element's edge, not its label.
- Five marks are usually enough. For more, use two pictures.

## Check

- No private detail is left, in the picture or in the file's metadata.
- The marks cover nothing the reader needs, and each points at one thing.
- Numbers run in order and match the text.
- Warnings are told by word or shape as well as by colour.
- The steps are written out beside the picture, with each control's name as text. They must be enough without it.
- The version or the date of the capture is given: interfaces change.
