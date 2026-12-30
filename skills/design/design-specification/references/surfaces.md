# Surfaces

A specification written for one kind of screen does not settle the next. A dashboard, a screen on a phone, a deck and an email can share every colour and still each need decisions that the others do not. This page lists those decisions for four surfaces, so that they come up in step 2 of [the guide](../SKILL.md#the-work-in-order) and not while building.

Everything here is **judgement** unless it names a success criterion of WCAG 2.2 by its number. [The gate](gate.md) measures what a token bears on, and the [list in `design-audit`](../../design-audit/references/criteria.md) has each criterion named here with its level. Where the project has a rule of its own, that rule stands. A page that introduces or sells something is not among the four: `stratum-uiux search "..." --domain landing` has 34 patterns for that, with [`ui-ux-reference`](../../ui-ux-reference/SKILL.md).

For any surface, answer three questions first:

1. **What is it for, in one sentence with one verb?** "See whether last night's import finished." If the sentence needs *and*, it is probably two screens.
2. **Where is it met?** On a desk all day, in one hand in the street, on a wall across a room, in an inbox among forty others.
3. **What is on it when things are not going well?** No data, old data, too much data, no connection, no pictures.

Use the project's own content and figures. A number that was made up to fill a layout is marked as an example, in the layout, where a reader will see it.

## A dashboard

For looking often and acting now and then.

- **Say what question it answers before choosing what to show.** Sales, load on a system and a queue of work are three dashboards. A panel that changes nobody's next action is a candidate for removal.
- **Order by the question.** The state that decides whether to act comes first, then what explains it, then the rows to act on. Navigation takes the edge and stays where it is while the content scrolls, unless that covers what has focus (2.4.11).
- **Every figure has a unit, a period and a time of reading.** Say what it is compared with, or show no comparison.
- **Direction is not good or bad.** An arrow up is good for income and bad for faults. The specification needs separate roles for the direction and for the judgement of it, and neither is carried by colour alone (1.4.1).
- **Figures that are read down a column line up:** digits of equal width, the same number of decimals, aligned at the end. [`typography`](../../typography/SKILL.md) has the CSS property.
- **Settle the density once,** as spacing roles, and not panel by panel. Dense is a fair choice for a tool used all day. The size of a target still has its floor (2.5.8).
- **The chart follows the question.** `stratum-uiux search "..." --domain chart` suggests a type by the data. The specification supplies its colours, in an order, with a second cue for each series.
- **Narrow screens need an order, not a shrunken grid.** Which panel is first, which are left out, and how a wide table is read. A data table may scroll sideways inside its own box; the page around it may not (1.4.10).

Open points to settle: roles for each state of the data (loading, none, stale, failed), for series colours, for a selected row, and the density.

## A screen on a phone

For one job, often in a hurry, often with one hand.

- **Name the kind of screen,** because each kind has its own first decision:

  | Kind | Decide first |
  |---|---|
  | A list to look through | What one row shows, and what happens on tapping it |
  | One thing in full | What is seen before scrolling, and where the action sits |
  | A form or a payment | The order of the questions, and what is kept after an interruption |
  | A first run | What can be skipped. Everything, unless there is a reason |
  | An account or its settings | What is changed often, and what is kept away from it because it cannot be undone |
  | One reading or a map | What is said when the reading is old or missing |

- **Decide where the main navigation shows and where it does not.** Hiding it during a form keeps a person in the task, and then the way out has to be visible.
- **Targets.** 24 by 24 CSS pixels with exceptions is the Level AA figure (2.5.8), 44 by 44 the AAA one (2.5.5), and the platforms have their own. Take the size role from the project's target, and put the action that cannot be undone away from the one that is used most.
- **Each gesture has a visible control that does the same** (2.5.7 for dragging). A swipe that nobody was told about is not a feature.
- **The keyboard covers half the screen.** Say what is still visible while someone types: the field, its label and its error.
- **It has to work turned round,** unless one direction is essential (1.3.4), and with the text enlarged (1.4.4).

Open points to settle: the kinds of screen in scope, the navigation on each, the smallest target, and what is kept when the connection goes.

## A deck

For an audience that is listening at the same time. If it will be read without a speaker, it is a document, and should be designed as one. Decide which before the first slide.

- **One point to a slide, written as a sentence that could be disagreed with.** "Renewals fell in the north" is a point. "Renewals" is a label.
- **Name the few kinds of slide it uses** (opening, section, point, figure, quotation, close) and lay out each once. A slide that fits none is either a new kind, which is an open point, or two slides.
- **The room sets the size of type.** Put the smallest text of the deck on the actual screen and read it from the back row. If that cannot be done, say that it was not. Text sized for a page is too small for a wall.
- **One emphasis to a slide.** When the figure, the heading and the picture all ask to be looked at, the speaker cannot tell people where to look.
- **A chart in a deck makes one comparison.** Mark it, and give the source and the date on the slide.
- **Someone will not see it.** Give every picture that carries meaning a text alternative, set the reading order in the file, and say aloud what a chart shows. A deck in a browser is a web page and has the whole gate.
- **Nothing moves by itself** unless the movement is the point.

Open points to settle: whether it is spoken or read, the kinds of slide, the smallest size, and how it is handed out afterwards.

## An email

For reading in a program that the sender did not choose.

- **It is drawn by the reader's program,** which may keep some of the style sheet, change its colours for a dark theme or show no pictures. Which programs do what changes, and this page does not say: test in those the readers use, and record which and when. Without that, the layout is not checked.
- **It must work as plain text in one column.** Write that version first. Pictures and columns are then added to something that already says what it has to.
- **Nothing necessary is only in a picture.** Neither the offer, nor the button, nor the date. Every picture has a text alternative, which for a decorative one is empty (1.1.1).
- **The subject, the sender's name and the first line are part of the design.** They are read together in the inbox, and often nothing else is. Write the first line for that place.
- **One main action,** a link that reads as a link and says where it goes, with room around it for a thumb.
- **Set the text colour and the background colour together,** on the same element, so that a program that changes one has the other to go by. Measure both themes as pairs, and list what the program may do to them as not computed.
- **Fonts may not arrive.** Choose the fallback as if it were the font.
- **Receipts and marketing are different letters.** A message about something the person did does not carry an advertisement in its place of honour. Who must be named in a marketing message, how it may be stopped and who may be sent one at all are matters of law that differ by country. They go to whoever answers for that, and this page states no rule. For the United Kingdom the skill `uk-legal` in the module `evidence` has the regulations, written for a lawyer, where that module is installed.

Open points to settle: the programs in scope, the plain version, the pairs for both themes, and who approves the legal part.

## What this page does not establish

None of these lists was tested with users, and none is a survey of a surface. They are what to ask so that a specification does not stay silent. For a surface that is not here (a kiosk, a watch, a printed page, a voice), use the three questions at the top and the same three headings: what comes first, what each kind needs, what is open.
