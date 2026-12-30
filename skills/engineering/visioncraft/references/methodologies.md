# Domain boundaries, decisions and tests

## DDD where the domain needs it

Identify the language users employ, the invariants that belong together, and
the systems that own them. A bounded context makes the meaning of a term
explicit; it is not automatically a service or repository. Draw a context map
where upstream/downstream ownership or translations can explain a defect.

Use entities for identity across change and value objects for validated values.
An aggregate should protect a small coherent set of invariants. Reference other
aggregates by identity rather than sharing mutable internal state. Domain
events make cross-context effects visible, but delivery, ordering and retry
guarantees still need an implementation and tests. A repository interface can
express persistence needs without requiring a generic framework.

Choose these patterns because they clarify the domain. A small CLI or local
repair does not need a full domain model, speculative factory or event bus.

## Decisions with an inspectable boundary

Create an ADR for a consequential tradeoff that would otherwise surprise a
maintainer. Record context, alternatives, chosen constraints, consequences,
status and the decision authority. Use the project's existing format and IDs;
[the template](../assets/adr.md) is available when none exists.

Relationships such as `depends_on`, `amends` and `supersedes` help readers follow
change. Validate that references resolve and statuses make sense. A consistent
decision graph still does not establish agreement with source code.

For records claiming implemented behaviour, identify the inspected full commit
and nonempty governed paths. A staleness check should detect changes to those
paths, dependencies or policies that could affect the claim. Verify the gate
actually selects records: an opt-in check with no opted-in paths protects
nothing. Staleness is a review queue, not a verdict that the decision is wrong.

Land the code before stamping its decision record. Compare governed paths with
the inspected revision; do not stamp the preceding commit while changing the
same implementation in the documentation commit. Proposed/rejected designs can
have no verified implementation revision. Record acceptance according
to existing project authority, including an already authorised decision.

When a path changes, distinguish cosmetic movement, semantic change and unknown
impact. Recheck the actual contract before refreshing the stamp. Reopen the
decision if behaviour or a tradeoff changed. An available independent review
can help with material drift; it does not replace the evidence or impose an
extra approval ceremony for every documentation update.

Treat a status as a claim to check against code, not as evidence. A record that
still tells readers to use a retired tool, path or unsafe route is a hazard: put
a dated note at the top saying what is true now, and leave the original text.
When you apply a recommendation under a general instruction, record it as that.
Never write it as the owner's ruling; the owner must be able to see what they
actually decided.

## Written-out steps before code

Write the steps down before the code where the order of events is what can go
wrong: a retry, a migration, a protocol, two writers, anything that can stop
half-way. A change with one branch and one call does not need it.

1. Name what comes in, what goes out and what is stored in between. For each
   step say what it reads, what it changes and what happens if it fails there.
2. Say how every loop, wait and retry ends, and what is true each time round.
3. Include the awkward inputs: none, the largest allowed, the same request
   twice, and one that arrives after the work was abandoned.
4. Play two cases through by hand, writing the state after each step. One is
   ordinary. Choose the other to break the plan.
5. Say what grows with the input: the work, the memory and the calls to anything
   outside.

The steps are ready when both cases finish where the requirement says, each
failure has a step that deals with it, and no step hides a question nobody has
answered. If a case ends elsewhere, mend the steps or go back to the
requirement. Starting to code does not settle which of the two is wrong.

A case played by hand shows that the plan agrees with itself, not that the
program works. Make the two cases the first tests. Keep the written steps only
while they say something the code does not. Where a way that was not taken
affects a public interface, put it and the reason in the decision record.

## TDD and BDD

Choose a behavioural seam. In the red phase, observe failure for the expected
reason with valid setup and a supported control. In green, implement the
smallest sufficient change. Refactor only while relevant tests remain green.
Use descriptive scenario names and arrange/act/assert structure where it helps.

Unit tests establish local rules; contract tests compare producer and consumer;
integration and end-to-end tests establish the journeys they actually reach.
Avoid tests that mirror a literal constant or an implementation branch without
testing meaningful behaviour. Keep failure effects and negative cases beside
valid success cases.

BDD scenarios can express shared examples; EDD records broader intent and
counterexamples before they become stable tests. Link regression-critical
expectations to executed checks as described in [EDD](edd.md). An isolated
source repair, a passing test and a deployed fix are separate facts.
