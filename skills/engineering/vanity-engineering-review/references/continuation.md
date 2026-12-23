# Continuation review

Record the affected release, accountable owner, expected benefit, current baseline, data source, cost cap, review date and recovery path. Agree thresholds before seeing the outcome.

| Decision | Evidence needed | Action |
|---|---|---|
| Stop a rollout | A demonstrated breach of an agreed hard constraint, such as cross-member access | Follow the existing incident or rollback procedure within granted authority. Preserve a reproducible example. |
| Review the approach | Maintenance time, cost or defects exceed the agreed threshold across the observation period | Compare repair, simplification and replacement on the same workload. Name the decision owner and next review date. |
| Continue | The target outcome was measured and the required controls still pass | Record the next expiry date, residual risks and who will maintain it. |

Before proposing retirement, check dependent users, dormant recovery paths, retained data, migration support and reversibility. Never treat a gap in telemetry as proof of disuse. Record the owner’s decision and link it to the original requirement or ADR.
