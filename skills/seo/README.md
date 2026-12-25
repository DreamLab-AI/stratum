# Module: seo

| Skill | Use it to | Needs |
|---|---|---|
| `toprank` | Review a site's search performance from local evidence: analyse a Search Console snapshot, watch a static build for indexing, robots and markup faults, prioritise keywords, draft content, review titles and descriptions, verify structured data, and prepare answers for citation | `stratum-toprank` and `stratum-page-evidence` ([commands/toprank](../../commands/toprank/README.md)) for the report, the watch and the page check; nothing for the guides |

One skill with six workflows that share one evidence record, thirteen reference files and an example snapshot.

**Everything runs on local files.** Neither command makes a network request or starts another program, and the catalogue names no host. The report reads a snapshot file; the watch reads a built site from disk and never requests a URL. What they cannot see, they do not report: live status codes, redirects, rankings, rendered pages and real-user performance are outside both.

**No Search Console collector is published.** The report needs a snapshot that someone with access to the property has made. The [format](toprank/references/search-console.md) is documented and an [example](toprank/examples/snapshot.json) is included; the tool that fills it from Google's API is not part of this repository.

**The references are examples, and one of them is dated fact.** Eleven references are TopRank's and carry its heuristics: character counts, scoring weights, click-through figures. The skill tells the assistant to treat those as examples. [What has changed](toprank/references/current-guidance.md) was written here on 25 December 2026 from the primary sources it links: which Google displays are retired, what Google documents about title and description length, which crawler tokens each answer-engine operator publishes, what is known about `llms.txt`, and what the published research on citation does and does not show. It will go out of date; each statement links the page to check.

**No outcome is promised.** Nothing here establishes a ranking, a rich result, a citation or traffic. The survey the skill cites finds that no reviewed technique has shown a lasting effect on discovery or traffic.

**Licence and source.** The eleven references come from TopRank (<https://github.com/nowork-studio/toprank>, commit `9a489f5`, 14 December 2026), MIT licence, Copyright (c) 2026 Toprank Contributors. Its [LICENSE](toprank/LICENSE) is kept with the skill, and the [notice](toprank/NOTICE) lists each file, where it sits in that commit, and the six passages that differ. `SKILL.md`, the two other references and the example were written for Stratum and are under this repository's licence. TopRank's authors are not affiliated with this project and have not reviewed this copy.

**Differences from the source.** TopRank is a suite of separate skills with its own scripts, installer, updater and advertising tools. This module carries only reference files from four of its SEO skills (content writing, keyword research, metadata and structured data), gathered under one workflow guide written here. The Search Console scripts of the version Agentbox carried, which called Google with the member's own credentials, are replaced by an offline report over a snapshot. Its answer-engine reference is not included: [what has changed](toprank/references/current-guidance.md) covers that ground from primary sources. The Agentbox skill of the same name, which this replaces, carried an earlier TopRank, whose changelog ends at 0.6.0 on 30 March 2026; the references are now those of the commit above, in which TopRank corrected its guidance on the retired FAQ and HowTo displays.

**Not run on a real site.** The commands' tests pass here and the documented examples were run by hand. The guides were read, not exercised on a live property, and the heuristics in TopRank's references were not checked.
