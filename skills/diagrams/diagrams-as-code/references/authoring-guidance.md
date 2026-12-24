# Choosing evidence for a diagram

## Draw only the order the code establishes

A sequence diagram implies an order. Check whether each message must happen before the next. When handlers run independently, draw their dependencies as a graph or mark the parallel paths explicitly. A table of entity relationships may explain a storage model more clearly than a request trace.

## Cite the smallest useful source

A large entry point changes often. Cite the narrowest line that proves the claim and the stable callee where one exists. For an edge that crosses a queue, trace both the producer and consumer. Check feature switches and defaults before labelling a route active.

## Review meaning after checking line numbers

The checker flags blank lines, isolated braces and out-of-range citations. A perfectly valid line can belong to a different branch of the code. Read the surrounding function at the declared revision and confirm the direction, conditions and result of each edge. Remove or qualify claims that lack evidence.
