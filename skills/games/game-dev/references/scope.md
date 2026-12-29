# Scope and prototypes

## A prototype answers one question

Write this down before any code. If the question cannot be written, it is too early to build.

```
Question:      Is dodging through an attack more fun than blocking it?
Smallest test: one room, one enemy, one attack, grey boxes, no menu
Budget:        two working sessions, then stop
Who plays:     three people who have not seen it
Yes if:        at least two choose to dodge again without being told to
No if:         they stand still, or ask what they should do
```

The example is made up. The budget is the person's to set, in time or in money. When it runs out, stop and decide from what you have: go on, change the question, or drop it. A prototype that is "nearly there" has usually answered the question already.

Keep prototype code apart from the game, in its own directory that nothing in the game loads. Shortcuts are fine there: fixed numbers, no menu, no tests, borrowed shapes. Two things are not relaxed: do not put a password or key in it, and do not use art or sound you have no right to use, because placeholders get shipped.

If the answer is yes, write the feature again in the game from what you learned. Moving the prototype's code across moves its shortcuts too. If the person prefers to move it, list the shortcuts first.

Record the answer even when it is no: the question, what was built, who played, what they did, the decision.

## Sizing a feature

Count what the feature touches before saying how big it is:

- states and transitions, with the ways to leave each one (interrupted, killed, paused, loaded);
- input on each device;
- what is drawn, animated and heard, and who makes it;
- text, which must be translated, and may be longer in another language;
- what goes into the save, and what an old save does without it;
- other systems that must know about it;
- platforms and the frame-time budget;
- if the game is networked, who decides the result and what the others see meanwhile.

Then cut a **playable slice**: one path through all of these at low quality, before a second of anything. Ten weapons with no sound and no save tell you less than one weapon that is finished.

Do not turn the list into dates by yourself. If the person asks for an estimate, give a range, name the largest unknown, and say which small test would reduce it.

## When something new is asked for

Say what it adds to the list above and what it displaces, and let the person choose: do it instead of something else, do it later, or accept the extra. Keep the list of what was put off, so that it is a decision and not a loss.
