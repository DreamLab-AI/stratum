# LaTeX Conventions — memoir, typography, citations
## Document Class & Packages

```latex
\documentclass[12pt,a4paper,twoside,openright]{memoir}

% Typography
\usepackage{fontspec}           % XeLaTeX font selection
\setmainfont{EB Garamond}       % professional serif; fallback: mathpazo
\usepackage{microtype}          % hanging punctuation, optical margin alignment
\usepackage{lettrine}           % drop caps for chapter openers

% Citations
\usepackage[backend=biber,
            style=numeric-comp,
            sorting=none,
            maxbibnames=99]{biblatex}
\addbibresource{references.bib}

% URLs and links
\usepackage[hidelinks]{hyperref}
\usepackage{url}
```

## UK Typography Conventions

| Convention | Rule |
|------------|------|
| Dashes | UK spaced endash: ` -- ` not `---` (emdash) |
| First paragraph | No indent (standard book typography: `\setlength{\parindent}{0pt}` for first para after heading) |
| Scene breaks | Custom `\scenebreak` command replicating CSS `* * *` asterism |
| Drop caps | `\lettrine[lines=3]{F}{irst}` for chapter openers |

```latex
% Scene break (replicates CSS "* * *")
\newcommand{\scenebreak}{%
  \vspace{1em}
  \begin{center}*\quad*\quad*\end{center}
  \vspace{1em}
}
```

## Chapter Styles (memoir)

```latex
\makechapterstyle{plainbook}{%
  \renewcommand{\beforechapskip}{30pt}
  \renewcommand{\afterchapskip}{20pt}
  \renewcommand{\printchaptername}{}
  \renewcommand{\chapternamenum}{}
  \renewcommand{\printchapternum}{%
    \centering\Large\scshape\thechapter
  }
  \renewcommand{\afterchapternum}{%
    \par\nobreak\vskip 6pt
    {\centering\rule{0.4\textwidth}{0.4pt}\par}
    \vskip 6pt
  }
  \renewcommand{\printchaptertitle}[1]{%
    \centering\huge\itshape ##1
  }
}
\chapterstyle{plainbook}

% Suppress running headers on chapter-start pages
\aliaspagestyle{chapter}{plain}
```

## Citation Patterns

### Footnote-Based Sources (Journalism / Newsletters)

**Key insight:** URL-heavy sources from newsletters/journalism convert to `\footnote{}`
with inline `\url{}`/`\href{}` — NOT to `\cite{}` keys. These go in `@online` or
`@misc` biblatex entries only if they appear multiple times.

```latex
% Single-use URL citation → footnote
\footnote{\href{https://example.com/article}{Author, ``Title,'' \textit{Publication}, Date.}}

% Repeated citation → biblatex entry
@online{smith2024ai,
  author  = {Smith, Jane},
  title   = {The AI Revolution},
  url     = {https://example.com/article},
  urldate = {2024-01-15},
  year    = {2024}
}
```

### BibTeX for 1000+ Citations

```latex
% In preamble
\usepackage[backend=biber,
            style=numeric-comp,
            sorting=none]{biblatex}

% Compile sequence
% stratum-reports build --xelatex manuscript proof.pdf
```
