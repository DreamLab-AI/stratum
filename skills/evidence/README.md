# Module: evidence

Checks that a document's sources say what the document claims, two legal research workflows built on that check, manuscript checks and PDF signing.

| Skill | Use it to | Needs |
|---|---|---|
| `paper-orchestra` | Check local LaTeX citations, evidence and submission files | [stratum-papers](../../commands/papers/README.md) |
| `citation-audit` | Match each citation and quotation in a draft against the source text, on local files | `node`, `pandoc`, `pdftotext` |
| `uk-legal` | Review and draft contracts and check data protection questions under the law of England and Wales, with every authority looked up | `node`, `pandoc`, `pdftotext`; online lookups go to `caselaw.nationalarchives.gov.uk` and `www.legislation.gov.uk` |
| `eu-ai-act` | Triage a system against the EU AI Act from the consolidated text | `node`; online lookups go to `publications.europa.eu` |
| `pdf-signing` | Inspect PDF signatures, or sign an authorised revision with a supplied identity | `pdfsig`, `python3` with pyHanko; timestamps come from `timestamp.digicert.com` |

**The legal skills support a qualified lawyer and do not replace one.** Every output is a working document for the lawyer responsible. Their references record what was looked up and on which date, and mark what was not verified; the law changes, so each skill tells the reader to look an authority up again at the date of the matter. Nothing here is legal advice, and nobody has checked these references as a whole against the law as it stands after the dates they carry.

Lookups are offline unless the member asks for online mode. `uk-legal` imports the quotation matcher from `citation-audit`. `eu-ai-act` does not: it imports the table of names of EU acts. Both import the functions there that fetch a source and save it, so the three are published together. No signing identity is included: `pdf-signing` uses one the member supplies, and its helper makes a throwaway test identity at run time.

**Licence.** `paper-orchestra` retains the MIT notices for DreamLab AI and ar9av. `citation-audit`, `uk-legal` and `eu-ai-act` adapt the MIT-licensed Mike workflows of Open Legal Products and keep that licence and its attributions in their directories. Legislation and judgments are quoted under the Open Government Licence and the Open Justice Licence, as the `uk-legal` `LICENSE` records. `pdf-signing` is `AGPL-3.0-only`, as the repository.

**Differences from the text these were taken from.** `uk-legal` is published without its litigation and document stress-test references, whose source repository's licence did not allow them to be republished. Corrections made on publication, each against the published source or the file's own text: one case citation, UK GDPR article 22B, Landlord and Tenant Act 1927 section 19(1)(a), the extent of Insolvency Act 1986 section 233B, and defective clauses and cross-references in the three templates. Counsel named in two quoted judgments is shown as `[counsel]`. In `citation-audit`, two links to skills in this module are plain names, and its related skills are ones published here.
