---
name: relationship-design
description: "Design or review how a person and an AI assistant or agent work together over time: first use and what to expect, saying that it is an AI, consent and control over memory and personal data, confirmation before consequential actions, uncertainty and sources, correction and recovery, hand-off to a person, and leaving with the data deleted. Each decision is tied to a cited source, and each finding to evidence. Not legal advice, not a visual design guide, and not a method for making people trust a system."
license: "AGPL-3.0-only (see NOTICE)"
---
# Relationship design

A person who uses an assistant more than once has a relationship with it in a plain sense: the assistant holds things about them, acts for them, gets things wrong, changes between visits, and one day they stop using it. This skill is about the decisions a design makes at those points, and about the evidence that a design made them well.

It does not aim to increase trust. It aims at reliance that matches what the system can do: a person who checks what should be checked, can stop what should be stopped, and can leave with nothing left behind. A design that raises trust without raising reliability has made things worse.

It is not legal advice. Where the law sets a duty, this skill quotes the provision so that the designer can see why a control exists, and sends the question of whether and how the duty applies to the skills `eu-ai-act` and `uk-legal` of the module `evidence`, which are written for a qualified lawyer. Where that module is not installed, say that the question needs a lawyer and stop there. It does not choose colours, type or components: [`ui-ux-reference`](../ui-ux-reference/SKILL.md) and [`typography`](../typography/SKILL.md) do, and [`design-audit`](../design-audit/SKILL.md) checks the result.

## Before starting

Write these down; they head the design or the review.

1. **Who the person is, and who else is affected.** The person typing, anyone they act for, and anyone the assistant will write to or about.
2. **What the assistant can do without asking.** Every action that changes something outside the conversation: send, buy, book, delete, publish, share, change a setting. Reading counts if what is read is private.
3. **What it keeps, where and for how long.** The conversation, anything derived from it (summaries, preferences, profiles), and what leaves the product for a model provider or another service. If nobody can answer, that is the first finding.
4. **Where it is offered and to whom.** The jurisdictions and whether children or people in a vulnerable situation will use it. These decide which duties a lawyer must look at.
5. **What is built and what is proposed.** A control that is designed but not built is a proposal. Keep the two apart in everything written.

## The eight moments

Every assistant meets these, whether or not anyone designed for them. [Decisions, moment by moment](references/decisions.md) gives for each the decision to take, what the person must be able to see and do, and the sources that bear on it.

| Moment | The decision | Bears on it |
|---|---|---|
| 1. First use | What the person is told it can do, how well, and what it is | Amershi et al. guidelines 1 and 2; AI Act, art 50(1) and 50(5) |
| 2. Memory and personal data | What is kept, on what say-so, and how the person sees and changes it | UK GDPR, arts 7(3), 15, 16, 17, 21; Amershi 12, 13, 17 |
| 3. Acting | Which actions wait for a yes, and what the yes is shown | WCAG 2.2, 3.3.4; Amershi 10, 17 |
| 4. Answering | How doubt and the origin of a statement are shown | NIST AI 600-1 on confabulation and automation bias; Amershi 2, 11 |
| 5. Being wrong | How the person corrects it, and what the correction changes | Amershi 8, 9, 15; NIST AI RMF, MEASURE 3.3 |
| 6. Handing over | When and how a person takes over, and what they are given | WCAG 2.2, 3.2.6; NIST AI RMF, MANAGE 4.1 and 2.4 |
| 7. Changing | What happens when the model, the memory or the rules change | Amershi 14, 18 |
| 8. Leaving | How the person stops, takes their data and has it deleted | UK GDPR, art 17 and the ICO's guidance on erasure |

[What a finding may cite](references/sources.md) has each source with its date, address, reuse terms and the passages quoted.

## Reviewing a design

[The review](references/review.md) has the method in full. In outline:

1. **Inventory.** From "Before starting": the list of actions, the list of what is kept, the list of people affected.
2. **Walk the eight moments** with the scenarios in the review reference, on whatever exists: a specification, a prototype, the running product. Note for each what the person sees, what they can do, and what happens afterwards.
3. **Try the refusals.** Decline every consent, correct a wrong memory, ask for a person, ask for everything to be deleted, come back afterwards. A design is known by what it does when the answer is no.
4. **Write findings** in the form of [`design-audit`](../design-audit/references/report.md), with the basis taken from [the sources](references/sources.md) or marked **judgement**, and with one more kind of evidence, **specified**, for what a document says the product will do.
5. **List what was not checked.** Always: nothing was tested with the people who will use it, unless it was.

## Rules that do not bend

- **Never claim compliance.** A review reports what was found against what a source says. Whether a legal duty applies, and whether it is met, is a lawyer's conclusion.
- **Never present a proposed control as a working one.** "The design says memory can be deleted" and "memory was deleted and did not come back" are different findings with different evidence.
- **Familiarity grants nothing.** How long a person has used the assistant, or how warmly, never widens what it may do or see without being asked.
- **No pretending to be a person.** Where the law requires disclosure, that is the law's concern. This rule is the skill's own, and does not depend on it.
- **Secrets stay out of the conversation.** A design must not ask a person to type a password, a recovery phrase or a private key into a chat.

## Limits

- Nothing in this skill was tested with users. The sources are a research paper, two frameworks, a regulation, a regulator's guidance and an accessibility standard; none of them validates a particular design.
- The paper cited for the eighteen guidelines was published in 2019 and tested them against twenty products of its time. Its guidelines are general, and it predates assistants that act through tools.
- The legal texts were read on 29 December 2026 and are quoted, not interpreted. Both the EU regulation and the UK guidance have been amended or are under review; the two legal skills hold the dated position.
- No interface was rendered or operated for this skill. The review method is described, not performed.
- ISO 9241-110 and ISO 9241-210 are named by title only. They are not openly readable and were not read.
