---
name: toprank
description: Audit a site's SEO, analyse Search Console traffic, prioritise keywords, draft search content, improve metadata, verify structured data and prepare answers for citation.
license: "AGPL-3.0-only; the eleven TopRank references are MIT (see NOTICE and LICENSE)"
---
# TopRank

Agree on the site, audience, location, language, goal and release scope. Work on local copies by default. The six workflows below share one evidence record. Record the source and date of each measurement, distinguish estimates from observations and leave unknowns blank. The bundled TopRank references ([notice](NOTICE), [licence](LICENSE)) contain examples and heuristics. Treat their numbers and platform recommendations as examples, and read [what has changed](references/current-guidance.md) before quoting a rule: it records, with sources, which search features have been retired and what the operators of search and answer engines say they read. Keep private pages, credentials and query data out of public tools.

## 1. Audit search performance

Start with the site source, built HTML and any approved local snapshot. Run `stratum-toprank report snapshot.json report.json`. For practice use the [example snapshot](examples/snapshot.json) as input. See [Search Console snapshots](references/search-console.md) for the format and for who makes one. Never request a Google key in the workspace. The other workflows need no Google account.

- Compare clicks, impressions, CTR and average position by page, query and device. CTR is a fraction. State the date range. The comparison uses consecutive 28-day windows even if the main report covers more days.
- Review high-impression queries at positions 4–10 and 11–20. Match the page to the likely intent. Check queries shared by multiple pages before proposing consolidation. Distinct pages may answer different questions.
- Investigate matched rows with falling clicks. Confirm changes in impressions, position, seasonality and releases before assigning a cause. Missing sample rows cannot establish a decline.
- Inspect robots directives, sitemap, response status, redirects, canonical URLs, internal links, orphan pages, mobile layout and heading structure. Record performance measurements only if available. A source check cannot prove indexing or real-user performance.

For an approved local build use `stratum-toprank watch "$BUILD" report.json --origin "$ORIGIN" --agent Googlebot --always /`. Add one --agent per intended crawler. Inspect the roster and findings. Only same-origin static HTML pages are sampled. Treat intentional exclusions as policy questions. The command cannot establish live access, rankings or rendered behaviour.

For an existing nightly watch use its dedicated private report directory in place of report.json and add --nightly. Check ownership before changing schedules. A missing night is a gap in evidence. Compare only pages actually checked on both dates. Do not publish a patch or change crawler policy from these findings alone.

Rendered behaviour is a separate check. Compare the built page with what a browser shows only in a browser session the site owner has approved, and record it as one observation.

## 2. Research keywords

Group site terms and permitted query data by [intent](references/keyword-intent-taxonomy.md). Identify gaps and map each group to an existing page or a specific new brief. Use [topic clusters](references/topic-cluster-templates.md) and the [priority matrix](references/keyword-prioritization-framework.md). If comparable volume and difficulty estimates are available, divide volume times intent weight by positive difficulty. Weight informational and navigational terms 1, commercial 2 and transactional 3. Explain assumptions and prioritise audience fit. See the [example report](references/example-report.md).

## 3. Draft content

Use the [writing guide](references/content-writing.md). Deliver a brief, reader question, outline, draft, supporting sources and internal links. Check each claim, author credit, price, date and testimonial. Use genuine evidence only. Keep drafts separate and request editorial approval before publishing.

## 4. Review metadata

Compare the rendered title, description, canonical URL and social card with visible content. Provide the old values, proposed values, rationale and a way to measure the change. Use the [title examples](references/meta-tag-formulas.md), [markup examples](references/meta-tag-code-templates.md) and [social reference](references/ctr-and-social-reference.md). Keep dates and promises accurate. Test one change at a time.

## 5. Verify structured data

Choose a type using the [decision tree](references/schema-decision-tree.md). Adapt [templates](references/schema-templates.md) only to facts visible on the page. Run `stratum-page-evidence dist/page.html`. Fix malformed JSON-LD and compare each FAQ answer with the page. The checker matches each question and answer anywhere in the static body text, so compare each question with its own answer by eye. Zero questions means no comparison was made. Review [validation examples](references/validation-guide.md).

Markup describes content. Whether a search engine shows anything for it is a separate question with a date on it: Google has retired the FAQ, HowTo and sitelinks search box displays and several others, and says unused markup may stay. Check [what has changed](references/current-guidance.md) and the engine's current feature list before promising a result, and never call missing markup for a retired display a gap.

## 6. Prepare answers for citation

Put the question, the direct answer, its source, its date and its limits together, so that an extract stays true. Attribute factual claims to primary sources close to the text. Remove invented rankings, reviews and guarantees. Review extracts for lost qualifications and verify any FAQ markup against the final text with `stratum-page-evidence`. The `answer-engine-review` skill in this module is the page-by-page procedure for this paragraph; use it for each page, and this workflow for the site's policy.

Decide crawler access per purpose. The operators of answer engines publish separate robots.txt tokens for search, for model training and for fetches a person triggers; [the current table](references/current-guidance.md#crawler-tokens) lists them with their documentation. `stratum-toprank watch --agent TOKEN` checks a local build's robots.txt for each token you name. State which surfaces the owner wants and keep training preferences as they are.

Promise little. The measured evidence is that relevance and position in what an engine has already retrieved are the most reproducible influences on citation, that results vary from run to run, and that no reviewed technique has shown a lasting effect on discovery or traffic. Report evidence gaps separately from recommendations, and measure with repeated questions before and after a change.

## Deliver the review

Include a traffic summary if measured, priority issues with evidence, affected URLs, proposed changes, owner and success metric. Give a 30-day plan with a baseline, a review date and rollback criteria. Keep all data local unless separately approved.
