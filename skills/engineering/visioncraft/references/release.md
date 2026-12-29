# Publish, merge and release

Use this before the first push to a public place, and before a merge or release
that other people or systems consume. Project policy and the owner's
authorisation decide whether to proceed; this lists what to know first.

## Before a branch becomes public

- Scan every commit and every commit message in the range, not only the tip.
  Look for secrets, private names, personal addresses, machine paths and
  private repository names. A push publishes the whole range permanently.
- Build the list of private names from the private source itself, and search
  for those. A secret scanner does not know them.
- Fold a privacy fix into the commit that introduced the text. A later commit
  leaves the text in history.
- Describe such a fix without naming what leaked, in the message, the test and
  the report.
- After rewriting unpublished history, keep a map of old to new commit ids and
  update every citation of the old ones. Prove it in a fresh clone of only the
  published branch: the old objects still resolve in your own checkout. Mark
  the old line as never to be pushed. Do not rewrite published history without
  the owner's explicit decision.

## Before merging

- Read what the merge triggers: deployments, package publication, migrations
  and scheduled jobs. In some repositories a push to the default branch is the
  release.
- Work through a pull request; do not push straight to a default branch.
- Require green CI and, where the risk warrants it, an independent review of
  the final revision. Commits added after the review need their own.
- Run the checks the way CI runs them, including jobs that install nothing or
  use a pinned older tool. A script that passes beside installed dependencies
  can fail in a job that has none.
- Read the failed job, not the badge. A required summary check that accepts only
  success also fails when a job was cancelled; rerun that job rather than
  hunting for a defect or overriding the check.
- Do not leave a check red by design. It hides the next real failure.

## Before releasing or deploying

- Record the rollback point and the exact steps back before you start. Some
  deployments replace their own history, so save the current output first.
- Release in dependency order. Move a consumer's pin only after the release
  exists, and test the consumer against the released artefact. A consumer that
  uses a new option before its pin moves fails at its own gate.
- List settings an operator must now supply, and what happens without each.
- Afterwards, observe the destination: published, adopted and running are three
  separate facts.

Use [quality gates](quality-gates.md) to choose the checks and
[review evidence](review-evidence.md) for release and consumer receipts.
