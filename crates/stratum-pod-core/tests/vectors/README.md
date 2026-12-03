# BIP-340 test vectors

`bip340-test-vectors.csv` is the official BIP-340 vector file, unmodified.

- Source: https://raw.githubusercontent.com/bitcoin/bips/master/bip-0340/test-vectors.csv
- Retrieved: 2026-12-03
- SHA-256: `34c9d1d9c3a88d524bc80778540dc43f8306ec249a7485293063c376db851c2d`

The unit tests in `src/schnorr.rs` run all 19 verification vectors through the
same function `SignedEvent` verification uses, and all 8 signing vectors
(those with a secret key) through the signing path with the vector's
auxiliary randomness, comparing signatures byte for byte.
