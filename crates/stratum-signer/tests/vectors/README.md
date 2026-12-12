# NIP-44 v2 test vectors

`nip44.vectors.json` is the published test-vector file of NIP-44 version 2,
copied unmodified from <https://github.com/paulmillr/nip44> (path
`nip44.vectors.json`, `main` branch, fetched 12 December 2026). Its SHA-256 is
`269ed0f69e4c192512cc779e78c555090cebc7c785b609e338a62afc3ce25040`.

Provenance and licence: the NIP-44 specification is part of the Nostr NIPs
(<https://github.com/nostr-protocol/nips>). The upstream vectors repository
has no licence file of its own, and its README gives licences only for the
implementations it lists. The file is used here as published test data and is
not modified; if the upstream project states a licence, record it here.

It is read by the tests in `crates/stratum-signer/src/nip44.rs`, which check
conversation keys, message keys, padding lengths, encryption and decryption
with a fixed nonce, the longest message, and every invalid case. If the file is
ever updated, replace it whole and update the digest above; never edit a
vector to make a test pass.
