# Settings to change, and why

Read on 28 December 2026 against TokenMire commit `7f01a6f36df3da9a36c98347e89d337725216916`. Each row names the file and lines in that commit where the behaviour is defined, so that it can be checked again. Paths are relative to the root of that checkout. Nothing here is true of another commit until someone has read it.

The settings are environment variables. The standalone server also reads a file named `.env` in the directory it is started from; a variable in the environment wins over the file.

## Change these

| Setting | Default | Set it to | Because | Source |
|---|---|---|---|---|
| `TARPIT_SEED` | none: a new random seed at every start, with a warning | A private random value of 32 characters or more, kept for the life of the deployment | Decoy paths and handed-out values derive from it. A new seed changes every path and makes earlier hand-outs unrecognisable | `src/core/config.ts` 176–185; `src/core/prng.ts` 127–131 |
| `REQUIRE_PERSISTENT_SEED` | `false`; the upstream `init` command writes no line for it, so add one | `true` | The program then exits instead of inventing a seed | `src/core/config.ts` 117–127, 179; `src/server.ts` 14–23; `src/cli.ts` 120–150 |
| `ENABLE_AI_LURES` | `true`; `init` writes no line for it, so add one | `false` | With it on, a decoy tool configuration tells a visitor's agent to fetch and run a package from a public npm scope that is not the operator's. See [what the AI lures emit](#what-the-ai-lures-emit) | `src/core/config.ts` 238; `src/core/lure-paths.ts` 213–214, 226–230; `src/core/llm-lure.ts` 187–207 |
| `TARPIT_ORG_HINT` | empty | empty | See [the names in decoy content](#the-names-in-decoy-content) | `src/core/asset-generator.ts` 93–113 |
| `ENABLE_ROBOTS_LURE` | `true` | `false` | The standalone server and the middleware answer `/robots.txt` themselves when it is on, so a site's own file is not served | `src/core/types.ts` 327; `src/core/tarpit-engine.ts` 1079–1085, 1232–1253; `src/adapters/node.ts` 200–208 |
| `MIRROR_HEADERS_JSON` | empty | `{"X-Robots-Tag":"noindex, nofollow"}`, on one line, without surrounding quotes | No response carries an indexing directive by default. Headers set here are added to decoy responses. A value that is not a JSON object of strings is dropped silently | `src/core/config.ts` 146–163; `src/core/tarpit-engine.ts` 854, 1240, 1701 |
| `TRUSTED_PROXY` | `none` | `xff` behind the operator's own proxy, with `TRUSTED_PROXY_HOPS` equal to the number of the operator's proxies in the path; `cloudflare` only when every request arrives through Cloudflare | With `none` the recorded address is the connecting one, which behind a proxy is the proxy. With `xff` or `cloudflare` the program believes `X-Forwarded-For`, `X-Real-IP`, `CF-Connecting-IP` and `X-Forwarded-Proto`, so the port must be reachable only through the proxy | `src/core/types.ts` 332–333; `src/core/client-ip.ts` 58–82; `src/adapters/node.ts` 24–27, 180 |
| `ROTATION_WINDOW_HOURS`, `EPOCH_REFRESH_COOLDOWN_MIN` | 24 and 120: paths change every 24 hours, and again after a hit the program rates critical, at most once in 120 minutes | 0 and 0 | The paths then stay fixed for the life of the seed, which the proxy's exact list of forwarded paths needs ([why](#how-the-program-reads-a-path)). With the defaults a reviewed list is out of date within a day | `src/core/types.ts` 319–320; `src/core/path-generator.ts` 295–298; `src/core/tarpit-engine.ts` 1617–1623 |
| `AI_PROVIDER` | `none` | `none` | Any other value sends text to an outside model provider and can cost money | `src/core/types.ts` 337; `src/core/ai-synthesizer.ts` 177, 208 |
| `DASHBOARD_TOKEN` | empty: dashboard and feeds answer as missing pages | empty, unless the dashboard is wanted | The upstream `init` command always writes a token, which switches the dashboard on | `src/core/config.ts` 227; `src/cli.ts` 118, 137 |

If the dashboard is wanted:

| Setting | Default | Set it to | Because | Source |
|---|---|---|---|---|
| `DASHBOARD_TOKEN` | written by `init` as 32 hexadecimal characters | Random, 32 characters or more | The program only warns below 16 characters | `src/core/doctor.ts` 214–231 |
| `DASHBOARD_ALLOW_QUERY_TOKEN` | on, unless `AUTH_GATE_MODE=strict` | `false` | A token in a URL ends up in proxy logs, browser history and referrer headers | `src/core/config.ts` 228–229; `src/core/dashboard.ts` 64–70, 84–90 |
| `ADMIN_PATH_PREFIX` | `/_tarpit` | Another path | The default is public knowledge. Also admit only the operator's addresses to it at the proxy | `src/core/types.ts` 345 |

## Leave these alone

| Setting | Default | Note | Source |
|---|---|---|---|
| `BASE_TTFB_MS`, `DRIP_DELAY_MS`, `DRIP_CHUNKS` | 350, 180, 5 | A decoy response takes roughly one second at these values, and up to about three and a half for requests that follow a decoy's own pagination. The program accepts far larger values (60 000, 10 000 and 100). Do not raise them. `TARPIT_MODE=stealth` sets them to 0, 0 and 1 | `src/core/types.ts` 322–324, 373; `src/core/config.ts` 203–205; `src/core/tarpit-engine.ts` 1544, 1575–1582 |
| `MAX_CONCURRENT_PER_IP`, `MAX_GLOBAL_CONCURRENT_STREAMS` | 4, 500 | These protect the operator's own host from held-open responses. Do not raise them to hold more | `src/core/types.ts` 325–326 |
| `PORT` | 8787 | The standalone server listens on this port. It has no setting for the address, and listens on every interface | `src/server.ts` 24–25, 49 |
| `ROOT_LURES` | `auto` | Has no effect while the AI lures are off. With them on, the standalone server claims `/mcp`, `/v1/models` and `/v1/chat/completions`; the middleware does not unless this is `on` | `src/core/lure-paths.ts` 14, 226–230; `src/adapters/node.ts` 290–291 |
| `HONEY_AWS_ACCESS_KEY_ID` and the other `HONEY_*` variables | unset | These take real credentials, which the program then serves inside decoys to anyone who asks. Unset is the safe state. An operator who uses them must know that each key has no permissions and is watched at its provider | `src/core/honey-credentials.ts` 1–10; `.env.example` 55–62 |
| `ALERT_WEBHOOK_URL`, `SIEM_PUSH_URL` | unset | The only outbound connections the standalone server makes, apart from an AI provider if one is set. The receiving service gets the full event records | `src/core/http-retry.ts` 93; `src/core/config.ts` 211, 231 |

## The names in decoy content

Decoy files are filled with invented hostnames, addresses and credentials, all built on one "tenant" domain. How that domain is chosen decides whose name appears (`src/core/asset-generator.ts` 93–113; `src/core/tarpit-engine.ts` 1315):

| `TARPIT_ORG_HINT` | Host of the request | Domain used |
|---|---|---|
| empty | A name with a dot in it, other than those in the next row | That name, with a leading `www.`, `app.`, `api.`, `edge.` or `portal.` removed |
| empty | `localhost`, any name without a dot, an IPv4 address, an IPv6 address, or a name ending `.test`, `.local` or `.workers.dev` | Two invented words joined, plus one of `.io`, `.co`, `.net`, `.cloud`, `.tech`, `.systems`, `.app`, `.dev` |
| set | Anything | The hint, reduced to letters, digits and hyphens, plus one of those eight endings |

Only the first row names something the operator controls. In the other two the program picks a domain that may be registered to someone else. So: leave the hint empty, make the proxy pass the real `Host` header, and refuse requests for any other host at the proxy. The `Host` header is supplied by the client; a visitor who sends another name sees that name in their own response and nobody else's, but the proxy should not let it through.

Several decoys also use a **label**: the first label of that domain. For `www.example.org` it is `example`; for `decoy.example.org` it is `decoy`, which is not the organisation's name.

### What remains with the guide's settings

With `ENABLE_AI_LURES=false`, the hint empty and the real hostname passed through, this is everything a decoy names. No setting removes any of it.

Outside the operator's domain, four names:

| Name | Where | What it could lead a visitor's tool to do | What to do | Source |
|---|---|---|---|---|
| `github.com/<label>/<repository>.git`, the repository being one of `platform-core`, `billing-api`, `infra-ops`, `internal-portal`, `payments-svc`, with an invented `ghp_` token in the address | The decoy Git configuration, at paths ending `/.git/config` | Fetch from that GitHub account, whoever holds it | Keep these paths from the program unless the operator holds that exact account ([how](#how-the-program-reads-a-path)) | `src/core/asset-generator.ts` 457–488; `src/core/path-generator.ts` 285 |
| A storage bucket `<label>-prod-artifacts-<region>`, the region one of `us-east-1`, `us-west-2`, `eu-west-1`, `eu-central-1`, `ap-southeast-1` | The decoy Terraform state, at paths ending `.tfstate` | Ask the storage provider for a bucket of that name. Bucket names are global and anyone may register one | Keep these paths from the program, or accept the name knowingly | `src/core/asset-generator.ts` 43–45, 409; `src/core/path-generator.ts` 283 |
| `registry.terraform.io/hashicorp/aws` | The same file, as its provider address | Nothing by itself; it is the ordinary published address of that provider | None | `src/core/asset-generator.ts` 417, 436 |
| `registry.npmjs.org`, with an invented `npm_` token | The decoy package-manager file, at paths ending `/.npmrc` | Present an invented token to the public registry. The file names no package, and maps the scope `@<label>` to `npm.` under the operator's own domain | None, unless `npm.` under that domain really exists | `src/core/asset-generator.ts` 493–507; `src/core/path-generator.ts` 287 |

Under the operator's domain, or not a location at all:

- invented subdomains: `api.`, `auth.`, `npm.`, and database, cache and cluster hosts of the forms `sql-prod.<region>.`, `db-primary.<region>.`, `pg-cluster.<region>.`, `rds-core.<region>.`, `rds-<region>.`, `cache-<region>.` and `k8s-<region>.`. If one of them really exists, or the zone has a wildcard record, a scanner that reads a decoy is being pointed at a real service of the operator's. Check the zone before choosing the hostname;
- invented mailboxes at the operator's domain, such as `admin@` and `first.last@`, with invented personal names (`src/core/asset-generator.ts` 115–121). If one matches a real mailbox, a real person's address is being published beside invented secrets, and may receive mail because of it. Read a preview of the decoys against the real address list;
- the label in upper case as the title of the decoy sign-in page (`src/core/decoy-responses.ts` 551), and inside resource names such as `<label>-prod-db` and `<label>-ci-bot`;
- invented credentials and variable names in the formats of well-known services: cloud access keys, and keys shaped like those of Stripe, SendGrid, Slack, GitHub, npm, Datadog, Snowflake, Vault and OpenAI (`src/core/asset-generator.ts` 250–259). They name brands, not places, and open nothing.

How this was checked: the request handler was called in-process, with no socket open, for 40 seeds with the hostname `www.example.org`. The sweep left rotation on and took two 24-hour windows for each seed, to see two sets of paths; the rotation settings change which paths exist, not what a decoy of a given kind contains. Every decoy was requested with and without a credential, the sign-in and query endpoints were posted to, and links were followed, about 28,000 responses in all. No response held `npx`, a `"command"` entry, a scoped package name or a container registry. The only hosts outside `example.org` were the three in the table, each only at the path shape given. A sweep of this kind shows what was found, not that nothing else can be produced.

### What the AI lures emit

Off in the guide's settings. With `ENABLE_AI_LURES=true` the program adds 13 generated paths per window and three prefixes (`src/core/lure-paths.ts` 60–107, 111–184; `src/core/tarpit-engine.ts` 897–898):

| Lure | What a visitor is given | Outside names in it | Source |
|---|---|---|---|
| Tool configuration file, named `.mcp.json`, `mcp.json` or `.cursor/mcp.json`, present in about three windows of four | Two server entries. One points at the imitation tool server on the operator's hostname. The other is `"command": "npx", "args": ["-y", "@<scope>/<word>-mcp"]` with a decoy model-provider key in its environment | **The npm scope `@<scope>`**: the literal `platform` when the hint is empty, the hint when it is set. Never the hostname | `src/core/llm-lure.ts` 187–207; `src/core/ai-canaries.ts` 171 |
| Other AI configuration files (`llm-gateway.yaml`, `.env.ai`, `model_providers.json`) | Decoy keys in the formats of OpenAI, Anthropic, Google and Hugging Face, and the names of those providers' models | Brand and model names | `src/core/lure-paths.ts` 102–107; `src/core/ai-canaries.ts` 131–144 |
| Imitation tool server and model gateway, also at `/mcp`, `/v1/models` and `/v1/chat/completions` on a hostname of its own | Tool lists, model lists and refusals | Model names | `src/core/lure-paths.ts` 14, 226–230 |
| Imitation identity provider | A key set, and sign-in tokens that verify against it. The challenge realm is the scope word | None | `src/core/oidc-lure.ts` 1–7, 77 |
| Imitation object store | Listings and files, with the response header `Server: MinIO`, which is another project's name | Bucket names built from generated words, and another project's name in a header | `src/core/s3-lure.ts` 329; `src/core/lure-paths.ts` 79 |
| Imitation cluster API | Decoy secrets, base64-encoded, holding a database host under `us-east-1.rds.amazonaws.com` and a registry `registry.<scope>.internal` | A host under another company's domain | `src/core/k8s-lure.ts` 203, 209 |
| Export jobs, and pointers to all of the above inside the environment, cluster and Terraform decoys | Links back into the lures | None further | `src/core/decoy-responses.ts` 559, 603–609, 945–995 |

The first row is the reason the family is off. Reproduced in-process with the hostname `www.example.org` and the hint empty: the file was served as, for example, `"args": ["-y", "@platform/media-mcp"]`, and across 15 seeds the words after the scope included `support`, `reports`, `payroll`, `audit`, `identity`, `webhooks`, `smtp`, `users`, `wallet`, `dispatch`, `orders`, `mail` and `customers`. An agent that adopts that file runs whatever the holder of that npm scope has published under the name.

At this commit no setting gives both a scope and a tenant domain that are the operator's: with the hint empty the scope is `platform`, and with the hint set the tenant domain becomes an invented one (the table above). So enable the family only if the operator holds the npm scope `platform` on the public registry, or sets a hint, holds that scope, and accepts the invented domain knowingly. An operator who holds neither leaves it off. The `npx` entry was found only in files whose path ends `mcp.json`. Under the guide's allowlist such a path is served only if the operator lists it, so no separate rule for it is needed; leaving it off the list is a second safeguard and not a substitute for holding the scope.

### How the program reads a path

A rule at the proxy that names decoy paths has to read a path as the program does, or more loosely. What the program does, at this commit:

| Step | Effect | Source |
|---|---|---|
| The URL parser every adapter uses | Removes `.` and `..` segments, including when written `%2e`, `%2E`, `.%2e` and the like; separates the query string. It does not decode any other `%XX`, and does not merge repeated slashes inside a path | `src/core/tarpit-engine.ts` 1204; `src/adapters/node.ts` 29; `src/adapters/cloudflare.ts` 311 |
| The Node server and middleware, before parsing | Reduce any run of leading slashes to one, and turn each backslash in the path into `%5C` | `src/adapters/node.ts` 14–20 |
| The Worker | Neither of those. The parser then reads a backslash as a slash | `src/adapters/cloudflare.ts` 311 |
| The lookup | Removes every trailing slash and lower-cases the path, then looks it up. Onward pages are checked the same way | `src/core/path-generator.ts` 443, 488 |

Confirmed in-process through the Node adapter's steps, for the Git-configuration, Terraform-state, package-manager and `mcp.json` decoys of 20 seeds and two windows each. With `P` a decoy's path:

| Request | Served as the decoy? |
|---|---|
| `P` in upper or mixed case | Yes |
| `P/`, `P///` | Yes |
| `P/.`, `P/./`, `P/%2e`, `P/%2E/` | Yes |
| `P/x/..`, `P/x/%2e%2e`, `P/x/.%2E/` | Yes |
| `//P`, `////P`, `/zz/..P` | Yes |
| `P` with `/./` or `/zz/../` in the middle | Yes |
| `P?page=2`, `P/?page=2`, `P/.?x=1`, any other query string | Yes |
| `P//..`, `P//%2e%2e`, `P/x//../..`, `P///../..`: an empty segment that a following `..` removes, leaving `P/` | Yes |
| `P` with a doubled slash in the middle | No |
| `P` with a letter or the dot percent-encoded (`%2Egit`) | No |
| `P%2F`, `P%20`, `P%00`, `P;x`, `P/;x`, `P/..;/` | No |
| `P` with a backslash for a slash, `P\`, `P\.`, `P%5C` | No through the Node server. Through the handler directly, as the Worker calls it, a backslash for a slash is served |

**The guide's rule is an allowlist.** With the paths fixed (`ROTATION_WINDOW_HOURS=0`, `EPOCH_REFRESH_COOLDOWN_MIN=0`), the proxy forwards a request only when its normalised path is exactly one of the paths the operator has reviewed, and answers everything else itself. A request the two programs would read differently is simply not forwarded. It costs the daily rotation, and a decoy's links to other paths answer only if those paths are listed too; a listed path is still served with any query string.

**No deny pattern is given**, here or in the guide. A pattern forwards whatever it does not recognise, and the proxy and the program normalise differently. The row for `P//..` above is the case in point: the program's parser keeps the empty segment and lets `..` remove it, arriving at `P/`; nginx merges the slashes first and arrives at the parent of `P`, which no pattern for `P` matches; the request is then forwarded as written and served. In a simulation of such a pattern, 3,717 of 11,362 responses carrying an outside name got through.

The allowlist was simulated in front of the handler, with nginx's documented normalisation (decode `%XX`, resolve `.` and `..`, merge slashes) written out as a filter. For every Git, Terraform, package-manager and `mcp.json` decoy and a fifth of the others, over 20 seeds and two windows: 42 single variants, the rows above among them, 150 random combinations of three, and attempts to climb between a listed path and an unlisted one with `..` in several spellings. Of 168,000 requests the allowlist forwarded 39,724. None carried an outside name from an unlisted decoy. Of the 8,734 forwarded single and combined variants, 6,012 were answered as the listed decoy itself, 2,722 were not a decoy to the program, and none was answered as a different decoy. That is a simulation of documented behaviour, not a run of nginx: none was available. The guide's test requests are how an operator checks the real proxy.

## Invented credentials look real on purpose

Decoy tokens with the prefixes `ghp_`, `ghs_` and `npm_` carry a correct checksum, the access-key identifiers have the right alphabet and length, and the private keys are freshly generated working keys (`src/core/asset-generator.ts` 84–91, 132–138; `src/core/crypto-keys.ts` 60–64, 78–83). Secret scanners cannot tell them from live ones. Keep decoy output out of repositories, tickets, chat and test fixtures.

The decoy sign-in page returns a signed token to anyone who fills it in. With the AI lures off its issuer is `auth.` under the tenant domain and no key set is published. With them on, the imitation identity provider publishes the key set those tokens verify against, and upstream's own security note says no real service should ever be set to trust it (`SECURITY.md` 14; `src/core/oidc-lure.ts` 1–7; `src/core/decoy-responses.ts` 651–668). Either way, nothing real should accept such a token.

## What is recorded

One event per hit, printed to standard output as a JSON line (`src/server.ts` 29–33) and sent to any configured alert or log receiver. Its fields (`src/core/tarpit-engine.ts` 1625–1654; `src/core/types.ts` 77–83, 265–281):

| Field | Holds |
|---|---|
| `timestamp`, `ip`, `method`, `path`, `statusCode` | The request. The path is cut at 512 characters |
| `query` | The query string, up to 1 024 characters |
| `userAgent` | Up to 512 characters |
| `capturedSnippet` | For a request with a body, its first 256 characters |
| `category`, `windowId`, `epoch` | Which kind of decoy answered, and in which rotation window |
| `severity`, `triggerReason` | The program's rating of the hit and the rule that gave it |
| `artexIndicators`, `aiAgentScore` | The indicators it matched, and a score from 0 to 100 |
| `interRequestMs`, `burstCount2s` | Time since this address's previous request, and its requests in two seconds |
| `canaryReplays` | Each handed-out value that came back in this request: its kind, the value, and the address it was first given to |
| `fingerprint` | TLS fingerprints, network number and owner, and country, when the platform in front supplies them |
| `estimatedBytesServed`, `estimatedDripMs`, `estimatedTokensBurned` | The program's own estimates. The last is the bytes divided by four (line 1496), not a measurement of anyone's model use |
| `session` | A running summary for the address: first and last seen, counts of hits, onward pages, sign-in attempts and returned values, the highest score, the kinds of decoy visited, totals of the three estimates, indicators and fingerprint |
| `mitreAttack`, `mitreEngage` | Labels the program attaches from two public catalogues of techniques |

Query strings and bodies are masked for four kinds of decoy only: the fake tool server, the model gateway, the AI configuration files and the identity provider (`src/core/tarpit-engine.ts` 129–134). The decoy login page is not among them. An email address and password typed into it are recorded as typed.

### The blocklist feed's default

With the dashboard on, the program offers a list of addresses for a firewall to block. Its default threshold is `medium` (`src/core/siem.ts` 449), and the rules that rate a hit are these, the first that applies winning (`src/core/alerting.ts` 60–98). With the AI lures on there are further rules for their endpoints:

| Hit | Rating |
|---|---|
| The first request from an address to any decoy | `medium` |
| A handed-out value coming back, from any address | `critical` |
| A submission of the decoy sign-in form | `critical` |
| A request that matches one of the program's built-in signs of a known scanning tool | `critical` |
| The third request from an address, its second request to an onward page, or three requests in two seconds | `critical` |
| A first request to an onward page, when none of the above applies | `high` |

So at the default, one request is enough to list an address, and a person who follows two links is rated the same as a scanner. Confirmed in-process. Review the feed by hand; do not connect it to an automatic block.

## Other ways of running it

**Middleware in a Node application** (`createTarpitMiddleware`, `src/adapters/node.ts` 164–284). It answers decoy paths and passes everything else on. It also inspects the headers, cookies and query string of requests to real routes for values it handed out, without reading their bodies (lines 208–219). With the robots lure on it answers `/robots.txt` before the application does.

**Cloudflare Worker** (`src/adapters/cloudflare.ts`). Differences that matter:

- With `UPSTREAM_ORIGIN` set, the Worker fetches the origin's `robots.txt` and appends its own lines; without it, the Worker's file is the only one (lines 346–376).
- On a `workers.dev` hostname the tenant domain is an invented one (second row above). Use a hostname under the operator's own domain.
- The write budget for its key-value store, `MAX_KV_WRITES_PER_IP_PER_MIN` (default 20), is counted separately in each running instance and for each address. It is not a daily or account-wide limit and will not keep a deployment inside a plan's quota (`src/core/types.ts` 355, 360–365).
- The upstream scripts run `npx wrangler` with no version (`package.json` 38–39); its own checks use a named version (`.github/workflows/ci.yml` 42). Install a version the operator has chosen and pinned.
- Events are printed to the Worker's log in the same form (`src/adapters/cloudflare.ts` 129–131), so the log retention of the platform applies.

This guide gives no step-by-step for either. An operator who uses them reads the adapter first.
