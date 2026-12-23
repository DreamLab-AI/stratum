# Complexity review prompts

Use these as questions for investigation. Look for a counterexample before making a recommendation.

| Pattern | Evidence to seek | Simpler alternative to test |
|---|---|---|
| Single implementation interface | Implementations, mocks, third-party consumers, lifecycle and privilege separation | A concrete type behind the same module boundary |
| Plugin machinery | Independently installed packages, separate grants, upgrade cadence and uninstall behaviour | Direct registration for trusted built-ins |
| Generic types everywhere | Real combinations of parameters and compile cost | A domain type with named constructors |
| Distributed services | Failure domains, resource isolation, traffic and deployment ownership | A local module or finite job |
| Cluster orchestration | Availability targets, failover exercises, node constraints | A supervised service with a recovery drill |
| Asynchronous events | Ordering, retries, replay, fan-out and latency | A synchronous transaction with clear failure semantics |
| Custom infrastructure | Required guarantees absent from maintained alternatives | A pinned, supported component |
| Configuration sprawl | Settings ever used and combinations tested | Defaults with named, tested overrides |
| Defensive branches | Paths reachable via corrupt input, version skew or cancellation | A validated boundary with tests for each refused case |
| Test and CI overhead | Regressions uniquely caught and delay per change | A targeted check plus the relevant release suite |
| Premature optimisation | Representative traces and baseline variance | Revert one optimisation in an isolated benchmark |
| Excessive decomposition | Components touched by one change and consistency requirements | One cohesive module for the use case |
| Domain layers | Business invariants enforced and duplicated translations | Preserve the invariants in a smaller model |
| Type machinery | Concrete invalid states prevented and diagnostic clarity | A narrower type or a validated constructor |
| Framework dependency | Supported targets, onboarding cost and upgrade history | A minimal implementation of the same user journey |

When several patterns overlap, count each cost once. Include the cost of migration and the effect on rollback in the comparison.
