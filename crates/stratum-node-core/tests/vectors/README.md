# BIP-340 test vectors

`bip340-test-vectors.csv` is the official BIP-340 vector file, unmodified.

- Source: https://raw.githubusercontent.com/bitcoin/bips/master/bip-0340/test-vectors.csv
- Retrieved: 2026-12-03
- SHA-256: `34c9d1d9c3a88d524bc80778540dc43f8306ec249a7485293063c376db851c2d`

The unit tests in `src/schnorr.rs` run all 19 verification vectors through the
same function `SignedEvent` verification uses, and all 8 signing vectors
(those with a secret key) through the signing path with the vector's
auxiliary randomness, comparing signatures byte for byte.

# NIP-98 conformance corpus

`nip98/` is version 1 of the estate's NIP-98 conformance corpus, copied
byte for byte from the forum repository (`nostr-rust-forum`,
`contracts/nip98/v1/`): `vectors.json`, `README.md` and `MANIFEST.sha256`.

- Source commit: `8ee00aafe3db312d6928922b6ac618a5fc275e61` (20 December
  2026), on the forum's branch `fix/estate-audit-2026-12-20`, which had not
  reached the forum's default branch when the copy was made.
- SHA-256 of `vectors.json`: `9fd9695d130412909d5359ef2b65b87b83377d1580f1e3e882870898bb591d84`.
- Vendored: 2026-12-20.

Do not edit the copy. To take a new version, copy the three files again from
the source and update the commit above; `tests/nip98_conformance.rs` fails if
a file no longer matches `MANIFEST.sha256`.

`tests/nip98_conformance.rs` runs all 17 vectors through `verify_request`,
with each vector's clock and age limit, and keeps the caller's replay record
(the verifier leaves single use to its caller) by recording an event ID only
after verification succeeds. The Stratum gate's own replay cache runs the same
vectors in `stratum-gate/src/replay.rs`. Every vector gives its expected
outcome; there are no known differences. A difference found later is listed
in `KNOWN_DIFFERENCES` in that test, with its reason, rather than by changing
an expectation.
