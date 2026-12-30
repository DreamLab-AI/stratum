# Findings and the report

## A finding

One defect, one finding. Each has these seven parts, and a finding that cannot fill one says so in that place.

| Part | What goes in it |
|---|---|
| **Where** | The screen, the component and its state (default, hover, focus, disabled, loading, empty, error), and the width or theme if it matters. A file and line when the evidence is in source |
| **What was seen** | The fact, with its number: the two colours and their ratio, the size in CSS pixels, the key pressed and what happened, the line of source |
| **Evidence** | One of the four kinds below |
| **Effect** | What a person trying to do the task cannot do, or does with more effort or risk. Name who: a keyboard user, someone at 200 per cent zoom, someone on a phone |
| **Basis** | The criterion, with its standard, number, level and date ([criteria](criteria.md)), or the word **judgement** with the reason |
| **Change** | The smallest change that removes the defect: the property and its old and new value, by token name where the project has tokens. If it needs a change of behaviour or content, say so and stop there |
| **Check** | What to run or do to see that it is fixed: the command, or the keys to press and what should happen |

### Kinds of evidence

| Kind | Meaning |
|---|---|
| **measured** | Computed from values, by a command in this skill. Say whether the values came from source or from a rendering |
| **observed** | Seen or done in a rendered page during this audit: a key pressed, a width set, a state reached. Say with what browser or tool |
| **read** | Concluded from reading source, without running it |
| **reported** | Told to the auditor (a screenshot, a description, a ticket) and not verified |

Never raise the kind. A contrast ratio measured from source is not "observed on screen"; a focus order read from markup is not a focus order.

### Severity

By effect on the task, not by how the defect looks.

| Level | Test |
|---|---|
| **Blocks** | Someone cannot finish the task, or cannot perceive something they need to finish it |
| **Hinders** | The task can be finished, with extra steps, guessing, or a real chance of error |
| **Detracts** | The task is unaffected; the interface is inconsistent, noisy or unfinished in a way people will notice |

A failure of a Level A or AA criterion that falls on the task's path is at least **Hinders**. A judgement finding is never **Blocks** unless a person was observed to be blocked.

## The report

```
DESIGN AUDIT: <product or area>
Date:            <date>
Scope:           <tasks, screens, states, widths, themes>
Target:          <for example WCAG 2.2 Level AA; or "none stated">
Evidence used:   <source only | source and build output | rendered with <tool>>

SUMMARY
<Three sentences at most: what stops people, what slows them, what was not looked at.>

FINDINGS
B1  <Where>
    Seen:     <...>
    Evidence: <measured | observed | read | reported>
    Effect:   <...>
    Basis:    <WCAG 2.2, 1.4.3 Contrast (Minimum), Level AA, Recommendation of 12 December 2024 | judgement: ...>
    Change:   <...>
    Check:    <...>
H1  ...
D1  ...

CHECKS RUN
<Each source check, with its count of hits and how many became findings.>
<Each measured pair.>
<Each step of the journey, if rendered.>

NOT CHECKED
<Every check in the method that was not run, each with its reason.>
<Every criterion in scope that nothing above examined.>

OUT OF SCOPE, NOTED
<Things seen that need a change of behaviour, content or data, for whoever owns those.>
```

Number findings within a level (`B1`, `H1`, `D1`) so that a later run can refer to them.

## Rules for the report

1. The **NOT CHECKED** section is never empty and never left out. An audit from source alone lists every rendered check there.
2. No claim of conformance, and no score. "No contrast failure was found in the fourteen pairs measured" is a result; "accessible", "meets WCAG" and "8 out of 10" are not. Whether a design is good is another question, and [a critique](critique.md) answers it in words, apart from this report.
3. No adjective without its fact. If the text is "cramped", give the two sizes; if the hierarchy is "unclear", say which two elements compete and for what.
4. Separate what a standard requires from what you would do. The first has a criterion; the second says **judgement**.
5. A change is stated so that someone else can make it without asking: property, old value, new value. If the new value is not in the project's tokens, propose the token; do not introduce a raw value beside the tokens.
6. When asked to make the changes as well: make them in order of severity, rerun the check of each finding, and report each as fixed, still failing or not rechecked, with the same kind of evidence as before.
