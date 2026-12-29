---
name: cost-estimation
description: Estimate what a compute, GPU or agent job will cost from a local rate card, propose a hold with a buffer, and compare metered units with that hold and a budget, offline. It estimates and compares only and pays, holds and meters nothing.
---

# Local cost estimates

`stratum-cost` works out an estimate from a rate card that the member has reviewed and the units they declare. **It estimates and compares. It does not pay, place a hold, meter usage, change a balance or approve a job**, and it contacts nothing: a "hold" here is a number to propose, and "metered" units are counts the reader supplies from the provider's own record.

Use the member's reviewed card. Record the provider, the card's revision and digest, the date the prices took effect and every assumption. Keep real prices and workload counts in the authorised workspace. The two cards and the job under `examples/` are made up, every number in them: never use their rates as a quote.

If `stratum-cost` is not installed, say so. The rules below are enough to work an estimate by hand; label it as worked by hand.

## Try it

From this skill's directory, offline:

```sh
stratum-cost examples/card.json quote render 20
stratum-cost examples/card.json batch examples/job.json --budget-sats 23000
```

```text
Estimate only: nothing is paid, held or metered.
card revision: made-up-example-1
card sha256: bc22bfca625f64ac1f67c7503ab4d377d5bb38ee14c1942fc2e9f0a26d20c49f
line 1: render, 20 frame at 1000 sats = 20000 sats estimated
estimated: 20000 sats
hold: 23000 sats (estimate plus 1500 basis points, rounded up)
hold in credit: 34500 (rounded up)
Estimate only: nothing is paid, held or metered.
card revision: made-up-example-1
card sha256: bc22bfca625f64ac1f67c7503ab4d377d5bb38ee14c1942fc2e9f0a26d20c49f
line 1: transcode, 45 minute at 120 sats = 5400 sats estimated; 41 metered = 4920 sats
line 2: render, 12 frame at 1000 sats = 12000 sats estimated; 12 metered = 12000 sats
line 3: index, 71 thousand-documents at 36 sats = 2556 sats estimated; 76 metered = 2736 sats
estimated: 19956 sats
hold: 22950 sats (estimate plus 1500 basis points, rounded up)
hold in credit: 34425 (rounded up)
metered: 19656 sats
unused hold: 3294 sats
above hold: 0 sats
budget: 23000 sats, within
```

Then a job that ran over, and the two conversions:

```sh
stratum-cost examples/card.json quote render 20 --actual 26 --budget-sats 24000
stratum-cost examples/card.json units-for 101
stratum-cost examples/card.json sats-for 152
```

```text
Estimate only: nothing is paid, held or metered.
card revision: made-up-example-1
card sha256: bc22bfca625f64ac1f67c7503ab4d377d5bb38ee14c1942fc2e9f0a26d20c49f
line 1: render, 20 frame at 1000 sats = 20000 sats estimated; 26 metered = 26000 sats
estimated: 20000 sats
hold: 23000 sats (estimate plus 1500 basis points, rounded up)
hold in credit: 34500 (rounded up)
metered: 26000 sats
unused hold: 0 sats
above hold: 3000 sats
budget: 24000 sats, exceeded
Estimate only: nothing is paid, held or metered.
card revision: made-up-example-1
card sha256: bc22bfca625f64ac1f67c7503ab4d377d5bb38ee14c1942fc2e9f0a26d20c49f
101 sats are covered by 152 credit (rounded up)
Estimate only: nothing is paid, held or metered.
card revision: made-up-example-1
card sha256: bc22bfca625f64ac1f67c7503ab4d377d5bb38ee14c1942fc2e9f0a26d20c49f
152 credit are worth 101 sats (rounded down)
```

The first of those three exits with status 1, because the metered cost is above the budget; the report is still printed. Add `--json` anywhere for the same report as JSON. `examples/card-plain.json` is a card with no second unit: on it `units-for` and `sats-for` are refused, and a quote has no "hold in" line.

## Write a card

A card is a JSON object: a `revision`, a `base_sats`, a `hold_buffer_bps`, a table of `tiers` (each with a `unit` label and a whole `multiplier`) and, optionally, a `conversion` to a second unit with a label and a rate given as two whole numbers, `units` of it for `sats` sats. Amounts are whole sats. Copy [`examples/card.json`](examples/card.json) and change every value; the command's [README](https://github.com/DreamLab-AI/stratum/blob/main/commands/cost/README.md#the-rate-card) gives each key's type and limits. A key the command does not know is refused, not ignored, and so is a tier named twice.

A unit of a tier costs `base_sats` times the tier's multiplier. Count only billable units, and count retries when the provider bills them. A block of tokens and a request are different units: declare the tier and its unit before multiplying. For a job of several lines give every line an `actual` count, explicit zeroes included, or leave all of them out until the work is measured.

## Read the report

- **estimated** is the sum of the lines. **hold** adds the card's buffer in basis points to the whole estimate and rounds up once. In the example job the estimate is 19,956 sats and the hold 22,950.
- **metered** is the cost of the `actual` units at the same prices: 19,656. **unused hold** is what the hold exceeds it by, 3,294, and **above hold** is the reverse, which is 0 here and 3,000 in the job that ran over.
- **budget** is the reader's own cap. The job is within it when the larger of the hold and the metered cost is no more than the cap. With no `--budget-sats` no judgement is made.
- **hold in** the second unit, and the two conversions, are illustrations of the card's rate. `units-for` rounds up and `sats-for` rounds down, so both round against whoever holds the second unit. Never infer from them that anything was settled, that reserves exist or that anyone may spend.
- Report the card's **revision** and **sha256** with every estimate, and keep the card and the job beside it: the digest is that of the card file's bytes, and `sha256sum` prints the same value.

An amount that does not fit in 64 bits is refused, not wrapped: the command says which amount and exits with status 2, as it does for a card or a job it cannot read. For actual work use a quote that the provider has authorised separately; this estimate is not one.

## Replacement scenarios

For the engineering effort of replacing a system, measure its present size in thousands of source lines, leaving out generated and vendored code. Show the calibration, the exponent, the effort multipliers and the local cost of a person-month that were chosen, and where each came from. Effort is the calibration times the size raised to the exponent, times the product of the effort multipliers. Compare a baseline, a low and a high scenario. Report any assumed gain in productivity separately, with the measurements that support it. Keep infrastructure, operations, licensing and risk apart from implementation effort, and do not reuse figures from an earlier portfolio. `stratum-cost` does none of this arithmetic: it prices units on a card.
