# NIP-44 v2 test vectors

`nip44.vectors.json` is the published test-vector file of NIP-44 version 2,
copied unmodified from <https://github.com/paulmillr/nip44> (path
`nip44.vectors.json`, `main` branch, fetched 12 December 2026). Its SHA-256 is
`269ed0f69e4c192512cc779e78c555090cebc7c785b609e338a62afc3ce25040`.

Provenance and licence, checked on 13 December 2026:

- **Source.** `nip44.vectors.json` is the file of that name in
  <https://github.com/paulmillr/nip44> (author Paul Miller, the NIP-44
  reference repository). Its content is byte for byte the file on `main` (the
  same SHA-256 as above); the file's only commit there is `1f8dba17` of
  19 December 2023.
- **Licence of the vectors: not established.** The repository has no licence
  file and GitHub reports none for it. Its README gives licences (MIT) only
  for the language implementations it lists, which are other people's code
  and are not used here. No licence is therefore stated for the vectors file
  itself, and none is assumed.
- **Specification.** NIP-44 is one of the Nostr NIPs
  (<https://github.com/nostr-protocol/nips>), whose README states that all
  NIPs are public domain. That covers the specification text, not necessarily
  a file in another repository.
- **Use here.** The file is kept unmodified as published test data, is
  included only by the crate's unit tests (`include_str!` under `#[cfg(test)]`),
  and the crate is not published (`publish = false`). If
  the upstream project adds a licence, record it here.

The tests check the file's digest against the value above and fail if the file
gains a section that no test runs.

It is read by the tests in `crates/stratum-signer/src/nip44.rs`, which check
conversation keys, message keys, padding lengths, encryption and decryption
with a fixed nonce, the longest message, and every invalid case. If the file is
ever updated, replace it whole and update the digest above; never edit a
vector to make a test pass.
