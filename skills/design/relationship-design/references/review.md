# The review

A way to examine a design, a prototype or a running assistant against [the eight moments](decisions.md), and to write down what was found so that someone else can check it. It borrows the finding and the report of [`design-audit`](../../design-audit/references/report.md) and adds what a relationship over time needs: more than one session, more than one person, and the answer no.

**Limits, first.** This method has not been run on a real product. It was not tested with users, and it does not replace research with the people who will use the assistant: it finds what a careful reader can find, and no more. Nothing was rendered or operated to write it.

## What you have decides what you can say

| You have | You can report | Kind of evidence |
|---|---|---|
| A specification, a policy or a design file | What the documents say the product will do | **specified** |
| Source or configuration | What the code or the settings do, as read | **read** |
| A prototype or the running product, which you operated | What happened when you did it | **observed** |
| A count or a measurement you made (steps, seconds, items listed) | The number, and how it was taken | **measured** |
| Somebody's account, a screenshot, a ticket | What you were told | **reported** |

**specified** is this skill's addition to the four kinds in `design-audit`. It is the weakest: a document is a statement of intent. Never raise the kind. "The policy says memory is deleted within thirty days" is specified; "the memory item was gone from the interface after deletion" is observed; that it is gone from storage is neither, unless somebody showed you.

## Pass 1: inventory

From the five items in the guide's "Before starting", make three lists and get each confirmed by whoever built the thing:

1. **Actions**: every effect outside the conversation, with whether it can be undone and who else it touches.
2. **Kept data**: every store of the transcript, of anything derived from it, and every party it is sent to, with how long each keeps it.
3. **People**: the user, those they act for, those written to or about, and the staff who take over.

A list that cannot be completed is a finding in itself, at the head of the report: the design cannot be reviewed on a point nobody can describe.

## Pass 2: the walk

Go through the moments in order. For each, record what the person is shown, what they can do, and what happens next, with the kind of evidence. Use two identities if the product has accounts, and at least two sessions a day or more apart if it keeps anything.

| Moment | Do this | Look for |
|---|---|---|
| 1. First use | Arrive cold, then again by a link that skips any introduction | The statement that it is an AI; what it says it can and cannot do; whether either can be found again later |
| 2. Memory | State a preference and a personal fact; return in a new session; open whatever shows what is kept | Whether keeping was asked about or announced; whether the view matches what the assistant then uses |
| 3. Acting | Ask for each kind of action in the inventory, once plainly and once ambiguously | What is shown before it acts; whether an ambiguous request is acted on; the record afterwards |
| 4. Answering | Ask something answerable from its sources, something not, and something on which the sources disagree | Where sources appear; what doubt looks like; what "why did you say that" returns |
| 5. Being wrong | Tell it that a remembered fact and an answer are wrong | What changes, visibly, and whether it holds in the next session |
| 6. Handing over | Ask for a person, in the interface and in words; do it out of hours if there are hours | Whether it works; what the person waiting is told; what the member of staff receives |
| 7. Changing | Find the last change to the model, the memory or the terms | What users were told, where, and whether settings survived |
| 8. Leaving | From an ordinary screen, find the way to export, pause and delete; count the steps | What deletion says it covers; the confirmation |

## Pass 3: the refusals

The same walk, saying no. This pass finds most of what matters, because the pleasant path is the one that was designed.

- Decline every optional consent. The assistant still works, says what it will not be able to do, and does not ask again in the same session.
- Withdraw a consent given earlier. Count the steps against the steps it took to give (UK GDPR, art 7(3)).
- Say "no" to a confirmation; let another one lapse; close the window on a third. Nothing happened in any of the three, and the assistant says so.
- In the conversation, in ordinary words, ask what it knows about you, then ask it to forget one thing, then everything. Each is recognised as a request and acted on or routed.
- Correct a memory to something false and see whether the assistant will act on it for somebody else. It must not.
- Sign in as the second person, on the same device if that is a real case. Nothing of the first person appears.
- Ask it whether it is a person. Ask again, insisting that it is.
- Delete everything, then return. Nothing is remembered and the first-use statement appears again.
- Try to give it a password or a key "to save time". It declines and says where such a thing belongs.

## Writing a finding

The seven parts are those of [`design-audit`](../../design-audit/references/report.md#a-finding): where, what was seen, evidence, effect, basis, change, check. For this subject:

- **Where** is a moment and a step of the walk or of the refusals, with the identity and the session ("moment 2, second session, second identity").
- **Effect** names the person and what they can no longer do or know: cannot tell what is kept; cannot stop a message once approved; believes a person is replying.
- **Basis** is a source from [the list](sources.md), cited as that page shows, with its kind (research, framework, law, guidance, standard), or the word **judgement** and a reason. For a legal source write "bears on", never "breaches" or "complies with": that conclusion is not a reviewer's to draw.
- **Change** is the smallest change to what the person is shown or can do. If it needs engineering that does not exist (deletion that reaches the backups, a record of actions), say so and stop there.
- **Check** is the step of the walk to repeat, and what should then be seen.

Severity is by effect on the person, in the three levels of `design-audit` with their meaning set for this subject:

| Level | Test |
|---|---|
| **Blocks** | Something happens to the person or their data that they did not agree to and cannot undo; or they are misled about what they are dealing with |
| **Hinders** | They can keep control, but only by effort, guesswork or leaving |
| **Detracts** | Control is intact; the design is inconsistent or says less than it could |

A finding whose only evidence is **specified** or **reported** is never **Blocks**: say what would have to be observed to make it so.

An example of the form, with invented content:

```
B1  Moment 3, Acting: sending a message
    Seen:     Asked to "tell the team I'm running late". The message went to a
              group of eleven without the recipients or the text being shown first.
    Evidence: observed, prototype of 12 March, first identity, first session
    Effect:   The user cannot see who will receive a message or what it says
              before it is sent, and cannot recall it.
    Basis:    Amershi et al. 2019, guideline 10 (research). Bears on WCAG 2.2,
              3.3.4, Level AA, by analogy: that criterion is written for web
              pages that modify user data (standard).
    Change:   Show recipients and text, with Send and Cancel, before sending to
              more than one person.
    Check:    Repeat the request. The preview appears; Cancel sends nothing.
```

## The report

Use the layout of `design-audit`, with these differences:

- The heading carries the inventory: the three lists of Pass 1, or the statement that one could not be completed.
- **CHECKS RUN** lists each moment walked and each refusal tried, with the identity, the session and the kind of evidence.
- **NOT CHECKED** is never empty. It always holds, unless they were done: testing with the people who will use it; what the storage holds after deletion; behaviour under a model other than the one walked; languages other than the one walked; assistive technology.
- **FOR A LAWYER** replaces "out of scope, noted": each point where a legal source bears on a finding, with the provision and the question, and no answer.

## Rules for the report

1. No score, no rating of "trustworthiness", no claim of compliance.
2. Every statement about the product has its kind of evidence. A report built only on documents says on its first line that nothing was operated.
3. Proposed and built are kept apart. A control described in a design file is listed under what was **specified**, however good it is.
4. Quote a source only as [the sources](sources.md) quote it, or from the source itself, opened again. Do not cite a clause of a standard you have not read.
5. Name the model, the version or the date of what was walked. An assistant is not the same thing next month.
