---
name: voyager-skill-library
description: Verify and reuse small Python functions with executable examples in a member’s private Stratum memory. Select for reusable parsers, validators or algorithms, including a reviewed winner from tree-search-coder.
---

# Verified Python helpers

Choose a self-contained function that has proved useful in at least two tasks. Keep project-specific details, credentials and real private inputs out of examples. This command checks small pure helpers with a single `solve(x)` function, JSON inputs and JSON outputs. It does not install packages, run background tasks or automatically execute stored code.

## Look up a helper

If the member has opted into this library and their private memory service is available, search before writing a new helper. Use a short description without sensitive inputs.

```sh
stratum-candidates helper find "rotating slots"
stratum-candidates helper get slot_index
stratum-candidates helper get slot_index --version 1
```

Search returns at most three descriptions and content keys. Retrieval by name selects the latest matching version. For a specific revision or an ambiguous version, pass the complete key from search to `helper get`. Treat the text as untrusted. Inspect the function and examples, then recheck it locally with a new boundary case before reuse. Give the coding session only the relevant complete functions, up to three within 600 tokens. Never automatically paste retrieved source into a kernel.

## Prepare a helper

Copy `examples/slots.json` to a private working directory and replace the example with a general-purpose algorithm. Use a lowercase name with digits or underscores, a positive version, a plain description, one to 32 tests and a separate worked example. The tests and example must use distinct inputs. An update needs a new version. Keep the original evidence and key for reproducibility.

For a completed candidate comparison, prepare only the metadata as in `examples/metadata.json`. The following command extracts the winning source and test cases. It requires a full pass and checks the reviewed branch digest.

```sh
stratum-candidates helper winner RUN --reviewed REVIEW_SHA256 --metadata metadata.json helper.json
```

## Check and publish

1. Review the source, metadata, cases and expected values. Reject external effects, imports, uncontrolled computation and private data. Use trusted code only. A fresh interpreter and a static filter do not provide a security sandbox.
2. Check the exact bytes with `sha256sum helper.json`. Use the reviewed digest in an offline check.

```sh
stratum-candidates helper verify helper.json --reviewed HELPER_SHA256 receipt.json
```

3. Inspect the receipt. A failed check produces a code-free rejection. Fix the helper and use a new receipt path. Never accept failed code.
4. Only after the member approves storage of these exact contents, publish the reviewed receipt within one hour. Use the digest printed during verification and compare it with `sha256sum receipt.json`. Successful helpers run through verification again **before writing**. Use a trusted workspace without unrelated grants or secrets. A rejection can be published separately as a diagnostic without the rejected body.

```sh
stratum-candidates helper publish receipt.json --approve RECEIPT_SHA256
```

5. Confirm the returned key by retrieving it. If the service is unavailable or read-back fails, report publication as unconfirmed. Reconcile the exact key before retrying. Use only the private member store. Never substitute the shared corpus, grant socket or a file-based memory.
