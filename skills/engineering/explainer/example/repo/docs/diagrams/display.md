---
title: What the display shows
revision: 0000000
sources:
  - src/timer.rs
---

```mermaid
flowchart LR
  A[Seconds left] --> B{A whole minute?}
  B -->|yes| C[Minutes]
  B -->|no| D[Seconds]
```
