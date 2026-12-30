# Work with reviewers and other agents

Read the first part when a change needs an independent review, and the second
when several agents work at once. One person or agent can do modest work alone.
Delegate only where the host allows it. A role label does not create a worker,
and nothing here starts one.

## Independent review

**Commissioning one**

- Give the reviewer the requirement, exact revisions, configuration and raw
  evidence. Do not say what the author concluded or which defect you suspect;
  a reviewer handed a conclusion tends to confirm it.
- Ask for a counterexample, not approval, and for the CI commands to be run as
  CI runs them.
- Have the reviewer write its own report file. A coordinator's transcription is
  a second-hand account.
- Review again after the fixes. Fixes are new code, and an improvement added
  beyond the reviewed scope has not been reviewed at all.

**Writing one**

- Change nothing in the repository; work in an exported copy.
- Mark each finding CONFIRMED or SUSPECTED. For confirmed, say *reproduced* (you
  ran it) or *traced* (you read it end to end). For suspected, say what would
  settle it.
- For each finding give the place, the steps, the effect, who can cause it and
  the smallest fix.
- List what you found sound, and what you did not test.
- End with one decisive line: merge, merge after a named condition, or do not
  merge.

Where policy requires a different model family, record the actual execution and
model identities of producer and reviewer. An unknown identity earns no
independence credit. Same-family advice is useful and is labelled as such.

## Several agents at once

- Give each agent its own worktree or clone, and remove it afterwards. Check
  ignored files first, because removal deletes evidence kept there.
- Write briefs that state the goal, exact revisions, what is already ruled out,
  which files the agent owns and what it must not touch.
- Have each agent append to a state file as it goes: done, in progress, next,
  and how to build. A restart then loses nothing.
- Resume a stopped agent by name where the host supports it. A new brief loses
  what the first one learned.
- Cap build parallelism per agent when several build together, and warn them
  that timeouts are unreliable under that load.
- Wait on a process id or a completion signal, not on a search of process
  command lines: the search can match the waiting command itself.
- Recheck a sample of what helpers report, starting with the claims you will act
  on, and mark the rest as unchecked.

### What each part returns

Divide a change by what has to come back, not by job titles. One agent may hold
several parts of a modest change, but a builder's look at its own work is not
the review.

| Part | Comes back with |
|---|---|
| Requirement | Numbered statements, what is out of scope, and for each a case that would show it broken |
| Design | The interfaces and what each does on failure, the ways not taken, and the decisions still open and whose they are |
| Build | The diff at a named revision, the commands run with their output, and what was left undone |
| Test | The cases run and their results, the control that shows the test can fail, and what was not reached |
| Review | A report as described under independent review |
| Coordination | Who owns which files, and which results were accepted at which revision |

### Handing work over

Send: the numbers of the requirements concerned, the revision, the files the next
agent may change and the actions it may take, what was observed (the command and
its output, not a summary of them), what is unfinished, and the one question to
answer next.

On getting it back, before building on it: see that the revision is the one
named, read the diff and check that it stays within the files agreed, and rerun
the checks that the claim depends on.

Before repeating a step that acts outside the repository, such as a message, a
payment or a release, find out what the first attempt did. No answer is not the
same as no effect.

An advisor is most useful before a difficult interface decision, after two
failed repairs and over the final diff. If none is available, reassess the
hypothesis yourself and report any required review as unmet.
