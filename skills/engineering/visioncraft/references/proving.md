# Prove a change holds

Use this when a fix, guard, stateful rule or stated limit matters enough that a
green suite is not sufficient. Pick the parts the risk calls for. A one-line
documentation fix needs none of them; a guard on money, identity, publication
or shared state usually needs all of the first section.

## After any fix

1. **Show the test failing first**, for the product reason, and keep the output.
   If the old code cannot compile against the new test, put the old behaviour
   back inside the new build and run that. Say which you did.
2. **Enumerate the sibling paths and test them.** A fix tends to close the named
   case and leave its neighbour open. Look for another route or transport to
   the same effect, another message or record kind, another spelling of the
   same value (case, encoding, alias, decimal form), another writer to the same
   store, the retry and restart paths, and the old data already stored.
3. **Disable each guard and confirm a named test fails.** A guard whose removal
   no test notices is unproven. If a clause is duplicated, disable each copy:
   a test of one copy says nothing about the other.
4. **Look for the cost of the fix.** Ask who is now refused, displaced or
   delayed, and whether a stranger can cause it on purpose.

## State machines and stateful guards

- Compare the implementation with a small reference model over random sequences
  of operations, with seeds kept. This finds orderings that examples and
  reading miss. Drive the production functions, not a copy of their logic, and
  name the events the generator does not produce.
- Give a lifecycle one writer and an explicit transition table. Add a source
  scan that fails when any other file writes those records, and include
  scripts, migrations and other crates in the scan.
- Send every entry point through one admission function, and validate before
  storing: once bytes are stored or broadcast, every reader needs its own check.

## Failure direction

Decide which way each check fails, then test that direction. A gate that finds
nothing to check must fail, not report success. Try an empty listing, a missing
directory or setting, an unreadable or unparseable input, a partial read and an
unreachable dependency. Refusing is not automatically safe: check that a
supported request still succeeds and that an operator can recover.

## Bounds

A claim about time, size, rate or count ("at most 120 seconds") is a separate
claim from the safety property beside it. Attack the bound itself: fill the cap,
step the clock both ways, use sparse as well as dense traffic. If the bound
holds only under a condition, state the condition wherever the bound appears,
including logs and release notes.

## Contracts between repositories

Hold shared behaviour together with one set of test vectors, copied into each
consumer and checked by hash. Include refusals as well as valid cases. When one
side changes, run a test that crosses the boundary with the real output of the
other side; each side passing its own fixtures does not show that they agree.

## Measurements

Record whether a figure came from a local run or CI, on which revision, and
under what load. Do not believe a timeout or a timing result from a heavily
loaded machine, pass or fail, until it has been repeated alone.
