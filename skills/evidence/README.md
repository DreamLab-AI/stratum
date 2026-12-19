# Module: evidence

| Skill | Use it to | Needs |
|---|---|---|
| `citation-audit` | Match each citation and quotation in a draft against the source text, on local files | `node`, `pandoc`, `pdftotext` |
| `pdf-signing` | Inspect PDF signatures, or sign an authorised revision with a supplied identity | `pdfsig`, `python3` with pyHanko; timestamps come from `timestamp.digicert.com` |

`citation-audit` reads only local files. It names two jurisdiction skills that can fetch primary sources for it; they are not published here, and the audit works on sources you supply. No signing identity is included: `pdf-signing` uses one the member supplies, and its helper makes a throwaway test identity at run time.

One sentence of `citation-audit/references/source-delivery.md` differs from the text it was taken from: two links to unpublished skills became plain names.

**Licence.** `citation-audit` adapts work from the MIT-licensed Mike workflows of Open Legal Products and keeps that licence and its attributions in `citation-audit/LICENSE`. `pdf-signing` is `AGPL-3.0-only`, as the repository.
