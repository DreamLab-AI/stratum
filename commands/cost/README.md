# Cost estimates from a local rate card

`stratum-cost` multiplies planned units by the prices on a rate card, adds the card's buffer to propose a hold, and, once the work has been measured, compares the metered units with that hold and with a budget. It is the tool of the skill [`cost-estimation`](../../skills/engineering/cost-estimation/SKILL.md), in the module [`engineering`](../../skills/engineering/README.md).

**It estimates and compares. It does not pay, place a hold, meter anything or approve a job.** It reads the card named on its command line and, for `batch`, one job file, and prints a report. It opens no connection, holds no credential, starts no program and writes no file. "Hold", "metered" and "budget" are numbers the reader supplies or the command works out, not states of any account.

Build from this repository at a pinned revision with `cargo build --locked --release`, and stage `stratum-cost` into the workspace image. `cargo test --locked` reads the skill's examples and this file, so it runs in this tree.

Run from the skill's directory,

```sh
stratum-cost examples/card.json batch examples/job.json --budget-sats 23000
stratum-cost examples/card.json units-for 101
stratum-cost examples/card.json sats-for 152
```

print

```text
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
Estimate only: nothing is paid, held or metered.
card revision: made-up-example-1
card sha256: bc22bfca625f64ac1f67c7503ab4d377d5bb38ee14c1942fc2e9f0a26d20c49f
101 sats are covered by 152 credit (rounded up)
Estimate only: nothing is paid, held or metered.
card revision: made-up-example-1
card sha256: bc22bfca625f64ac1f67c7503ab4d377d5bb38ee14c1942fc2e9f0a26d20c49f
152 credit are worth 101 sats (rounded down)
```

Every number in the examples is made up: the prices, the buffer, the rate and the counts describe no provider and no deployment.

## Command line

```text
stratum-cost [--json] CARD quote TIER UNITS [--actual UNITS] [--budget-sats SATS]
stratum-cost [--json] CARD batch JOB [--budget-sats SATS]
stratum-cost [--json] CARD units-for SATS
stratum-cost [--json] CARD sats-for UNITS
stratum-cost --help | --version
```

`CARD` and `JOB` are paths of local files; `-` is a file name like any other and standard input is never read. Every number on the command line is a whole number from 0 to 18,446,744,073,709,551,615 (64 bits, unsigned). `--json` may stand anywhere.

| Subcommand | Works out |
|---|---|
| `quote` | One line of work: `UNITS` planned units of `TIER`, and with `--actual` the units that were metered |
| `batch` | A job file of several lines, with one hold for the whole job |
| `units-for` | The fewest whole units of the card's second unit that are worth at least `SATS` |
| `sats-for` | The most whole sats that `UNITS` of the card's second unit are worth |

## The rate card

A card is one JSON object in a file of at most 1,048,576 bytes, in UTF-8 without a byte-order mark. Amounts are in sats, and every number is a whole, unsigned JSON integer: no sign, no fraction, no exponent, not a string.

| Key | Type and limits | Meaning |
|---|---|---|
| `revision` | String, required. Not empty or only white space; at most 128 bytes of UTF-8 | The reviewer's name for this version of the card. Printed in every report |
| `base_sats` | Integer, required, 1 to 18,446,744,073,709,551,615 | The price that each tier multiplies |
| `hold_buffer_bps` | Integer, required, 0 to 4,294,967,295 | What the proposed hold adds to the estimate, in basis points: 1500 adds 15 per cent |
| `tiers` | Object, required, at least one entry. Each key is a tier's name: not empty or only white space, at most 128 bytes, and given once | The kinds of work the card prices |
| `tiers.NAME.unit` | String, required. Not empty or only white space; at most 128 bytes | What one billable unit is: a request, a minute, a frame. A label only |
| `tiers.NAME.multiplier` | Integer, required, 1 to 18,446,744,073,709,551,615 | One unit of the tier costs `base_sats` times this |
| `conversion` | Object or `null`, optional | A second unit in which the hold is restated and that `units-for` and `sats-for` convert. Left out or `null`, the card has none |
| `conversion.unit` | String, required. Not empty or only white space; at most 128 bytes | The label printed beside amounts in the second unit. A label only: the command attaches no meaning to it |
| `conversion.units` | Integer, required, 1 to 18,446,744,073,709,551,615 | With `sats`, the rate: `units` of the second unit are worth `sats` sats |
| `conversion.sats` | Integer, required, 1 to 18,446,744,073,709,551,615 | See `units`. The rate is the exact fraction of the two; it is never divided out |

The card is refused, with a sentence on standard error that says why, when it is not JSON, when a required key is missing, when it has a key that is not in this table at any level, when a key or a tier's name is given twice, when a value has the wrong type or is out of range, when an object is written as an array, and when anything but white space follows the object. A card that ends early, nests deeper than 128 levels, holds a raw control character in a string or is not UTF-8 is not JSON to the parser used here ([`serde_json`](https://crates.io/crates/serde_json)) and is refused the same way. There is no spread and no fee, and a card that names one is refused as an unknown key, not ignored.

A job file for `batch` has the same size limit and is a JSON array of at least one object:

| Key | Type and limits | Meaning |
|---|---|---|
| `tier` | String, required; the name of a tier of the card | The kind of work |
| `units` | Integer, required, 0 to 18,446,744,073,709,551,615 | Planned billable units |
| `actual` | Integer in the same range or `null`, optional | Units that were metered. Give it on every line of the job, explicit zeroes included, or on none |

## The arithmetic

All of it is in whole numbers: no floating-point value is used for an amount anywhere.

1. A unit of a tier costs `base_sats × multiplier`.
2. A line's estimate is that price times its `units`, and its metered cost is that price times its `actual`.
3. The estimate is the sum of the lines' estimates, and the metered cost the sum of their metered costs.
4. The hold is `estimate × (10,000 + hold_buffer_bps) ÷ 10,000`, **rounded up**, once, on the whole job. A job of two one-sat lines with a buffer of one basis point has a hold of 3, not 4.
5. With a conversion, the hold is restated as `hold × units ÷ sats` of the second unit, **rounded up**.
6. With metered units, `unused` is the hold less the metered cost and `additional` the metered cost less the hold, each 0 where it would be negative.
7. With `--budget-sats`, the job is within budget when the larger of the hold and the metered cost is no more than the cap. Equal is within.
8. `units-for SATS` is `SATS × units ÷ sats`, **rounded up**: the fewest whole units worth at least that many sats. `sats-for UNITS` is `UNITS × sats ÷ units`, **rounded down**: the most whole sats those units are worth.

**Who bears the rounding.** The hold rounds up, so a proposed hold is never less than the estimate plus its buffer. Both conversions round against whoever holds the second unit: it takes at least as many units to cover an amount as the exact rate says, and units are worth at most as many sats as the exact rate says. So units converted to sats and back to units never come to more than were put in. The other way round they can: at 1 unit for 10 sats, 1 sat needs 1 whole unit, which is worth 10 sats. `units-for` says how many units cover an amount; it is not a price at which units are given for sats. The tests check both bounds, and that one unit fewer or one sat more would cross them, for every rate with both terms from 1 to 12 and every amount from 0 to 60.

**Overflow is refused, never wrapped.** Multiplications and sums of sats are checked, and each division is done on an exact 128-bit product, which two 64-bit numbers cannot overflow. Where a unit's price, a line's cost, the estimate, the metered cost, the hold, the hold in the second unit or a conversion does not fit in 64 bits, the command says which, prints no report and exits with status 2.

## The reports

The text report is shown above: three lines of heading, a line for each line of the job, then one fact on each line. With `--json` the report is one JSON object with its keys in alphabetical order:

| Key | Value |
|---|---|
| `estimate_only` | Always `true` |
| `revision` | The card's `revision` |
| `card_sha256` | The digest described below |
| `result` | For `quote` and `batch`: `lines` (for each line `tier`, `unit`, `unit_sats`, `estimated_units`, `actual_units`, `estimated_sats`, `metered_sats`), `estimated_sats`, `hold_sats`, `hold_buffer_bps`, `hold_units`, `conversion_unit`, `metered_sats`, `unused_sats`, `additional_sats`, `budget_sats`, `within_budget`. For `units-for` and `sats-for`: `sats`, `units`, `unit` and `rounding`, which is `up` or `down` |

A value that does not apply is `null`: `hold_units` and `conversion_unit` without a conversion, the metered values without `--actual`, the budget values without `--budget-sats`. Numbers are printed exactly and can exceed 2^53, which a reader that keeps JSON numbers as 64-bit floats will round.

**The digest.** `card_sha256` is the SHA-256, in lower-case hexadecimal, of the card file's bytes exactly as they were read. Nothing is parsed, reordered or trimmed first, so two cards that differ in one space have different digests, and `sha256sum CARD` prints the same value. It identifies the file an estimate was worked out from, so that the card and the job can be kept beside the report and the estimate repeated. It is not a signature and proves nothing about who wrote the card. The digest is computed by the [`sha2`](https://crates.io/crates/sha2) crate; the tests check it against two well-known values, for the empty message and for `abc`, and against the example card, whose digest is the one printed above.

**What is printed from a card is escaped.** A revision, a tier's name and a unit's label can hold any character. In the text report a space and printable ASCII are kept, a backslash is doubled and every other character is written as its code point, `\u{202e}`. The JSON report is ASCII too: inside its strings every character but a space and printable ASCII is written as JSON's own `\uXXXX` escape, two of them for a character outside the Basic Multilingual Plane, so a program that parses the report reads the same strings and a terminal that prints it shows no control or direction character. Messages on standard error are escaped as the text report is, including what the command line quoted, and a reason is cut at 300 characters, except that a usage error keeps its line breaks and is not cut.

## Exit status

| Status | Meaning |
|---|---|
| 0 | A report was printed |
| 1 | A report was printed, and the hold or the metered cost exceeds `--budget-sats`. A sentence on standard error says so |
| 2 | Nothing was worked out: the command line was wrong, a file could not be read, the card or the job was refused, the card has no tier of that name or no conversion, or an amount does not fit in 64 bits. Standard output is empty. Also when the report could not be written (a full device, or a reader that has gone away) |

Only a regular file is read: a directory, a device or a named pipe is refused without being opened.

## Not here

No payment, no hold, no meter and no balance: nothing in this command can spend. No network client and no price feed: the rate is whatever the card says, and a card is as current as its reviewer made it. No signature on a report and no token or receipt format: the digest names a file and nothing more. No spread or fee on a conversion. No currency other than sats for a price, and no fractions of a sat.

## Check

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --check
cargo doc --no-deps
```

[`NOTICE`](NOTICE) says where the command came from and how it was compared with the program it replaces.
