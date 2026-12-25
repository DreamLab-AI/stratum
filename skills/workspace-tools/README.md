# Module: workspace-tools

Five skills, each for one optional executable from [commands/workspace-tools](../../commands/workspace-tools/README.md). Four of the executables are small MCP servers that run inside the member's workspace on standard input and output; the fifth is an ordinary command.

| Skill | Use it to | Needs |
|---|---|---|
| `imagemagick` | Create, inspect, resize, crop, compose and convert images in the workspace | `stratum-imagemagick` and ImageMagick 7 (`magick`) |
| `web-summary` | Summarise a public page, fetch a video's captions, suggest topics | `stratum-web-summary`; workspace egress to each page; a default model on the member's gateway |
| `gemini-url-context` | Ask Google's Gemini about one or several public URLs, compare them, extract fields | `stratum-gemini-url-context`; `generativelanguage.googleapis.com`; the member's own Gemini key |
| `reddit` | Read a public thread, browse or search a community, explain common terms | `stratum-reddit`; `oauth.reddit.com`, `www.reddit.com`; a Reddit application approved for the use |
| `youtube-transcript-archiver` | Keep a series' captions as searchable Markdown, with a reviewed index of sources mentioned | `stratum-transcripts`; for channel backfill `yt-dlp`, FFmpeg, GNU `timeout` and three YouTube hosts |

**How a server reaches the assistant.** A skill in the store does not start a server. The workspace profile registers each server when its executable is in the image and the sockets it needs are mounted; [the command's README](../../commands/workspace-tools/README.md#install) points to the example profile's entries. Without the executable the skill is listed and its tools are absent, and `stratum-skills check` says which command is missing.

**What leaves the workspace.**

- `imagemagick` sends nothing. It runs `magick` with the member's file access and accepts free arguments, so it belongs only in a workspace whose files and instructions are trusted.
- `web-summary` fetches the page the member names through the workspace egress proxy and sends its text to the model the member's gateway routes to.
- `gemini-url-context` sends the member's prompt and URLs to Google, on the member's own account and bill.
- `reddit` sends queries to Reddit with the member's application credentials. Reddit requires prior approval of the application and its use; the skill stops when that is absent.
- `youtube-transcript-archiver` works offline on caption files the member supplies. Its channel backfill asks YouTube for listings and captions.

**Hosts.** The catalogue names six. `stratum-skills build` writes all of them into the store's `egress-allowlist.txt` whether or not the skills will be used; give the egress proxy a copy without the lines for any service that is not approved. `web-summary` names no host, because the pages are the member's choice: each must be allowed on the proxy separately, including `www.youtube.com` for captions.

**Credentials.** The Gemini key and the Reddit application secret are files the member places in the workspace's private auth directory, outside chat and version control. Neither server prints them, and no skill reads them. The command's README gives the file names, ownership and mode each server insists on.

**Not here.** Posting, voting or messaging on Reddit; bulk collection; signed-in YouTube access; any shared or hosted form of these servers. The weekly podcast review that builds on the transcript archive is a separate job and is not published yet.

**Not run in this form.** The command's tests pass here, including the image round trip with ImageMagick 7.1.2. No request was made to Gemini, Reddit, YouTube or a model gateway when this was published, no channel was backfilled, and none of the five has been mounted in a workspace on a host.

**Licence.** The skills are under this repository's licence; the commands are MIT OR Apache-2.0. [Their notice](../../commands/workspace-tools/NOTICE) says where each part came from.
