# Security policy

Stratum is pre-release. No version is supported for production use, and the published `0.1.0-alpha` crates may change in incompatible ways between releases.

## Reporting a vulnerability

Use GitHub's private vulnerability reporting on this repository: **Security → Report a vulnerability**. Please do not open a public issue for anything that could be exploited.

Include the crate and version (or commit), what an attacker needs, and the smallest reproduction you have. You should get an acknowledgement within seven days.

## What is in scope

- The crates in this repository, published or internal.
- The deployment files under `deploy/`.

The threat model the code is built against is stated per build step under [`docs/expectations/`](docs/expectations/) and in decisions D12 and D14 of the [ADR](docs/design/ADR.md). In short: Stratum does not defend against root on the host, and the node operator and the TLS provider are trusted parties. Reports that depend on either are welcome as design feedback but are not treated as vulnerabilities.

## Cryptography

Stratum implements no primitives of its own. Signatures, hashing and encryption come from maintained crates (`k256`, `sha2`, `age`) and are checked against published test vectors. A finding that the project has built its own primitive, envelope or token format is in scope and is treated as a defect.
