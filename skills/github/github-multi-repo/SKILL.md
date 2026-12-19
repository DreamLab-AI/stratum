---
name: github-multi-repo
description: Coordinate related changes across authorised repositories, including dependency order and independent verification.
---

# Coordinate repositories

Start with an explicit list of permitted repository names and local roots. Check each checkout separately. Avoid scanning unrelated mounts. For each repository set REPO and ROOT and collect

```sh
git -C "$ROOT" status --short --branch
git -C "$ROOT" rev-parse HEAD
gh repo view "$REPO" --json nameWithOwner,defaultBranchRef
gh pr list -R "$REPO" --json number,title,headRefOid,baseRefName,url
```

Map every changed interface to its consumers and record the revision each consumer tests. Identify compatible release order and rollback points. For an incompatible API, introduce a transition release and test both consumer versions. Preserve local edits and keep commits and reviews separate per repository.

For each change report the original and resulting commit, test command and result, dependencies and remaining blockers. Verify the integrated combination before declaring compatibility. Publish or merge only when requested. If one release fails, stop dependent releases and report which commits are already public.
