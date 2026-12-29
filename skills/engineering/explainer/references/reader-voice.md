# Reader voice

A text made from a repository tends to describe its own making: what was checked, what was found, what was put right on the way. The reader came for the product. Keep two registers and let nothing pass from the first to the second.

| Register | Read by | Holds |
|---|---|---|
| Notes | whoever writes and checks | ledgers, results, doubts, faults found, what was not tested |
| Text | the reader you agreed on | what the product does, why, and where to look |

A sentence without support in the notes is cut. The support itself is not told to the reader.

## What to move back into the notes

| In the text | Why it is wrong there | Instead |
|---|---|---|
| "This does not establish the deployed configuration." | The reader asked what the product does, not what you could prove | State the property, or leave it out |
| "The fixture starts two processes and the drill checks both." | That is your test, not the product | Describe what happens in use |
| "An earlier regression, now fixed, lost the last row." | The reader has the present code | Describe the present behaviour |
| "The actual renderer", "the real queue" | The adjective asks for trust | "The renderer", "the queue" |
| "Acme's order was refused", where Acme is test data | The reader will search for Acme | Say what kind of order is refused |
| "In this chapter we will look at" | It delays the answer | Give the answer |
| Sections named after your checks | A newcomer looks for parts of the system | Name sections after the parts |

A limit of the product does belong in the text. "The queue is held in memory and is lost on a restart" helps the reader. "We could not confirm that the queue is durable" does not: find out, or put the question to the owner.

## The shape of a page

```markdown
---
title: Signing in
question: Why does signing in not give access?
order: 5
---

Two to four sentences that answer the question.

## Why it is this way

## How it works

## What to do next

## Surprises
```

The answer comes first, the decision before the mechanism, and the page ends with something to do. The sections in the middle depend on [the reader](readers.md). Define a term where it first appears. Keep a sentence to one idea.

Do not carry one reader's layout to another. A page with source beside every paragraph tells its reader that reading code is part of the job, which is right for a developer and wrong for a person who decides.

A link to the same content in another form, a film or a transcript, is for the reader and stays. A remark on how the film was made does not.

## The word list

`stratum-explainer prose` looks for phrases in seven groups: `self`, `evidence`, `history`, `hedge`, `emphasis`, `media` and `filler`. Code, link addresses and HTML are not searched. It knows no grammar: read each hit, change what talks about your work and leave what talks about the product.
