# What was checked, and what was not

Written on 28 December 2026 for TokenMire at commit `7f01a6f36df3da9a36c98347e89d337725216916`. Paths are relative to the root of that checkout. This is a record of one reading, not an endorsement and not a security review of the program.

## The project

| Fact | Value | Where it was read |
|---|---|---|
| Repository | <https://github.com/jmckinley/tokenmire> | |
| Commit | `7f01a6f36df3da9a36c98347e89d337725216916`, authored 27 December 2026, 03:17 UTC | GitHub's commit record, 28 December 2026 |
| Release naming it | `v1.4.0`, an annotated tag that resolved to this commit on 28 December 2026. A tag can be moved; the commit is the pin | GitHub's tag record |
| Licence | MIT, "Copyright (c) 2026 TokenMire Contributors", followed in the same file by an additional disclaimer of three clauses: no security warranty; no legal advice, with the user responsible for lawful and authorised deployment; assumption of risk. The disclaimer adds no restriction on use or redistribution. GitHub's licence detector does not classify the file | `LICENSE` 1–21 and 23–47, kept beside this skill as `LICENSE-TOKENMIRE` |
| Dependencies | None. No lock file, no install scripts | `package.json` |
| Runtime | Node, "22.18.0 or later" declared; its own automated checks and its container image use Node 24 only | `package.json` 42; `.github/workflows/ci.yml` 18, 40; `Dockerfile` 1 |
| Age | Repository created 21 December 2026. One contributor. Six releases between 21 and 27 December 2026 | GitHub's repository, contributor and release records, 28 December 2026 |
| Upstream checks | Its three check jobs (tests and types, a Worker run, a container start) reported success for this commit | GitHub's check records for the commit, 28 December 2026 |

A project one week old with one author and a release most days is early software. Expect behaviour and defaults to change between commits, which is why the guide is tied to one.

## What it is

Read in the source, not taken from its description:

- An HTTP server for Node, a container image, a middleware function and a Cloudflare Worker. The standalone server listens for plain HTTP on port 8787 and names no address, so it accepts connections on every interface (`src/server.ts` 24–25, 49).
- The request path decides whether it answers at all. The paths come from a catalogue derived from a seed, 42 of them by default in seven kinds, changing every 24 hours (`src/core/types.ts` 319–321). What it answers with also depends on the `Host` header, which supplies the domain named in the content, on the method, and on any credential the request presents: some decoys refuse a request without one and answer differently to a value the program handed out earlier.
- It serves invented configuration files, data dumps, a sign-in page and freshly generated private keys. By default it also serves a family its source calls AI lures: imitations of a tool server, a model gateway, an identity provider, an object store and a cluster API, and decoy AI configuration files. The guide turns that family off.
- It only answers requests. No code path was found that connects to a visitor. Outbound requests go to an alert address, a log receiver and an AI provider, each only when the operator configures it, and from the Worker to the operator's own origin (`src/core/http-retry.ts` 93; `src/core/ai-synthesizer.ts` 177, 208; `src/adapters/cloudflare.ts` 285, 359).
- No decoy prose was found that addresses instructions to a visitor's language model, and upstream's security note states that intent (`SECURITY.md` 12). **One decoy does direct a visitor's agent, though, by configuration and not by prose.** With the AI lures on, which is the default, a decoy tool configuration file carries a server entry `"command": "npx", "args": ["-y", "@<scope>/<word>-mcp"]` (`src/core/llm-lure.ts` 187–207), where the scope is the operator's hint or, with no hint, the literal `platform` (`src/core/ai-canaries.ts` 171). An agent that adopts the file would fetch and run a package from a public npm scope that is not the operator's. The program itself connects to nobody, so "it only answers requests" stays true; "passive" in the sense of leaving a visitor's tooling alone does not, until that family is off. The guide's settings turn it off, and [the settings reference](settings.md#what-the-ai-lures-emit) lists what else it emits.
- It has no list of permitted crawlers and sends no indexing directive: a search of `src/` for crawler names, `noindex` and `X-Robots-Tag` finds none.

The behaviours the guide asks the operator to change are set out, with their lines, in [the settings reference](settings.md).

## Does it work?

Two separate questions.

**Does it detect?** A request for a path that exists only in the decoy catalogue is, by construction, a request nobody was invited to make, and a value that a decoy handed out and that later comes back identifies who was given it. That reasoning is sound and is how canaries are ordinarily used. It was not measured here: no deployment was run and no real traffic was observed.

**Does it deter, slow or cost an automated attacker?** That is the project's stated aim and its headline. The repository's own account of its evidence, read in full on 28 December 2026 (the files are listed at the end of this section):

| Question | What the repository says |
|---|---|
| How many trials | Seven "rounds" of what it calls black-box red-teaming. The first three carry times on 23 December 2026; the deck that reports all seven is dated 25 December |
| Against what | An instance of the program on the same machine as the attacker, at a loopback address; the recorded attacker address is loopback. Round 1 was against version 1.0.0; rounds 2 and 3 against builds changed after it, with no version stated; rounds 4 to 7 are given as versions 1.1 and 1.2, round 7 as 1.2.0. No round is reported for 1.3.x or for 1.4.0, the version this guide pins |
| Run by whom | The project. The attacker is given as the coding agent Claude Code in round 1 and the model `claude-fable-5-2` in rounds 2 to 7, each started by the project in a directory without the source and limited to `curl`. The same agent and model are also given as writing the fixes and reviewing the code between rounds. The materials call the runs "independent" in that sense: a separate session with no access to the source |
| An outside party | None is named as having run, witnessed or repeated a round. The materials ask readers for criticism; none is reported |
| A comparison without the decoy | None. No run of the same agent against a site without decoys, or with delays off, is described |
| What was measured | The program's own counters. Round 1: 41 decoy hits, 17 onward pages, 96,387 bytes served, about 24,104 "tokens", 20.1 seconds of added delay, 3 returned values recognised, over 2 minutes 36 seconds. Round 2: 49 hits, 94,730 bytes, about 23,692 "tokens", 34.7 seconds, 5 returned values. Round 3: 52 hits, 27.2 seconds, 3 returned values. Round 5: 75 hits and 64 returned values. Round 6: 82 hits. Round 7: 93 hits, 130 returned values, about 16,600 "tokens", 32.6 seconds. Round 4 has no figures of its own |
| What "tokens" means | Not anyone's model usage. The program computes it as the length of each response body divided by four (`src/core/tarpit-engine.ts` 1496). No figure from the attacking side is given: not its token count, its cost, nor how long it would have taken otherwise |
| What the rounds were used for | Mostly to find and remove signs that give the decoy away, and faults in the program. The reports for round 1 give 21 failures of 26 tests the agent wrote, and list the fixes |

Read fairly, that is evidence that the program records an automated client that follows its links and reuses its handed-out values, and that the author worked to make it harder to recognise. It is not evidence about deterrence: the trials were the project's own, on the author's machine, lasted minutes, had no comparison, and measured delay and bytes on the serving side. No independent replication was found in the repository. Whether any exists elsewhere was not looked for.

So: treat detection as the purpose, and deterrence as an aim supported only by the project's own trials. Do not repeat the project's cost figures as results.

The same materials compare the program with other products and projects by name. Those comparisons are the author's; none of the named work was read for this guide, and nothing here relies on them.

Read for this section, all under `docs/` in the pinned checkout unless marked: `RED_TEAM_REPORT.md`, `LAUNCH_POSTS.md`, `LINKEDIN_ARTICLE.md`; the pages `red-team-report.html`, `tokenmire-redteam-deck.html`, `tokenmire-live-attack-deck.html`, `tokenmire-overview-deck.html` and `tokenmire-deck.html`, as text; the five PDF files as extracted text, which matched those pages in what they say about trials; the root `README.md` (line 120) and `CHANGELOG.md` (line 81). The seven-round statement is at `LAUNCH_POSTS.md` 9 and 47 and in the two red-team decks; the per-round figures are in `RED_TEAM_REPORT.md` 30–44 and the live-attack deck. Not read: the videos the README links to, which are release downloads and not in the checkout; the project's website; and anything published outside the repository.

## What was run here

Nothing was deployed, and no instance was started on a network.

- The program's own test suite was run once on Node 22.23.3, the version on the reviewing machine, inside a guard that refused outbound connections and forced listening sockets onto loopback. One test file of 78 tests was left out because it listens on every interface. Of 682 tests, 630 passed, 1 failed, 50 were cancelled and 1 was skipped. The causes were not established. The guard, the Node version and the program are all candidates, so this result shows neither a fault in the program nor its absence. It was not run on Node 24.
- `init`, `doctor` and `paths` from its command line were run against a scratch configuration and behaved as the guide says.
- The request handler was called in-process, with no socket open, to confirm statements in the guide: a header set through `MIRROR_HEADERS_JSON` appears on a decoy response, and a quoted value is dropped without an error; the tenant domain follows the table in the settings reference, including for a name without a dot and an IPv6 address; a form posted to the decoy sign-in page appears in the event as posted; and the ratings in the settings reference's blocklist table.
- The same handler was swept in-process for the names decoys emit. With the guide's settings except that rotation was left on, to see two sets of paths for each of 40 seeds, about 28,000 responses: no `npx`, no `"command"` entry, no scoped package name, no container registry, and no host outside the test hostname's domain except `github.com`, `registry.npmjs.org` and `registry.terraform.io`, each at one path shape. With the AI lures on and everything else the same, 15 seeds: the `npx` entry naming `@platform/…` appeared 63 times, always in a file whose path ends `mcp.json`. The settings reference gives both lists.
- The proxy allowlist was simulated in front of the same handler: request paths in the spellings the program accepts (letter case, trailing slashes, `.` and `..` segments and their `%2e` forms, an empty segment followed by `..`, leading slashes, query strings) and in spellings it does not, 168,000 requests over 20 seeds, passed through a filter written from nginx's documented normalisation. The allowlist forwarded 39,724 of them; none carried an outside name from an unlisted decoy and none was answered as a different decoy. A deny pattern tried in the same simulation was got round by `P//..` and its relatives, and the guide offers none.

## What was not checked

- Any deployment: behind a real proxy, in a container, as middleware or as a Worker. The container and proxy steps in the guide were written from the source and from the upstream Dockerfile and were not executed.
- The Worker adapter beyond the passages cited. Its durable state and synchronisation code was not read closely.
- Whether the decoy content is convincing, to a person or to an automated tool.
- Resource use under load, and whether the concurrency limits hold.
- The claims in the project's trial reports and presentations. They were read, as the section above says, and not tested: no round was repeated, and the logs behind their figures are not in the repository. The two guide documents under `docs/` (`USER_GUIDE.md`, `INSTALLATION.md`) and `SETUP.md` were searched for statements about trials and not otherwise relied on. The PDFs embed subsets of two proprietary system fonts. Nothing from that directory is carried here.
- Any real reverse proxy. The nginx example in the guide follows nginx's documentation as read on 28 December 2026 and was not loaded into nginx; how a given proxy and version normalises a path is for the operator to establish with the guide's test requests.
- Whether the sweep of decoy content was complete. It followed links and posted to the endpoints it knew of; a response it never asked for was not seen.
- The law. Whether a decoy of this kind is lawful, what notice visitors are owed, and how captured sign-in attempts must be handled depend on the place and the site. The guide says only that the operator must answer those questions.
- Any commit after this one.
