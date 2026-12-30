# A critique

An audit asks what stops people. Sometimes the question is another one: is it any good, does it hold together, which of these two is better made? This page is a way to answer that so that somebody else can check the answer.

Run the audit first, or as much of it as the time allows. What it finds goes into the audit's own report with its own evidence, and a defect found there is not found again here. Everything on this page is **judgement**, and the critique says so in its first line.

## Five questions

| Question | Look at | It holds when |
|---|---|---|
| **Use.** Does it do its job where it is met? | The journey, the narrowest width, the states nobody drew | The task is finished in each place looked at, with nothing in its way |
| **Order.** Does a stranger know what to look at first, and next? | The largest and the heaviest thing on each screen, and what it says | What stands out most is what matters most, on the ordinary screens too and not only on the first |
| **Direction.** Is it one idea, kept to? | Type, colour, shape, spacing and wording, one screen beside another | The parts could be told from those of another product, and none looks borrowed |
| **Finish.** Do the small things agree? | Edges that should line up, gaps that should be equal, crops, line breaks, captions | What differs, differs for a reason that can be given |
| **Character.** Is there something of its own in it? | The one choice nobody was obliged to make | That choice serves the direction. For a tool, a form or a notice, *none, and none is wanted* is a good answer |

Where the project has a written specification, *direction* is measured against it and not against taste. Where it names a direction that was chosen, the question is whether this is that one.

## The answers

Give each question one word and its evidence.

| Answer | Meaning |
|---|---|
| **holds** | True wherever you looked. Say where that was |
| **slips** | True in most places and not in some. Name each place |
| **fails** | Not true, or not true on the screens the task passes through |
| **not seen** | You could not look: no rendering, no second screen, no access |

- **Answer for the worst part that repeats,** not for the average. A good opening screen does not make up for the five that follow it. A single slip on one screen is a slip.
- **No evidence, no answer.** Two named elements and what is wrong between them, or two that agree. "Feels heavy" is where looking starts. If you cannot say what you saw, the answer is *not seen*.
- **From source alone** only *finish* and part of *direction* can be answered: from the inventories of colours and font sizes in [the source checks](source-checks.md), and from the tokens. The other three are *not seen*.
- **When everything holds, look again** at the screens you skipped. If it still does, say so plainly.

**There is no number.** Not for a question, not in total and not as an average. A figure would claim that two people looking would arrive at it, and nothing here shows that. It would also let a strong answer hide a weak one. A command can give figures that are measured: contrast ratios, the count of colours and of font sizes in use, the errors in a token file (`stratum-uiux contrast` and `tokens`). They are evidence under a question. None of them is a grade, and a low count of font sizes is not a good design.

## Mending it

- **To keep.** Up to three things that work, named closely enough that the next change does not lose them. A list of faults alone gets the good parts redesigned.
- **To change,** in this order: use, order, direction, finish, character. A screen that cannot be used gains nothing from alignment. Each entry has the element, what it does now, what to do instead, and which question it answers, like the audit's *change*.
- **Direction is usually mended by taking something out:** the part that belongs to another idea. **Order** by making the second thing quieter before making the first one louder.
- **Character** is changed only where somebody wants it and the direction asks for it. Decoration added for its own sake is a new fault under *direction*.

```
CRITIQUE (judgement): <product or area>
Date, scope, evidence: <as in the audit's report>
Made by:   <who; and "the maker" if that is so>

USE        holds | slips | fails | not seen   <what was seen, and where>
ORDER      ...
DIRECTION  ...
FINISH     ...
CHARACTER  ...

KEEP       <up to three>
CHANGE     <in the order above>
NOT SEEN   <screens, widths, themes and states nobody looked at>
```

## Comparing two

Take the same screen, the same content and the same width in both. Answer each question for both, side by side, and say what differs in what a person would have to do. Do not add up the answers. Which matters more is for whoever decides, and [decisions](../../design-specification/references/decisions.md#showing-options) says how to put it to them.

## Your own work

Whoever made it sees what they meant. A critique of one's own work is worth doing before anyone else spends time on it, and is marked as that. It does not stand in for another reader.

Give the person the critique, the weak answers first. Do not mend something quietly and leave out that it was found, and do not hold back an answer because it is unwelcome.
