# What has changed

Checked on 25 December 2026 against the pages linked here. The other references
in this skill are examples and heuristics; this one records dated facts that
decide whether an older rule still holds. Check the linked page again before
relying on a date.

## Contents

- [Retired search displays](#retired-search-displays)
- [Lengths and thresholds](#lengths-and-thresholds)
- [Crawler tokens](#crawler-tokens)
- [llms.txt](#llmstxt)
- [What the research on citation shows](#what-the-research-on-citation-shows)

## Retired search displays

Google has stopped showing these. Schema.org still defines the types, other
consumers may read them, and Google says unused markup causes no problem.

| Display | What happened | Source |
|---|---|---|
| FAQ | Limited to well-known government and health sites from August 2023. Not shown at all from 7 May 2026; its documentation was removed in June 2026. | [2023 announcement](https://developers.google.com/search/blog/2023/08/howto-faq-changes), [documentation updates](https://developers.google.com/search/updates) |
| HowTo | Desktop only from August 2023; not shown at all from 13 September 2023. | [2023 announcement](https://developers.google.com/search/blog/2023/08/howto-faq-changes) |
| Sitelinks search box | Removed from 21 November 2024. `WebSite` markup is still used for site names. | [2024 announcement](https://developers.google.com/search/blog/2024/10/sitelinks-search-box) |
| Course Info, Estimated Salary, Learning Video, Special Announcement, Vehicle Listing | Announced on 12 June 2025 as phased out "over the coming weeks and months". Their documentation was removed on 9 September 2025 because they "are no longer shown in Google Search results". | [June 2025](https://developers.google.com/search/blog/2025/06/simplifying-search-results), [documentation updates](https://developers.google.com/search/updates) |
| Practice problems | Deprecated on 5 November 2025; documentation removed on 6 January 2026. | [November 2025](https://developers.google.com/search/blog/2025/11/update-on-our-efforts), [documentation updates](https://developers.google.com/search/updates) |

Book Actions and Claim Review were in the June 2025 announcement and are not
in the table, for different reasons. Book Actions is not retired: on
5 November 2025 Google removed the deprecation banner from its documentation
"as there's still a feature using the markup in Google Search". Claim Review
is no longer shown: Google's update of 8 September 2025 to that announcement
names it among the types that "have been phased out from Search results". Its
documentation was not removed and now opens "We're phasing out support for
ClaimReview markup in Google Search. However, this markup remains supported by
the Factcheck Explorer Tool"
([fact check](https://developers.google.com/search/docs/appearance/structured-data/factcheck)).
Treat Claim Review as a retired display in Search, and check the gallery
before calling Book Actions retired.

On the FAQ and HowTo change Google wrote: "While you can drop this structured
data from your site, there's no need to proactively remove it." On the search
box: "there's no need to do so. Unsupported structured data like this won't
cause issues in Search".

So: missing markup for one of these displays is not a gap, existing markup is
not a fault, and no result can be promised for adding it. The current list of
what Google does show is its
[structured data gallery](https://developers.google.com/search/docs/appearance/structured-data/search-gallery).

## Lengths and thresholds

- **Titles.** Google documents no character limit: "there's no limit on how
  long a `<title>` element can be", and the title link "is truncated in Google
  Search results as needed, typically to fit the device width"
  ([title links](https://developers.google.com/search/docs/appearance/title-link)).
  The character counts in the bundled references are rules of thumb, not
  limits.
- **Descriptions.** The same: "There's no limit on how long a meta description
  can be, but the snippet is truncated in Google Search results as needed"
  ([snippets](https://developers.google.com/search/docs/appearance/snippet)).
  Google may also write the snippet from the page instead.
- **Core Web Vitals.** The three metrics are Largest Contentful Paint, within
  2.5 seconds; Interaction to Next Paint, under 200 milliseconds; and
  Cumulative Layout Shift, under 0.1
  ([Core Web Vitals](https://developers.google.com/search/docs/appearance/core-web-vitals)).
  First Input Delay is not one of them; advice that names it is out of date.
  Neither command in this module measures them.

## Crawler tokens

Operators publish separate robots.txt tokens for separate purposes. Blocking
one does not block the others. `stratum-toprank watch --agent TOKEN` checks a
local build's robots.txt for each token named.

| Operator | Search | Model training | Fetch for a person's request | Documentation |
|---|---|---|---|---|
| OpenAI | `OAI-SearchBot` | `GPTBot` | `ChatGPT-User` | [OpenAI crawlers](https://developers.openai.com/api/docs/bots) |
| Anthropic | `Claude-SearchBot` | `ClaudeBot` | `Claude-User` | [Anthropic's crawlers](https://support.claude.com/en/articles/8896518-does-anthropic-crawl-data-from-the-web-and-how-can-site-owners-block-the-crawler) |
| Perplexity | `PerplexityBot` | none documented | `Perplexity-User` | [Perplexity crawlers](https://docs.perplexity.ai/docs/resources/perplexity-crawlers) |
| Google | `Googlebot` | `Google-Extended` | | [Google's common crawlers](https://developers.google.com/crawling/docs/crawlers-fetchers/google-common-crawlers), [generative AI controls](https://developers.google.com/search/docs/fundamentals/gen-ai-controls) |

Three points that older advice gets wrong:

- `Google-Extended` is a token, not a crawler: it "doesn't have a separate HTTP
  request user agent string". It limits training and grounding in certain
  Google generative products. Google states that its status "is not used as a
  ranking signal in Search and doesn't affect a site's inclusion in Search".
  Appearing in Google's own generative answers in Search is governed by
  `Googlebot`, the snippet controls and the Search Console setting that page
  describes.
- A fetch made for a person is not crawling. OpenAI says of `ChatGPT-User`
  that "robots.txt rules may not apply" and that it "is not used to determine
  whether content may appear in Search".
- OpenAI says a site opted out of `OAI-SearchBot` "will not be shown in
  ChatGPT search answers, though can still appear as navigational links", and
  that a robots.txt change can take about 24 hours to take effect.

## llms.txt

No search operator requires it. Google lists it among things to ignore for
Search: "You don't need to create new machine readable files, AI text files,
markup, or Markdown to appear in Google Search (including its generative AI
capabilities), as Google Search itself doesn't use them", and adds that it is
"completely fine" to keep such files for other systems
([AI optimisation guide](https://developers.google.com/search/docs/fundamentals/ai-optimization-guide);
clarified on 15 June 2026).

One measurement, by a single author over seven sites, found that an un-announced root
`/llms.txt` was requested twice in the study period, while a
Markdown file announced in robots.txt and in the pages' HTML was requested
1,549 times over 165 site-days
([Hall, 2026](https://zenodo.org/records/22880411); the author builds the
plugin that announces the file, and declares it). That shows crawlers follow
announced links. It does not show that anything is done with the content.

So the watch reports a missing `/llms.txt` as a low finding, and checks the
form of one that exists. Treat the file as optional documentation for tools
that ask for it.

## What the research on citation shows

- The paper that named generative engine optimisation reports that its
  methods "can boost visibility by up to 40% in generative engine responses"
  on its own benchmark; in the paper, adding quotations, statistics and cited
  sources are the strongest methods and keyword stuffing is ineffective
  ([Aggarwal et al., arXiv:2311.09735](https://arxiv.org/abs/2311.09735)).
  Those gains were measured on pages the engine had already retrieved.
- A critical survey of 45 studies to July 2026 concludes that those gains "are
  valid within its experimental setting but conditional on a source already
  being present in a fixed context", that "topical relevance and context
  position are the most reproducible levers, generic heuristics transfer
  poorly", that "citation-oriented rewrites can impair retrieval", and that no
  reviewed technique shows a lasting effect on discovery or traffic
  ([Martinez, arXiv:2607.14035](https://arxiv.org/abs/2607.14035)).
- A controlled test of 252,000 trials across six models found that "topical
  relevance and list position are the biggest drivers of being cited first",
  that a price and a recent date help consistently, and that formatting-only
  edits do little
  ([Vishwakarma et al., arXiv:2605.25517](https://arxiv.org/abs/2605.25517)).
- An audit of 1,702 citations from 70 prompts across three engines found the
  strongest associations with citation in metadata and freshness, semantic
  HTML and structured data. It is observational, in one sector
  ([Kumar et al., arXiv:2509.10762](https://arxiv.org/abs/2509.10762)).
- Engines differ: across 602 prompts, two engines cited more sources per
  answer while a third cited fewer and drew more from each
  ([Zhang et al., arXiv:2604.25707](https://arxiv.org/abs/2604.25707)).
- Citation can be gamed, which is a reason for caution, not a tactic: an audit
  of 17,211 citations on 10 platforms found that "8 of 10 platforms cited a
  fabricated concept within seven days" of ordinary posts on sites anyone can
  publish to
  ([Liu et al., arXiv:2610.11932](https://arxiv.org/abs/2610.11932)).

What follows for a review:

1. Be the relevant, retrievable source first. Ordinary crawlability, a clear
   answer near the top and accurate dates matter more than any rewriting
   pattern.
2. Add real quotations, figures and sources where the page has them. Never
   invent them.
3. Measure with repeated runs of the same questions, before and after, and
   report the spread. A single answer is one observation.
4. Promise no ranking, citation or traffic outcome.
