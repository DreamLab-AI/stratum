# Local workspace jobs

Two commands that run a third-party tool on local files inside a tight box, and publish only chosen fields of what it reports.

| Command | Runs | Skill |
|---|---|---|
| `stratum-review` | Semgrep, Gitleaks and Trivy over a trusted source snapshot, offline | [security-testing](../../skills/engineering/security-testing/SKILL.md) |
| `stratum-terrain` | Arnis, to build a Minecraft world from OpenStreetMap data, with optional elevation | [terracraft](../../skills/media/terracraft/SKILL.md) |

Install just the binary each Linux workspace needs. Use a reviewed toolchain and a private, quota-limited temporary directory.

```sh
cargo install --locked --path . --root "$HOME/.local" --bin stratum-review
cargo install --locked --path . --root "$HOME/.local" --bin stratum-terrain
```

Put the install directory's bin folder and trusted dependency directories on PATH. For defensive review supply Semgrep, Gitleaks and Trivy. For terrain supply Arnis 3.4.0 and curl.

Use trusted snapshots and separate workspace grants for files, sockets, network and resources. The runners strip inherited credentials and use a temporary home. Offline jobs use Linux seccomp to deny creation of IP sockets and io_uring instances. They still have filesystem and Unix socket access. Keep temporary storage private because scanner output can contain source and secrets. Online terrain requires separate approval for map and elevation requests: `overpass-api.de` for map data, and `s3.amazonaws.com` and `esa-worldcover.s3.eu-central-1.amazonaws.com` for elevation and land cover. Arnis 3.4.0 also tries `api.github.com` on start to look for a newer release; the offline filter blocks it, and online terrain runs without that filter, so enforce the catalogue host list at the workspace boundary and leave that host out.

## Tests

```sh
cargo test --locked                        # what needs no external tool
cargo test --locked -- --include-ignored   # everything; needs semgrep, gitleaks, trivy and arnis on PATH
```

Two tests drive the real tools and are marked ignored, so a run without them says so instead of failing or passing silently. CI runs the first form. Both forms passed on 24 December 2026 in a workspace with the tools installed, at version 0.1.1; for 0.1.2 only the first was run, which packs a small world itself and reads it back. Set `STRATUM_STORE` to a built skill store to test against the installed skills instead of this repository's.

A third job in the source these came from serves one project's own package catalogue and is not published.
