---
name: skill-builder
description: Write a new Stratum skill for a repeatable workflow, review and test it and choose between a member installation and a reviewed node release.
---

# Build a skill

Choose a unique lower-case directory name with hyphens. Create SKILL.md with YAML name and description. State when the skill applies, required inputs and permissions, steps, observable success, and what to report on failure. Use relative links to references and scripts. Exclude credentials, generated caches, absolute host paths and unrelated files.

For a personal skill, confirm a private member store is configured and test a copy in an empty temporary store. Member skills remain unreviewed. An operator name takes precedence. After explicit installation consent, use `stratum-skills add "$DIR"` and verify discovery through skills_search and skills_load. Use `stratum-skills remove "$NAME"` only for a requested removal.

For a reviewed release declare the command, MCP, credential, sidecar and destination requirements in the operator catalogue. Run a strict build with a new output directory, inspect the generated index and run stratum-skills check inside the intended workspace. Verify a successful example and repeat with a dependency absent. Check projection across the chosen harnesses and preserve user-owned settings. A skill description grants no tool authority.
