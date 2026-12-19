---
name: github-release-management
description: Prepare and verify release tags, changelogs, checksums and GitHub release assets.
---

# Prepare a release

Set REPO, TAG and REV to the approved repository, release tag and full commit. Verify them before publishing.

```sh
git status --short
git rev-parse --verify "$REV^{commit}"
git tag --points-at "$REV"
gh release list -R "$REPO" --limit 15
gh run list -R "$REPO" --commit "$REV" --json databaseId,workflowName,status,conclusion,url
```

Read the repository release procedure. Compare the previous published tag with REV, including breaking changes, migration steps and rollback compatibility. Run the documented build in a clean environment. Record artefact names, sizes and SHA-256 digests. Check package and lockfile versions and test any installation instructions.

Prepare draft notes locally. Check for an existing tag and release, including drafts. Never move a released tag or replace an asset silently. When publication is authorised, use the repository's release workflow and verify the resulting tag target and downloaded asset hashes. Report any partial publication before retrying.
