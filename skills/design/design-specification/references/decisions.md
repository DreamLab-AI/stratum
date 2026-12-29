# Decisions

What needs the owner's yes, how to ask for it, and what is written down afterwards. [Sources](sources.md) has each document cited here; quotations are from those documents as fetched on 29 December 2026.

The two governments' guidance quoted below was written for public services. Applying it to any product is this skill's reading, and each use says what the source was about.

## What needs a yes

| The work needs | Is it a decision? | Who |
|---|---|---|
| A role that exists, used for what it is for | No. Use it | Nobody |
| A value the palette has, in a place no role covers | Yes: a new role | The owner |
| A value the palette does not have | Yes: a new value and a new role | The owner |
| A state the specification never drew (an error, an empty list, a disabled control, loading) | Yes | The owner |
| A component the library lacks | Yes, and see [adding what the specification lacks](#adding-what-the-specification-lacks) | The owner |
| A typeface, an icon set, an illustration or a photograph | Yes, with its licence and where it would be served from | The owner |
| A second theme | Yes: every role needs a value in it | The owner |
| Something the specification settles, done differently | Yes: a departure. See [when the specification is wrong](#when-the-specification-is-wrong) | The owner |
| The order of two fields, the wording of a label | Not one of these. It belongs to whoever owns the content or the task | Them |

Where one person is both the owner and the person in the conversation, the table still holds: the difference is only that the answer comes sooner.

**When the person says to choose for them.** Choose, and record the decision as *chosen by the assistant, not reviewed*, with the reason. Carry on. Raise it again when the work is shown; do not present it then as something that was agreed.

**When nobody can decide.** Build nothing that depends on the open point if the work can be ordered to avoid it. Otherwise build on the option recommended, mark every place that depends on it, and say so at the top of what is delivered.

## Showing options

The GOV.UK Service Manual's page on prototypes, written for teams building government services, opens: "You must make prototypes of your service to explore, share and test different designs before you commit to building anything." It adds: "You can quickly make and test multiple prototypes and discard the ones that do not test well." The Government Design Principles, on what should settle a choice: "Let data drive decision-making, not hunches or guesswork."

From those, and as **judgement** where no source is named:

1. **Two or three, not one and not six.** One option is an announcement. More than three cannot be compared.
2. **They differ in something that can be named.** How dense the screen is, how much of the meaning colour carries, one type family or two, how much moves. Say what the difference is. Three shades of one idea are one option.
3. **The same content in each.** The real screen for the main task, with real words and real lengths, and one of its awkward states. Options shown on different content are compared by their content.
4. **The same finish in each.** A sketch beside a polished screen loses.
5. **Each has been through [the gate](gate.md) first,** and its measured pairs are shown with it.
6. **Say what each costs.** What must be built or bought, what in the project would have to change, what it rules out later.
7. **Recommend one and say why,** in terms of the task and the person doing it. A recommendation is not a decision.
8. **Say what the comparison is not.** Unless the options were tried with people who will use the product, nobody knows which works better. Say how many people tried them and what they were asked to do, or say that none did.

Where something can be tried with people, that outranks every preference in the room, the assistant's included. The U.S. Web Design System's principles say so of public services: "Real user needs should inform product decisions."

## The record

One entry for each decision, kept in the repository beside the token file, in whatever form the project uses for decisions. If it has none, a file `decisions.md` in the same directory will do.

| Part | What it holds |
|---|---|
| What was open | The question in one sentence, and what in the work raised it |
| Options | Each one considered, with its values or a path to where it can be seen |
| Gate | For each option, what was measured, the result and the command; and what was not checked |
| Chosen | Which, in the specification's own names: the tokens added or changed |
| Why | The reason given by whoever chose. If it was preference, write preference |
| Who and when | The name or role of the person who agreed, and the date. Or *proposed*, or *chosen by the assistant, not reviewed* |
| Evidence from people | What was tested, with how many people, or *none* |
| Undo | What reverting it would take |

The record is the difference between a specification and a pile of values. A token with no entry is either older than the record, in which case say so once at its head, or it is a silent decision.

## Adding what the specification lacks

The GOV.UK Design System publishes the tests a new component must pass before it is added to that system. Two of them serve any project deciding whether to add something of its own. On need: "There is evidence that this component or pattern would be useful for many teams or services." On duplication: "It does not replicate something already in the Design System." And on how it is then built: "It reuses existing styles and components in the Design System where relevant."

Read for a single product, those become three questions to answer in the record before a new component or a new role is proposed:

1. Where else in this product is the same thing needed? One place is a reason to build it there, not to add it to the specification.
2. What in the specification is nearest, and why will it not do? Name it.
3. Which existing tokens does the new thing use, and which new ones does it need? A new component that needs no new token is a much smaller decision than one that does.

The same page asks that a component be shown to work "with a representative sample of users, including those with disabilities" before that system publishes it. A project will rarely have that evidence. Say that it does not.

## When the specification is wrong

A given specification can fail the gate: a brand colour that does not reach the contrast its use needs, a focus indicator that was never specified, a control smaller than the level worked to allows.

1. Measure it and keep the output.
2. Tell the owner, with the measurement, the criterion and its level, and where in the product it bites.
3. Offer the nearest repair as an option like any other: the smallest change of value that passes, or a change of where the value is used.
4. Until the owner answers, do not ship the failing use in new work, and do not change the token. Use a role that passes, and mark the place.

The Government Design Principles put the general case in a heading and a sentence: "Be consistent, not uniform", and of shared patterns, "This isn’t a straitjacket or a rule book." A specification is followed because following it helps the people using the product. Where it does not, the remedy is to change it in the open.

## A method this skill does not describe

ISO 9241-210:2019, "Ergonomics of human-system interaction — Part 210: Human-centred design for interactive systems", is the international standard on the process this page touches. It is sold, it was not read, and nothing here is taken from it. It is named so that a project which works to it knows this skill does not stand in for it.
