# Optional workspace tools

Build the tools the member needs. The four MCP binaries run as independent servers on standard input and output in the member’s workspace. The [transcript archive](#transcript-archive) runs as a separate command. None requires a hub process, a listening port or an Agentbox installation.

| Binary | Tools | Required access |
|---|---|---|
| `stratum-imagemagick` | Create, convert, resize, crop, composite, identify and batch process | ImageMagick 7 on PATH and trusted local files |
| `stratum-web-summary` | Summarise, retrieve captions, generate topics and check configuration | Workspace egress and the member gateway with an approved OpenAI-compatible `default` model |
| `stratum-gemini-url-context` | Read one or many URLs, compare, extract fields and check configuration | Workspace egress to generativelanguage.googleapis.com and a member-funded account |
| `stratum-reddit` | Browse, search, read threads, inspect public account statistics, explain terms and check local configuration | Workspace egress and an approved Reddit app for remote calls |

## Install

From this directory, with the Rust target installed, build each selected binary. For example, for an x86-64 Linux workhorse image run

```sh
cargo build --locked --release --target x86_64-unknown-linux-musl --bin stratum-imagemagick
```

Add `--binary target/x86_64-unknown-linux-musl/release/stratum-imagemagick` with the appropriate absolute path to the operator’s existing `stratum-skills bundle` invocation. Repeat for each choice. Use the matching workhorse profile and the [module catalogue](../../skills/workspace-tools/catalogue.toml). The [example workhorse profile](../../deploy/workhorse/profile.toml) has one entry for each server (`workspace-imagemagick`, `workspace-web-summary`, `workspace-gemini-url-context`, `workspace-reddit`), which registers it when its executable and sockets are present. Rebuild the image and regenerate any bound member profile before attaching. Review the projection report and run `stratum-skills check` inside the workspace. Remove an unwanted binary from the next bundle and reattach to withdraw the managed server.

**Trust boundary.** ImageMagick accepts custom arguments with the member’s filesystem authority. Use it only in trusted workspaces and enforce local coder and delegate policy. It is unsuitable for a shared service. Each invocation has a 60 second deadline, 30 seconds for identify, with 64 KiB per output stream. Batches accept at most 100 files.

**Web summary.** Approve each public source on the egress proxy, including www.youtube.com for captions. External HTTPS requests use the fixed workspace proxy on loopback port 8118. Redirects fail and each response is limited to 4 MiB. Extracted text is sent to the member’s gateway on loopback port 8119. The model route determines where text goes and how use is charged. A summary with topics may make two model calls. Caption extraction depends on a public watch page and a compatible caption track.

**Gemini.** The member supplies `/workspace/.stratum-auth/gemini.json` as a regular file owned by the workspace user with mode 0600 in the private auth directory. Its JSON object contains two strings, `api_key` and `model`. Select a model supporting URL context. Provision the file outside chat and version control. The server reads it for each call. The workspace user and processes with the same authority can read it. Never place an operator key here. The member’s prompt and URLs go to Google and may incur charges outside the Stratum model budget. Remove the file to disable future calls. Requests already sent can still complete. Revoke the key at the provider if compromised.

Both health checks are local. They cannot verify upstream permission, account validity or budget. Use a separately authorised public test before relying on either service.

## Verify offline

Run `cargo test --locked`. Tests use synthetic files and loopback fixtures and send nothing off the machine. The protocol tests launch the binaries, list their tools and call the local health checks. One more, which creates, resizes, crops, composes and batch-converts an image and checks the dimensions of the result, needs ImageMagick 7 (`magick`) on PATH and is marked ignored: run it with `cargo test --locked -- --include-ignored`. Run `cargo clippy --locked --all-targets -- -D warnings` for lint checks.

The image, summary and Gemini servers are adapted from the tool server of Agentbox, the system Stratum replaced. Their parameter schemas, argument builders, parsers and tests keep that package’s [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE) licence; the standalone entry points, process limits, gateway and network clients were written for Stratum. [NOTICE](NOTICE) has the full account, including where the Reddit tool names come from.

## Transcript archive

Install with `cargo install --locked --path . --bin stratum-transcripts` and follow the [archive skill](../../skills/workspace-tools/youtube-transcript-archiver/SKILL.md). No MCP registration is needed. Offline imports and reindexing require only the command. The backfill and source matching adapt two dual-licensed Agentbox services, its operations tool and its podcast ingest.

For channel downloads supply GNU timeout, yt-dlp and FFmpeg on PATH. Allow approved YouTube destinations through the workspace proxy on loopback port 8118. The command ignores personal yt-dlp configuration, uses temporary subtitle directories and limits each subprocess to two minutes. Captions and metadata may be unavailable. The extraction heuristics produce unverified candidates. For research, bind research-tools separately. Document downloads require an explicit review file with up to 100 records and separate egress permission for the final hosts.

Use a private filesystem with advisory locking. One writer holds a directory lock. Episode pages use stable video IDs and are never overwritten. The command owns source-index.md, .ingest-state.json, .enrichment and assets. Keep personal annotations outside those paths. Only trusted operators should edit approval files. A matching digest checks that the episode has stayed unchanged since review. It cannot establish who authorised a URL. Preserve the complete directory when backing up.

## Reddit

Build `stratum-reddit` using the install steps above. The workspace profile registers it when both the binary and the egress socket are available. The local glossary and configuration check make no remote calls.

Before online use, confirm the [Responsible Builder Policy](https://support.reddithelp.com/hc/en-us/articles/42728983564564-Responsible-Builder-Policy) permits the intended application and obtain approval. Grant only www.reddit.com for app-only OAuth and oauth.reddit.com for reads. Follow the [Data API requirements](https://support.reddithelp.com/hc/en-us/articles/16160319875092-Reddit-Data-API-Wiki). The [legacy OAuth reference](https://github.com/reddit-archive/reddit/wiki/OAuth2) describes the client credentials grant. Verify that the registered app supports it.

Provision `/workspace/.stratum-auth/reddit.json` privately as a regular file owned by the member with mode 0600. Supply a JSON object with three strings, `client_id`, `client_secret` and `contact` (the Reddit username for the User-Agent without the /u/ prefix). Keep it outside the repository, chat and shared images. Processes with the member's authority can read it. Each read checks the file. Replacing the credentials or removing the file clears the cached token on the next check. Requests already sent can still complete. Revoke compromised credentials at Reddit.

Requests use the workspace proxy, refuse redirects and cap responses at 4 MiB. The server serialises requests, honours rate exhaustion, holds tokens in process memory and writes no results to disk. The assistant and workspace may retain tool results. Check their retention and deletion settings against the approved use. Use `cargo test --locked --bin stratum-reddit --test stdio` for synthetic tests. These checks do not establish live approval or upstream availability.
