# Changelog

Notable changes to `stratum-usage`. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [0.2.1] - 2026-12-29

### Fixed

- The text report panicked, with status 101, when standard output was full or had no reader,
  as in `stratum-usage LOGS | head -1`. It now ends with an error message and status 1. The
  `--json` and `--patterns` reports already did, except when only their last bytes could not
  be written; they now always do. The reports themselves are unchanged.

### Changed

- `NOTICE` and the README describe where the scoring defaults come from in plain words. The
  defaults are the same.
- The package carries this changelog.

## [0.2.0] - 2026-12-24

First version on crates.io: token accounting for selected Claude Code and Codex logs, and
the `--patterns` report on repeated shell actions.
