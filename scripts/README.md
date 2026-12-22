# Scripts

- `build-web.sh` builds the web front page that the gate embeds. Its header lists the tools it needs.
- `adr-index-gen.js` checks a directory of architecture decision records and generates its index. Other repositories download it from here. The rest of this page is about it.

## The decision-record checker

`adr-index-gen.js` needs Node and uses only its built-in modules. It also uses `git` when the ledger is in a repository. It is licensed under [AGPL-3.0-only](../LICENSE), like the rest of this repository.

```sh
node scripts/adr-index-gen.js docs/adr                # validate, then write docs/adr/README.md
node scripts/adr-index-gen.js docs/adr --check        # validate only
node scripts/adr-index-gen.js docs/adr --check-index  # validate, and fail if the index is out of date
```

It reads every `*.md` file below the directory, except `README.md` and `PREAMBLE.md`, and fails when:

- a record has no YAML frontmatter, lacks a required field, or has a status outside the allowed values;
- two records share an `id`, or `supersedes` and `superseded_by` disagree between two records in the ledger;
- a file named in `verified_paths` has changed since the record's `verified_commit`, or that commit is not an ancestor of `HEAD`;
- a test named in `guard` does not exist (the tests are not run);
- with `--check-index`, the generated `README.md` differs from the one on disk.

Exit codes are 0 for a pass, 1 for a failed check and 2 for a usage or configuration error. The script's header describes each option.

Set `repo` in `<dir>/.ledger.json`. Without that file the only accepted `repo` values are `visionclaw` and `agentbox`, the first two repositories that used the script. References to ADR-2001, ADR-2007 and ADR-2217 in the script are to records in other repositories.

### Use it from another repository

Pin both the commit and the SHA-256, and check the digest before Node runs the file:

```sh
commit=<full commit id on this repository's main branch>
sha256=58c4bfcfa5732931c277605875f7c4c58d7622b0a7ff759e38341ed57c30e04c
curl --fail --silent --show-error --location --output "$dir/adr-index-gen.js" \
  "https://raw.githubusercontent.com/DreamLab-AI/stratum/$commit/scripts/adr-index-gen.js"
echo "$sha256  $dir/adr-index-gen.js" | sha256sum --check --strict
node "$dir/adr-index-gen.js" docs/adr --check-index
```

`$dir` is an empty temporary directory. Check out the full history (`fetch-depth: 0`) if any record uses `verified_paths`.

The digest of the current script:

```text
58c4bfcfa5732931c277605875f7c4c58d7622b0a7ff759e38341ed57c30e04c  scripts/adr-index-gen.js
```

### Change it

Change the script and the digest above in one commit; the `adr-checker` job in CI fails if they differ. Consumers move to the new version when they change their own pins. The tests are in [`tests/`](tests/) and run with plain `node`.

This repository's own [decision register](../docs/design/ADR.md) is a single page of D-numbers without frontmatter, so the checker cannot read it. CI tests the checker on fixture ledgers instead.
