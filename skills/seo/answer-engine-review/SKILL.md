---
name: answer-engine-review
description: "Review one page for answer engine optimisation (AEO): direct answers, source attribution, quotable copy and FAQ structured data, checked against the published text."
---

# Answer and evidence review

Review one page, passage by passage, so that an answer engine quoting it quotes something true. For a whole site (traffic, keywords, crawler access, a watch over a build) use the `toprank` skill in this module; its sixth workflow hands a page to this one.

## Review the text

Extract the reader's question and put the direct answer, its scope and its date together. Attribute factual claims to primary sources close to the text. Keep important conditions in the same passage, so that an excerpt remains accurate. Identify unsupported claims and remove invented rankings, reviews or guarantees. Write for the reader, not to a formula: the research the last section points at does not support rewriting to a pattern.

## Check the page

Check the static output locally. [The example page](examples/help.html) reports no issues:

```sh
stratum-page-evidence examples/help.html
```

The command prints JSON and exits 0 with no issues, 1 with issues and 2 for a usage or input error. It takes one argument, a file or `-` for standard input, and has no options. Review the reported `language`, `title`, `description` and `canonical`, and `noindex`, which should be false on a page meant to be found. Resolve every entry in `issues`: a JSON-LD block that does not parse or holds a value that is not an object, a `FAQPage` with no questions, a question with no accepted answer, or a question or answer whose text is not in the visible body. The visible answer and the structured data should agree, as they do here:

```html
<h2>Where are exports saved?</h2>
<p>Exports are saved in the project folder.</p>
<script type="application/ld+json">
{"@context":"https://schema.org","@type":"FAQPage","mainEntity":[
  {"@type":"Question","name":"Where are exports saved?",
   "acceptedAnswer":{"@type":"Answer","text":"Exports are saved in the project folder."}}
]}
</script>
```

Compare each question with its own answer by eye. The checker matches each question and each answer anywhere in the static body text, so an answer printed under the wrong question still passes. A `questions` count of zero means no FAQ comparison was made, not that the page passed one.

The command applies no stylesheet and runs no script: text hidden by CSS counts as visible and text added by a script is not seen. It does not validate other schema types or resolve references. Check those separately. A rendered check needs a browser session the site owner has approved, and this module has no tool for it.

## What the markup is for

FAQ markup describes the page; it earns nothing by itself. Google no longer shows a FAQ display for it, so do not promise one, do not report missing FAQ markup as a gap, and leave accurate markup where it is: Google says there is no need to remove it. The dated facts are kept in one place, the `toprank` skill's reference `references/current-guidance.md`: its section [Retired search displays](../toprank/references/current-guidance.md#retired-search-displays) has the dates and sources, and [What the research on citation shows](../toprank/references/current-guidance.md#what-the-research-on-citation-shows) says what has and has not been measured. Load `toprank` to read it where the link does not open. Read both sections before quoting a rule or a figure, and check the pages they link again if the record is old.

## Report

Give the original passage, the evidence, the revision and the outstanding gaps, with the command's output for the final page. Promise no ranking, citation or traffic. Keep unpublished pages local.
