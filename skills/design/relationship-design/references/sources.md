# What a finding may cite

Each source below was fetched and read on 29 December 2026 at the address given. Words in quotation marks are the source's and were compared with the fetched text by a script; everything else is this guide's summary and is not a substitute for the source. Three rules for citing:

1. Cite a source only for what it says, and say what kind of thing it is: research, a voluntary framework, law, a regulator's guidance, or a standard. They do not carry the same weight, and none of them is a test that a design passes.
2. A legal provision is quoted here so that a designer can see what a control answers to. Whether it applies to a product, from when, and whether it is met are questions for the skills `eu-ai-act` and `uk-legal` (module `evidence`) and for a lawyer. **Nothing on this page is legal advice.**
3. A finding with no source is still a finding. Mark it **judgement** and give the reason in terms of what happens to the person.

## Research: the eighteen guidelines

Saleema Amershi, Dan Weld, Mihaela Vorvoreanu, Adam Fourney, Besmira Nushi, Penny Collisson, Jina Suh, Shamsi Iqbal, Paul N. Bennett, Kori Inkpen, Jaime Teevan, Ruth Kikin-Gil and Eric Horvitz, "Guidelines for Human-AI Interaction", CHI 2019, Glasgow, May 2019, 13 pages, <https://doi.org/10.1145/3290605.3300233>. Read in the authors' copy at <https://www.microsoft.com/en-us/research/publication/guidelines-for-human-ai-interaction/>. Copyright is held by the authors with publication rights licensed to ACM, so the guidelines are referred to here by number and described in this guide's words; the paper's own short titles and descriptions are in its Table 1.

The paper sorts its guidelines by when they apply and names the four groups "Initially", "During interaction", "When wrong" and "Over time". Its abstract says they were tested by "49 design practitioners" against "20 popular AI-infused products".

| No. | Group | In this guide's words |
|---|---|---|
| 1 | Initially | Say what the system is able to do |
| 2 | Initially | Say how good it is at that, and so how often to expect a mistake |
| 3 | During interaction | Choose the moment to act or interrupt by what the person is doing |
| 4 | During interaction | Show what is relevant to the person's task and surroundings now |
| 5 | During interaction | Behave as the person's social and cultural setting leads them to expect |
| 6 | During interaction | Keep stereotypes and unfair bias out of what it says and does |
| 7 | When wrong | Make its help easy to call on |
| 8 | When wrong | Make unwanted help easy to wave away |
| 9 | When wrong | Make a wrong result easy to edit, refine or undo |
| 10 | When wrong | When unsure what the person wants, ask or do less |
| 11 | When wrong | Let the person find out why it did what it did |
| 12 | Over time | Keep recent exchanges in mind so the person can refer back to them |
| 13 | Over time | Adapt to the person from what they do |
| 14 | Over time | Change its behaviour in small steps, not disruptive ones |
| 15 | Over time | Let the person say what they prefer in the course of ordinary use |
| 16 | Over time | Show at once how an action of the person's will change what it does later |
| 17 | Over time | Give the person settings, in one place, for what it watches and how it behaves |
| 18 | Over time | Tell the person when what it can do has changed |

Cite as "Amershi et al. 2019, guideline 9". A guideline is advice from a study, not a requirement.

## Practice guidance, named only

Google PAIR, "People + AI Guidebook", <https://pair.withgoogle.com/guidebook/>, published 8 May 2019; the site states "Third edition updated April 2025". It is under the Creative Commons Attribution-NonCommercial-ShareAlike 4.0 licence, whose terms do not fit this repository's, so nothing of it is quoted or summarised here. Its six chapters are named so that a reader can go to them: "User Needs + Defining Success", "Mental Models + Expectations", "Trust + Explanations", "Feedback + Controls", "Errors + Graceful Failures" and "Data + Model Evolution". The site is an application that draws its text with a script; the licence, the edition and the chapter names were read from that script's file, and the chapters themselves were not read for this skill.

## Frameworks: NIST

Both are publications of the U.S. National Institute of Standards and Technology, free of charge, and voluntary. They are addressed to organisations, not to interface designers; the passages below are those that say what a person using a system should have.

**Artificial Intelligence Risk Management Framework (AI RMF 1.0)**, NIST AI 100-1, January 2023, <https://doi.org/10.6028/NIST.AI.100-1>.

- Transparency, in section 3.4: "Transparency reflects the extent to which information about an AI system and its outputs is available to individuals interacting with such a system – regardless of whether they are even aware that they are doing so."
- MAP 2.2: "Information about the AI system’s knowledge limits and how system output may be utilized and overseen by humans is documented."
- MEASURE 3.3: "Feedback processes for end users and impacted communities to report problems and appeal system outcomes are established and integrated into AI system evaluation metrics."
- MANAGE 2.4 asks for mechanisms "to supersede, disengage, or deactivate AI systems that demonstrate performance or outcomes inconsistent with intended use".
- MANAGE 4.1: "Post-deployment AI system monitoring plans are implemented, including mechanisms for capturing and evaluating input from users and other relevant AI actors, appeal and override, decommissioning, incident response, recovery, and change management."
- On the range of arrangements, in Appendix C: "Human-AI configurations can span from fully autonomous to fully manual."

**Artificial Intelligence Risk Management Framework: Generative Artificial Intelligence Profile**, NIST AI 600-1, July 2024, <https://doi.org/10.6028/NIST.AI.600-1>. Its section 2 lists twelve risks; three bear on a conversation.

- Risk 2, confabulation: "The production of confidently stated but erroneous or false content (known colloquially as “hallucinations” or “fabrications”) by which users may be misled or deceived."
- Risk 7, human-AI configuration: "Arrangements of or interactions between a human and an AI system which can result in the human inappropriately anthropomorphizing GAI systems or experiencing algorithmic aversion, automation bias, over-reliance, or emotional entanglement with GAI systems."
- On deferring to the machine, in section 2.7: "This phenomenon is an example of automation bias, or excessive deference to automated systems."
- Risk 8, information integrity, concerns content that "may not distinguish fact from opinion or fiction or acknowledge uncertainties".

Cite as "NIST AI 100-1, MEASURE 3.3" or "NIST AI 600-1, section 2, risk 7".

## Law: the EU AI Act, Article 50

Regulation (EU) 2024/1689 of the European Parliament and of the Council of 13 June 2024 (Artificial Intelligence Act), OJ L, 2024/1689, 12.7.2024, ELI <http://data.europa.eu/eli/reg/2024/1689/oj>. Read in the Official Journal text served by the Publications Office of the European Union. © European Union; reuse is authorised with acknowledgement under Commission Decision 2011/833/EU. Only the Official Journal text is authentic.

- Article 50(1), first sentence: "Providers shall ensure that AI systems intended to interact directly with natural persons are designed and developed in such a way that the natural persons concerned are informed that they are interacting with an AI system, unless this is obvious from the point of view of a natural person who is reasonably well-informed, observant and circumspect, taking into account the circumstances and the context of use."
- Article 50(5): "The information referred to in paragraphs 1 to 4 shall be provided to the natural persons concerned in a clear and distinguishable manner at the latest at the time of the first interaction or exposure. The information shall conform to the applicable accessibility requirements."

Paragraphs 2 to 4 of the article concern the marking of generated content, emotion recognition and biometric categorisation, and deep fakes; they are not quoted here. The regulation was amended by Regulation (EU) 2026/1744. The consolidated text of 27 July 2026 (`02024R1689-20260727`, a documentation tool without legal effect) was read beside the Official Journal text: paragraphs 1 to 6 of Article 50 are word for word the same in both, and paragraph 7 was replaced. **This is not legal advice.** Who is a provider or a deployer, which exceptions apply, and from what date, are in the skill `eu-ai-act` (module `evidence`), in step 5 of its triage reference.

What a designer takes from it: where the article applies, the statement that this is an AI system has to be there by the first exchange, clear and distinguishable (the article's words; this guide reads that as set apart from the welcome text), and in line with the applicable accessibility requirements.

## Law and guidance: UK data protection

The UK GDPR is Regulation (EU) 2016/679 as it forms part of the law of the United Kingdom, read on <https://www.legislation.gov.uk/eur/2016/679> in the version that site calls "Latest available (Revised)". The site's content is under the Open Government Licence v3.0, and it adds that it contains content derived from EUR-Lex. What an assistant remembers about an identifiable person is personal data, so where the UK GDPR applies these rights are what a memory design answers to.

- Article 7(3), on consent: "The data subject shall have the right to withdraw his or her consent at any time." and "It shall be as easy to withdraw as to give consent."
- Article 15(1), access: "The data subject shall have the right to obtain from the controller confirmation as to whether or not personal data concerning him or her are being processed, and, where that is the case, access to the personal data".
- Article 16, rectification: "The data subject shall have the right to obtain from the controller without undue delay the rectification of inaccurate personal data concerning him or her."
- Article 17(1), erasure: "The data subject shall have the right to obtain from the controller the erasure of personal data concerning him or her without undue delay", where one of the listed grounds applies.
- Article 21(1), objection: "The data subject shall have the right to object, on grounds relating to his or her particular situation, at any time to processing of personal data concerning him or her", where the processing rests on certain lawful bases.

Each right has conditions and exemptions that are not reproduced here, and the Data (Use and Access) Act 2025 changed several provisions, among them those on automated decisions, which now stand in Articles 22A to 22D. The skill `uk-legal` (module `evidence`) has the dated position in its reference on UK data protection; this page does not restate it.

The regulator's guidance, from <https://ico.org.uk/> (Information Commission’s Office, the pages and dates below, licensed under the Open Government Licence):

- "Right to erasure", <https://ico.org.uk/for-organisations/uk-gdpr-guidance-and-resources/individual-rights/individual-rights/right-to-erasure/>. The page carries a notice that it is under review because of the Data (Use and Access) Act and shows no date of its own. "The right is not absolute and only applies in certain circumstances." "Individuals can make a request for erasure verbally or in writing." On backups: "You must be absolutely clear with individuals as to what will happen to their data when their erasure request is fulfilled, including in respect of backup systems." and "The key issue is to put the backup data ‘beyond use’, even if it cannot be immediately overwritten."
- "Right to object", <https://ico.org.uk/for-organisations/uk-gdpr-guidance-and-resources/individual-rights/individual-rights/right-to-object/>, latest update 2 November 2026. "You must tell people about their right to object." "A person can make an objection verbally or in writing."
- "Guidance on AI and data protection", section "How do we ensure individual rights in our AI systems?", <https://ico.org.uk/for-organisations/uk-gdpr-guidance-and-resources/artificial-intelligence/guidance-on-ai-and-data-protection/how-do-we-ensure-individual-rights-in-our-ai-systems/>. The guidance says it was updated on 15 March 2023 and carries the same notice of review. "Within AI, these rights apply wherever personal data is used at any of the various points in the development and deployment lifecycle of an AI system." And of requests that are hard to meet: "you should not regard requests about such data as manifestly unfounded or excessive just because they may be harder to fulfil in the context of AI".

What a designer takes from these: a person may ask in ordinary words, in the conversation itself, to see or delete what is held, and the product has to recognise that as a request; and what "deleted" will mean, backups included, has to be said plainly before the person relies on it.

## Standard: WCAG 2.2

Web Content Accessibility Guidelines (WCAG) 2.2, W3C Recommendation of 12 December 2024, <https://www.w3.org/TR/2024/REC-WCAG22-20241212/>. Its criteria are written for web pages, not for assistants; the ones below state, for forms and sessions, protections that an acting assistant also needs. [`design-audit`](../../design-audit/references/criteria.md) has the rules for citing a criterion and for never claiming conformance.

| Criterion | Level | What it says | Why it matters here |
|---|---|---|---|
| 3.3.4 Error Prevention (Legal, Financial, Data) | AA | For pages that "cause legal commitments or financial transactions for the user to occur, that modify or delete user-controllable data in data storage systems, or that submit user test responses", at least one of: "Submissions are reversible.", data "is checked for input errors and the user is provided an opportunity to correct them", or "A mechanism is available for reviewing, confirming, and correcting information before finalizing the submission." | The three ways to make a consequential action safe: undo, check, or confirm |
| 3.3.6 Error Prevention (All) | AAA | The same three, for every page that requires the user "to submit information" | The same protection for lesser actions |
| 3.3.7 Redundant Entry | A | Information "previously entered by or provided to the user that is required to be entered again in the same process" is filled in or offered for selection | The modest, standard case for remembering within a task |
| 3.3.8 Accessible Authentication (Minimum) | AA | "A cognitive function test (such as remembering a password or solving a puzzle) is not required for any step in an authentication process" unless an alternative or a mechanism to help is provided | Confirming identity before a sensitive action must not shut people out |
| 3.2.6 Consistent Help | A | Where help mechanisms are repeated across pages, "they occur in the same order relative to other page content"; the mechanisms listed include "Human contact details", "Human contact mechanism" and "A fully automated contact mechanism" | The way to a person is in the same place every time |
| 2.2.1 Timing Adjustable | A | For a time limit set by the content, the user can turn it off, adjust it, or is "warned before time expires and given at least 20 seconds to extend the time limit with a simple action", with exceptions | A confirmation that expires, or a session that ends mid-task |
| 2.2.6 Timeouts | AAA | "Users are warned of the duration of any user inactivity that could cause data loss, unless the data is preserved for more than 20 hours when the user does not take any actions." | Saying when an idle conversation or a pending action is discarded |

Cite as "WCAG 2.2, 3.3.4 Error Prevention (Legal, Financial, Data), Level AA, Recommendation of 12 December 2024".

## Standards named by title only

Two parts of ISO 9241, "Ergonomics of human-system interaction", are the international standards closest to this subject: Part 110, "Interaction principles" (ISO 9241-110:2020), and Part 210, "Human-centred design for interactive systems" (ISO 9241-210:2019). They are sold, not openly readable, and were not read for this skill. Nothing here is taken from them, and a finding must not cite a clause of either unless its author has the text. The publisher's catalogue pages refused the fetch on 29 December 2026; the titles and years were compared with a secondary page, the English Wikipedia article "ISO 9241", and with nothing else.

## Secondary reading

Jakob Nielsen, "10 Usability Heuristics for User Interface Design", Nielsen Norman Group, 24 April 1994, last reviewed 30 January 2024, <https://www.nngroup.com/articles/ten-usability-heuristics/>. Three of its headings name ideas this skill leans on in general terms: "Visibility of System Status", "User Control and Freedom" and "Help Users Recognize, Diagnose, and Recover from Errors". It is a practitioner's article, the publisher's copyright, and a secondary source: use it to explain a judgement, not as the basis of a finding.
