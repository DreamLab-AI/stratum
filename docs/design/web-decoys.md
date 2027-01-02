# D40 · A web decoy server is published as a guide and is not deployed

[Decision register](ADR.md) · [Add-ons (D36)](addons.md) · [Skill modules (D29)](skill-modules.md) · [Module `webdev`](../../skills/webdev/README.md) · [Cyber-response sidecar (D35)](cyber-response-sidecar.md)

**Proposed 28 December 2026. The guide is written; nothing is deployed, and the tool has not been started on any network.** What was run was offline and is listed under [evidence so far](#evidence-so-far). Records the state of one third-party tool, TokenMire, after the owner asked for it twice. On 26 December: "add this as a skill to out todo list under webdev, as a defensive system", with the address of its repository. On 28 December: "scaffold the whole of tokenmire, it's got real usefulness to disincentivise attack but we don't need it yet, mostly breadcrumbs to upstream and adr to reflect the state". The owner has not yet read this page.

**Owner decision, 2 January 2027:** accepted as a guide only. Nothing is deployed, and this permits no deployment.

**Independent reading.** The reading that [D36](addons.md) requires of every add-on was made on 28 December 2026, of the first draft of the guide and this page. It found two blockers. The first: under the settings the draft recommended, the tool served a decoy tool configuration that tells a visitor's agent to run a package from a public npm scope the operator does not hold, and the draft's statement that only two outside names remained was false. The second: the draft said the tool's evidence was a single trial, when its repository describes seven rounds. Both were corrected, with the smaller points the reading raised. A second independent reading, also on 28 December 2026, confirmed those two blockers fixed and found a third: the corrected guide told the proxy to refuse "paths ending `/.git/config`", and the tool reads a path more loosely than that (it ignores letter case, trailing slashes and `.` segments), so the same decoy was still served at `…/config/`, in upper case and at `…/config/.`. The guide was changed to recommend an allowlist at the proxy, with a pattern on the normalised path as an alternative. A third independent reading, the same day, confirmed the allowlist sound and found the alternative bypassable: the tool's URL parser lets `..` remove an empty segment, so `P//..` is the decoy `P` to the tool and its parent directory to nginx, and a pattern forwards it. The alternative is removed. The allowlist is now the only arrangement the guide supports, with an nginx example and test requests, and the guide says that an operator who wants rotation or onward pages is not covered by it. A fourth independent reading, the same day, found no blocker and left wording notes: the rotation settings belong in the guide's configuration block, three sentences still spoke of a daily window, and this page's deployment condition needed a positive check. Those notes are applied in the change that publishes this page, together with a rebase onto the main branch as it stood that day, and that change was checked by the same reader.

## Where things stand

| Question | Answer on 28 December 2026 |
|---|---|
| Has the tool been assessed? | Yes, by one reader, from its source at one commit |
| Has the guide been read independently? | Four times on 28 December 2026. The first reading found two blockers; the second confirmed them fixed and found one on the proxy rule; the third confirmed the allowlist and found the pattern alternative bypassable, which was removed; the fourth found no blocker and left wording notes, applied here with a rebase and checked by the same reader |
| Is anything published here? | A guide: the skill `web-decoy-tarpit` in a new module, [`webdev`](../../skills/webdev/README.md) |
| Is any of the tool's code here? | No. Only its licence file, unchanged, beside the guide |
| Is it deployed anywhere in the estate this project serves? | No |
| Has it been run? | Not on a network, and not as a server. Offline only: its own tests once, with an unclean result that was not explained; three of its command-line commands; its request handler called in-process, with no socket open |
| Is it needed now? | No, by the owner's own word |
| Is anything built around it: a command, a sidecar, an image layer, a provider, an alert route? | No |
| Is it in a release? | No |

## Context

TokenMire (<https://github.com/jmckinley/tokenmire>, MIT) is an HTTP server that answers requests for paths no visitor was invited to ask for, such as a configuration file or an internal console, with invented content, and records who asked. It also hands out invented credentials and recognises them if they come back. Its authors present it as a way to slow automated attackers and make them spend their model budget.

The reading found three things that shape this decision. The [skill's own record](../../skills/webdev/web-decoy-tarpit/references/assessment.md) has the detail and the source lines.

1. **The idea is sound as detection and unproven as deterrence.** A hit on a decoy path is a good signal. The claim of cost to an attacker rests on the project's own trials: seven rounds, each a few minutes of an AI agent or model that the project itself set against an instance on the same machine, across versions 1.0.0 to 1.2.0. No round compares against a site without the decoy, no outside party ran or repeated one, and none is reported for the pinned version. The "tokens burned" figure is response length divided by four, counted by the tool and not by the attacker. No independent replication was found.
2. **The project is a week old.** One author, six releases in six days, created 21 December 2026.
3. **Its defaults are wrong for a public site.** At the commit read, it listens on every interface without TLS, replaces a site's `robots.txt` when run as a Node server or middleware, sends no indexing directive, has no list of permitted crawlers, records what is typed into its decoy sign-in page with passwords, and names a domain in its decoys that can be a stranger's. It also serves, by default, a decoy tool configuration whose entry is the command `npx -y @platform/<word>-mcp`: an agent that adopted it would run a package from a public npm scope that belongs to whoever holds it. Each of these has a setting or a proxy rule that answers it, and the guide's settings turn the whole family that file belongs to (the tool's "AI lures") off. Four outside names then remain in decoy content, which no setting removes: a GitHub account named after the first label of the hostname, a storage bucket name built from the same label, and the public npm and Terraform registries. The guide lists them, and has the proxy forward only an exact list of paths the operator has reviewed, so that the Git decoy is not served unless the operator holds the account. It offers no deny pattern.

## Decision

1. **Publish a guide, carry nothing.** The skill tells an operator how to fetch the tool from its own repository, verify the commit, change the unsafe defaults and handle what it records. No source, test, document, image or configuration of the tool is copied here. D36's practice for third-party work is to pin the source, keep its licence beside whatever is carried, and fetch a large engine instead of vendoring it; this goes one step further, because there is no command of ours for the engine to sit behind. What is carried is the licence file alone, unchanged, since the guide quotes its disclaimer.
2. **Pin a full commit.** `7f01a6f36df3da9a36c98347e89d337725216916`, which the release `v1.4.0` named on 28 December 2026. Not the tag, not a published image, not the newest release.
3. **A new module, `webdev`.** No existing module covers running a website. `seo` reviews a site's search evidence from local files and `engineering` holds development method. The owner named the heading.
4. **A descriptive name.** The skill is `web-decoy-tarpit`. D36's practice is that an upstream product name is disclosed or dropped; here nothing of the product is carried, so the name is dropped from the skill and disclosed in its description, notice and README, where a search for "TokenMire" finds it.
5. **Detection is the stated purpose.** The guide presents the tool as a honeypot and canary for sites the operator owns, gives deterrence as the project's aim and says it is unproven: supported by the project's own trials and by nothing independent. Nothing published here repeats the project's cost figures as results.
6. **Passive only.** The guide refuses help with anything done to a visitor, including a decoy that sends a visitor's tooling to fetch or run something from a place the operator does not control; with delays raised to punish; with trusting the decoy identity provider, with canaries on systems the operator does not own, and with deployment on or tests against anyone else's host. The guide's settings therefore keep the tool's AI lures off, at the cost of the detection they add, and allow them only to an operator who holds the npm scope they name. This boundary is part of the decision, not a matter of the guide's wording, and a later change to the guide keeps it.
7. **No legal position.** The guide quotes the upstream disclaimer, which puts lawful and authorised deployment on the operator, and adds no advice.
8. **Not deployed, and nothing here permits deploying it.** Publishing the guide is not a decision to run the tool in the estate. That needs the conditions below and the owner's word.

## Before the estate deploys it

All of these, recorded where the deployment is recorded:

1. **A reason.** A named public site, a named person responsible for it, and a stated purpose that detection serves. "We don't need it yet" is the present state.
2. **Someone reading.** A named reader of its alerts, a retention period for its records, a list of who may see them, and the owner's answer on what visitors are told. Its records can contain passwords typed by people who mistook the decoy for a real page.
3. **Terms checked.** The hosting and content-delivery terms that apply to that site read for rules on decoy content and held-open responses. This project's own public origin sits behind a content-delivery provider (D14), whose terms are among them.
4. **The pin read again** on that day, by the rule in the next section, and the project still maintained.
5. **Its tests explained.** A clean run of the tool's own tests on Node 24 at the pinned commit, or each failure accounted for. The one run so far, on Node 22 inside a network guard, ended with 630 of 682 passing, 1 failing, 50 cancelled and 1 skipped, causes unknown.
6. **A staged run on a host the estate owns**, following the guide as written, with the result under `docs/evidence/`: the port closed from outside, TLS at the proxy, the indexing header present, the site's own `robots.txt` intact, `/mcp` and `/v1/models` answered as missing pages, crawlers and monitors exempted, a listed path served through the proxy and appearing in the tool's event log; a saved fetch, through the proxy, of every path on the proxy's list, searched for `npx`, for a `"command"` entry and for any host outside the site's domain, finding none of the first two and no outside name except those the guide lists for a decoy the operator chose to list; every path that `paths` prints and the operator struck from the list answered by the proxy itself; the guide's test requests for a Git-configuration path and a Terraform-state path (as listed, with one and three trailing slashes, with `/.`, `/%2e`, `/x/..`, `//..` and `/x//../..` appended, with a query string, and all of those again in upper case, sent with `curl --path-as-is`), each answered by the proxy and none adding a line to the tool's event log, and a decoy sign-in submission appearing in the log as the guide says it will.
7. **Not on a node's gate.** A Stratum node's public origin serves members. Putting decoys under that hostname is a change to the node's public surface and needs its own decision. This one covers only a separate website.
8. **No claim of deterrence** in anything the estate publishes about the deployment, unless evidence from someone other than the tool's own project exists by then.

## Before more is carried here

The guide is the whole of what is published. A wrapper command, a configuration generator, an image, a sidecar or a route for its alerts would each be an add-on under [D36](addons.md) and pass its gate: an independent reading, provenance, a clean build, whole, and a statement of what was not checked. Two further conditions apply to this tool:

- a deployment under the section above has run long enough to show what the wrapper is for;
- the tool is fetched at a pinned commit with a recorded digest and never vendored, unless upstream stops publishing it.

## Before the pin moves

The guide describes one commit. It moves to another only when, for the new commit:

1. every change between the two commits has been read, or the whole tree again if that is shorter;
2. each row of the guide's [settings reference](../../skills/webdev/web-decoy-tarpit/references/settings.md) has been checked against the new source, and its line numbers corrected;
3. the licence file has been compared by digest, and read again if it differs;
4. upstream's own checks are seen to have passed for that commit;
5. the guide's dates, the notice and this page are changed in the same commit;
6. the change has the independent reading D36 requires.

There is no schedule for this. A pin that nobody uses does not need to follow a project that releases most days. The trigger is a deployment under consideration, a security fix upstream that touches something the guide relies on, or a reader reporting that the guide no longer matches.

## Alternatives considered

- **A section inside D36.** D36 is the rule for add-ons and its open points already hold one tool that was asked about and not yet looked at. This tool has been looked at and has a state, conditions and a boundary of its own, which is what a numbered page is for. The owner asked for a decision record.
- **Vendor the source as a command family.** It is small and has no dependencies, so it would be easy. It would make this repository the publisher of a week-old security tool whose behaviour changes most days, for a use nobody has yet.
- **Wrap it now** in a first-party command that applies the safe settings. Worth doing only once a deployment shows which settings matter in practice. Until then the wrapper would be untested code around untested code.
- **Write a decoy server here.** Within reach in Rust, and it would avoid the defaults listed above. Nothing justifies the work while the need is "not yet" and the benefit is unmeasured.
- **Record nothing until it is needed.** The owner asked for the trail to upstream now. The assessment is also cheaper to keep than to repeat.

## Not decided

- Whether the estate will ever deploy it, on which site, and who would own it.
- Whether the skill should carry the product's name. The record's practice points to a descriptive one; the owner called it "tokenmire" both times.
- Whether `webdev` is the lasting home, or whether this skill moves to a security module if one is published.
- Whether its events should ever reach the cyber-response work proposed in [D35](cyber-response-sidecar.md). Nothing connects them today.
- Who reads the pin again, and whether the guide is withdrawn if nobody has by a given date. A guide to a fast-moving tool goes stale without anyone noticing.
- Whether the estate wants any decoy at all on its public sites, as a matter of how it treats visitors.

## Review trigger

The first proposal to deploy it; upstream archived, relicensed or without a commit for six months; a published, independent measurement of whether decoys of this kind deter automated attackers; or a report that following the guide caused harm to a site or a visitor.

## Evidence so far

Read on 28 December 2026: the tool's source at the pinned commit, its licence, security note, environment example, container and workflow files; its trial reports, launch notes and presentation pages in full, and its five PDF files as extracted text; GitHub's records for the repository, its contributors, releases, the tag and the commit's checks; Docker's reference pages for `docker run` and for publishing ports, and nginx's for `location` and `proxy_pass`.

Run, with no network and no listening socket: the tool's `init`, `doctor` and `paths` commands on a scratch configuration; its request handler in-process for the statements the guide makes about headers, the tenant domain, the sign-in record and severity ratings; and a sweep of the same handler over 40 seeds for every outside name a decoy emits under the guide's settings, and over 15 seeds with the AI lures on, which reproduced the first blocker; and a simulation of the proxy allowlist in front of the handler, 168,000 requests in the path spellings the tool accepts and some it does not, of which 39,724 were forwarded, none carrying an outside name from an unlisted decoy and none answered as a different decoy. The nginx example was written from nginx's documentation and was not loaded into nginx. Taken from an earlier run the same day and not repeated: its test suite.

Not done: any deployment, any start of the server, any run on Node 24, any repeat of the project's trials, and any run of a real reverse proxy.
