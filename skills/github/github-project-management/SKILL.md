---
name: github-project-management
description: "Plan sprints and organise GitHub project boards. Group issues by deliverable, triage dependencies and update authorised project fields and labels."
---

# Triage project work

Set REPO to an authorised owner/name. Check the authenticated identity and confirm the project owner and number before changing anything. Keep tokens out of output.

```sh
gh issue list -R "$REPO" --state open --limit 100 --json number,title,labels,assignees,milestone,url
gh issue view "$ISSUE" -R "$REPO" --json body,comments,closedByPullRequestsReferences
gh project item-list "$PROJECT" --owner "$OWNER" --limit 100 --format json
```

Check pagination before drawing totals. A missing project scope or private item can hide dependencies. Report that limitation. Group issues by deliverable, owner, dependency and acceptance check. Cite URLs and identify suspected duplicates without closing them. For an authorised change, inspect current labels and field IDs, apply only the requested delta, then re-read the item. Do not replace an entire board from a partial listing.
