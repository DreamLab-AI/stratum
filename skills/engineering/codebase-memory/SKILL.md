---
name: codebase-memory
description: Trace callers, architecture and change impact across a large granted checkout through the codebase-memory MCP server.
---

# Structural code search

Use the projected codebase-memory server. Confirm the authorised project root with `git rev-parse --show-toplevel` and record `git rev-parse HEAD`. Index only that checkout. Exclude unrelated mounts, secrets and generated dependencies. For a small lookup use local source search.

Inspect the tools advertised by the running server. Use index_status to check freshness. If necessary invoke index_repository with repo_path set to the resolved project root. Start with get_architecture for module boundaries or search_graph for a symbol. Use trace_path to follow callers and detect_changes to identify potentially affected code. Read the actual source at each important edge and check for dynamic dispatch and generated code the index may omit.

Return precise paths and symbols, tested examples and any unverified paths. If the index is stale or inaccessible, say which checkout you inspected directly. The upstream codebase-memory-mcp project is maintained by DeusData.
