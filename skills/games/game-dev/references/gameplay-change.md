# Checking a gameplay change

Choose the rows the change can affect. For each one, write what was done and what happened, or put it under "not checked".

## The checks

| Check | Try | It is wrong if |
|---|---|---|
| **Input** | Tap, hold, two actions at once, the action in a state that should refuse it, every device the game supports, remapped controls, unplugging a controller, losing window focus while a key is held | A press is lost or counted twice, a key stays "held" after focus returns, prompts show the wrong device |
| **Pause** | Pause during the action, wait, resume. Open a menu on top. Pause during a timer, an animation and a sound | Anything in the world moves on, a cooldown ends while paused, the menu itself freezes |
| **Save and reload** | Save before, during and after the action. Quit fully and reload. Load a save made before this change. Load a truncated or empty file | State is lost or duplicated, an old save stops loading with no message, a bad file crashes the game or replaces a good save |
| **Failure** | Let the action fail: no target, no resource, interrupted, killed halfway | The player cannot tell why, a resource is spent for nothing, the game is left half in the action |
| **Retry** | Fail and restart five times without leaving the level, then restart the level, then return to the title and begin again | Handlers, spawned objects or music pile up, state from the last attempt survives, each attempt loads more slowly |
| **Frame rate** | The same recorded input at 30, 60 and 120 frames per second, and with one long frame in the middle | Distance, damage, height or timing differs by more than you agreed |
| **Accessibility** | The list below | The change can only be seen, only be heard, or only be done one way |

## Frame rate

Work out per-second rates with the time the engine reports for the frame, and do simulation in the engine's fixed step. Three mistakes survive that advice:

- **Smoothing by a fraction each frame.** `x += (target - x) * k * dt` depends on the frame rate. With `k` = 10, the share of the distance left after half a second is 0.23 % at 30 frames per second, 0.42 % at 60 and 0.54 % at 120. Use `x += (target - x) * (1 - exp(-k * dt))`, which leaves 0.67 % at any rate.
- **Reading a momentary press in the fixed step.** A fixed step may run several times in one drawn frame, or not at all. Record the press when input arrives and consume it once in the next step.
- **Multiplying twice.** An engine call that already takes a speed must not be given speed times time. Look up which it wants.

One long frame matters as much as a steady low rate: things pass through walls and timers skip. Engines limit how much time they catch up after one, so after a hitch game time can fall behind real time. [Fix Your Timestep!](https://gafferongames.com/post/fix_your_timestep/) explains the usual loop.

## How a jump feels

Three allowances often decide whether a jump feels fair. Ask whether the game wants each one, agree its number, and test just inside and just outside it:

- **Input buffering.** A press shortly before landing is kept and used on landing.
- **A grace period after a ledge** (often called coyote time). A jump still works shortly after the ground has gone. It must not give a second jump.
- **Variable height.** Letting go early makes a lower jump. Test the shortest tap and the full hold.

Measure the first two in seconds and not in frames, stop them while the game is paused, and clear them on a retry.

## Determinism

Ask first whether the game needs it. A replay, lockstep networking or a test that compares whole runs does. Most features only need a test that can be repeated. For that:

- give the rule its random numbers, from a generator with a seed the test sets and prints;
- pass time in as an argument, and never read the wall clock inside a rule;
- run a fixed step with recorded input, and compare a few named values with a tolerance and not a picture;
- do not depend on the order of an unordered collection, on load order or on thread timing.

The same build on the same machine may repeat while another processor or compiler does not. Treat agreement between machines as something to measure.

## Save data

Write a version number into the save. Write to a new file and replace the old one only when the write succeeded. Keep one old save per released version as a test file. A save is untrusted input, because players share them: use a format that holds data only, check ranges on loading, and never load one through something that can create objects or run code.

## Accessibility

For anything the change adds, ask:

- Is every signal given in two ways, for example sound and picture, and never by colour alone?
- Can the controls be remapped, and is there another way to do what needs a hold, rapid presses or two hands?
- Can text be read at the smallest supported screen, and enlarged? Are there captions for speech and for sounds that matter?
- Can a time limit be lengthened or turned off, and can the player pause?
- Can camera shake, flashes and strong motion be reduced? Nothing should flash more than three times in any one second. [WCAG 2.2, criterion 2.3.1](https://www.w3.org/TR/WCAG22/#three-flashes-or-below-threshold) has the exact rule, written for web pages. This is a safety matter: do not judge it by eye.
- Does every menu work by controller or keyboard alone, with visible focus?

Two public references go further: the [Xbox Accessibility Guidelines](https://learn.microsoft.com/en-us/xbox/accessibility/guidelines) (for example [101 on text](https://learn.microsoft.com/en-us/xbox/accessibility/xbox-accessibility-guidelines/101), [104 on captions](https://learn.microsoft.com/en-us/xbox/accessibility/xbox-accessibility-guidelines/104), [107 on input](https://learn.microsoft.com/en-us/xbox/accessibility/xbox-accessibility-guidelines/107), [118 on photosensitivity](https://learn.microsoft.com/en-us/xbox/accessibility/xbox-accessibility-guidelines/118)) and the [Game accessibility guidelines](https://gameaccessibilityguidelines.com/full-list/). This list replaces neither, and neither replaces people playing the game.

## Performance

Measure in a build of the kind that ships, on the slowest machine you support, in the worst scene. The editor adds its own cost. Record frame time in milliseconds, the median and the worst, not only average frames per second: 60 per second is 16.7 ms and 30 is 33.3 ms. Measure before and after, change one thing at a time, and keep the numbers.
