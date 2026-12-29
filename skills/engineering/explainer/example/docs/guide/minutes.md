---
question: Why does the timer show 1 minute when nearly 2 are left?
order: 1
---

# How the minutes are rounded

With 119 seconds left the display shows 1 min. [`whole_minutes`](src:src/timer.rs#L2-L4) divides the seconds by 60 and drops the rest.

Under a minute, [the display changes to seconds](src:src/timer.rs#L7-L12).

![Seconds left lead to minutes when there is a whole minute, and to seconds when there is not](display.svg)

```mermaid
flowchart LR
  A[Seconds left] --> B{A whole minute?}
  B -->|yes| C[Minutes]
  B -->|no| D[Seconds]
```

[Back to the timer](../index.md)
