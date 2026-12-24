---
name: security-testing
description: Review authorised local source snapshots for exposed secrets, insecure configuration and code patterns using offline checks. Verify repairs with regression tests.
---
# Local defensive review

Work on a dedicated trusted snapshot. Record its revision, the approved scope and the checks requested. Keep findings in the private workspace. Use the member's stratum-review command and a reviewed local rules file.

Set SKILL to this skill's installed directory.

```sh
stratum-review snapshot --rules "$SKILL/rules/logging.yml"
```

The supplied semgrep rule flags a narrow Python logging pattern. Choose additional local rules for the project's languages. The command runs gitleaks on files and trivy on configuration. For dependency checks add `--cache /approved/trivy-cache` with a prepared database. Record its age. No database is fetched. These checks exclude repository history, running services and images.

Review the target counts the report gives for Semgrep and Trivy; Gitleaks reports findings only. Exit 0 means no findings in the selected checks, 1 reports findings and 2 indicates an error or incomplete scan. A zero target count leaves that category untested. Report exclusions and missing coverage. Share only approved locations and rule identifiers. Never include matched values. Escalate exposed credentials privately for revocation.

Confirm each finding against the code. For signed requests check that unit tests reject expired requests, reused nonces and signatures for a different body or recipient. Add a failing local regression test for each confirmed defect, repair it and repeat the same checks. Do not contact live targets.
