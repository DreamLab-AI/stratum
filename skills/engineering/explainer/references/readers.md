# Three readers

Write each document from its own brief, one reader at a time. A text for two readers serves neither.

## What every reader must be able to say afterwards

1. What it is and who it is for.
2. What they would use it for.
3. Why it exists: what was harder before.
4. What happens, start to finish, in one real case.
5. What it does not do, or not yet.
6. What they would do first.

Give the text to somebody new and ask these six without the text in front of them. A wrong answer points at the section to mend.

| | Somebody who uses it | A developer who inherits it | Somebody who decides about it |
|---|---|---|---|
| Opens with | what it does for you, on one screen | what each part of the tree is, and which parts are not yours to change | the problem, then the answer in one sentence |
| The one case | the screens, in order, with their own words | one request, hop by hop, with file and function | the same case with its outcome, without file names |
| Limits | what is refused, and what you are told then | known debt, each with the file where the work lies | what is built, what waits on somebody, what was put off |
| Ends with | the task they came for | the files to read first, and how to run the tests | the decisions needed from them |
| Source links | none in the text; a ledger beside it | in the text | none in the text; a ledger beside it |
| Length, as a guide | 400 to 2,500 words | 900 to 5,000 words | 500 to 1,500 words |

## Brief for a person who uses it

> You write for [who, and what they do all day]. Begin with what the product does for them. Name the places they work in. For each thing they can ask for, say what happens and what they are told, using the words on the screen. Work two examples from start to finish. Say what they cannot do, and why. Read the interface source, the messages it can show, and the project's own tutorials.

Quote a message only if it is in the code.

## Brief for a developer

> You write for a developer who has never seen this repository and must change it this week. Say what the parts of the tree are. Say what runs, where state is kept and what comes in from outside. Follow one request through the code, a citation at each hop. Say where the tests are that hold each rule in place. Give the commands to build, run and test, as you ran them, with the date and the result. Give two or three changes a newcomer is likely to make, with the files. List known debt.

Open every file you cite. Say which commands you did not run.

## Brief for a person who decides

> You write for somebody who will read a page and a half and then decide whether to adopt, pay for or extend this. Say what problem it solves and for whom. Explain in plain words why it can be trusted with that, one property to a paragraph. Work one example. Keep three lists apart: built, waiting on somebody, put off. Give costs only where a document states them, and name the document. End with the decisions you need.

## If the work is shared out

Give each writer one brief, one file to write and the revision. Ask for the text, the files they opened and a ledger of the claims that matter most. Read the ledger against the checkout yourself.
