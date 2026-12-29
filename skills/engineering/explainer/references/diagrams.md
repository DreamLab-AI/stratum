# Diagrams

Draw where words are slow: an order of events, a set of states, what talks to what. One idea to a diagram, with a sentence before it that says what to see.

## Start from what is there

```sh
stratum-explainer diagrams --repo example/repo
```

```text
docs/diagrams/display.md: What the display shows: 1 diagram, 1 source file named, at revision 0000000
docs/diagrams: 1 diagram source (mermaid 1), 0 picture files. Nothing was drawn, and no diagram was compared with the code.
```

It looks in `docs/diagrams`, `docs/diagram`, `docs/architecture/diagrams`, `docs/design/diagrams` and `diagrams`; `--dir` names another place. For each document with a diagram or a list of sources it prints the title, the number of diagrams, how many source files the front matter names and the revision it claims. A named source that is not in the checkout is listed. None is read.

An old diagram is a claim about an old revision. Ask Git what has changed since, with the revision and a source from that document:

```text
git diff --name-only REVISION..HEAD -- src/timer.rs
```

Then open the sources and follow each arrow. A diagram whose sources have moved is not wrong, only unchecked. When the code and a diagram disagree, the code that runs is right, then the diagram, then the comments; tell the owner. Do not mend the project's own diagrams in passing.

Such a collection is often written for the team. It can name people, faults and plans. Take facts from it, with a citation of the code and not of the diagram, and publish it whole only with its owner's agreement.

If the repository has its own program that draws the diagrams, read it before you decide to run it, and run it in a copy. Nothing in this skill runs it for you.

## Draw a new one

This skill draws nothing. In the module `diagrams`, use `mermaid-diagrams` for one flowchart, sequence or state diagram as source and picture, `diagrams-as-code` for a collection with checked citations, `sealmap-review` to have such a collection reviewed against the code, and `anatomy` for an interactive figure of a mechanism.

## Put it on a page

Write the picture first, then its source in a fenced block directly after it:

````markdown
![Seconds left lead to minutes when there is a whole minute, and to seconds when there is not](display.svg)

```mermaid
flowchart LR
  A[Seconds left] --> B{A whole minute?}
```
````

The site shows the picture and keeps the source below it, closed. Without a picture the reader sees the source and a notice, and the build lists the place. The build does not compare the two: when you change the source, draw the picture again and look at it.

Say in the alternative text what the picture tells the reader, not that it is a diagram.

An SVG is held back when it holds anything that can act or load: a script, a link, an animation, an outside font or picture. Export it without those, or as PNG. Pictures can also carry a path, a name or a comment from the machine that made them. Look before you publish.
