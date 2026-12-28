---
name: web-decoy-tarpit
description: Plan, harden and review a decoy and canary server (the third-party TokenMire, from a pinned commit) on a website the operator owns, to detect automated credential and path scanning. A guide only. It carries no upstream code and starts nothing.
license: "AGPL-3.0-only; LICENSE-TOKENMIRE is the upstream project's own licence text, unchanged (see NOTICE)"
---
# Web decoy and canary server

A guide to one third-party program, TokenMire (<https://github.com/jmckinley/tokenmire>, MIT). It answers requests for paths that no real visitor has a reason to ask for (`/.env.production`, a backup file, an internal console) with invented content, and records who asked. Use it as **detection**: a hit on a decoy, or the later reuse of a value a decoy handed out, is a strong sign of automated scanning.

The project's stated aim is more than that: to slow automated attackers and make them spend their model budget. The evidence for that aim is the project's own trials, in which it set AI agents on its own instance on the same machine; no trial by anyone else and no comparison without the decoy was found. Read [what was checked](references/assessment.md) before repeating any claim about effect, and say "unproven: the project's own trials only" when asked whether it deters.

This skill is the guide and nothing else. None of TokenMire's code or documents is here, and nothing in this module installs or starts it. The operator fetches it from its own repository at the commit below. Everything in this guide was read against that commit on 28 December 2026 and is true of that commit only.

## Before anything else

Stop, and say why, unless all of these hold:

- **The site and the host are the operator's own**, or the operator has written authority to deploy on them. Never deploy against, in front of, or with content pointing at anyone else's system.
- **The operator has read the upstream licence and its disclaimer**, kept beside this file as [LICENSE-TOKENMIRE](LICENSE-TOKENMIRE). The project puts the legal question on the operator in these words:

  > You are solely responsible for determining whether deploying this Software complies with all applicable local, state, national, and international laws, regulations, contracts, and cloud/provider terms of service, and for obtaining all required authorizations before deploying it on any network or infrastructure.

  This guide gives no legal advice and does not answer that question. The operator checks their hosting and content-delivery terms themselves: serving invented credentials and holding responses open are things a provider may have rules about.
- **Someone will read what it records**, and has decided how long records are kept and who may see them. A decoy that nobody watches is only a liability.

## What this guide will not help with

The tool is passive: it answers requests made to it. Keep it that way. Do not, and do not help anyone to:

- do anything to a visitor's machine or network: scanning back, connecting back, serving a payload, writing instructions into a response for a visitor's language model to follow, or serving a tool configuration that tells a visitor's agent to fetch and run a package. The program's AI lures do the last of these as shipped, which is why step 3 turns them off;
- raise the delay settings to hold connections open as a punishment. Leave them at the defaults or lower them;
- make any real application, gateway or login trust a token the decoy sign-in page returns. With the AI lures on, the program also imitates an identity provider and publishes the keys those tokens verify against, so everyone who fills in the form holds a token that checks out. Upstream's own security note gives the same warning;
- place canary files or decoy links on a system the operator does not own;
- copy what a decoy returns into a repository, a ticket or a chat. Its invented credentials are built to pass format and checksum tests and will set off secret scanners;
- start it on a host that is not the operator's, or send requests to anyone else's deployment to see what it does.

## 1. Get the pinned source

The pin is a full commit, not a tag and not a container image tag: both of those can be moved.

```sh
git clone https://github.com/jmckinley/tokenmire.git tokenmire
cd tokenmire
git checkout --detach 7f01a6f36df3da9a36c98347e89d337725216916
test "$(git rev-parse HEAD)" = 7f01a6f36df3da9a36c98347e89d337725216916 && echo "commit verified"
git status --porcelain
CHECKOUT=$PWD
```

Go on only if `commit verified` is printed and `git status` prints nothing. The later commands are run from this directory and use `$CHECKOUT` for it. The commit is the one its release `v1.4.0` named on 28 December 2026. The program has no dependencies and no lock file, and nothing needs `npm install`. Do not run `npm install`, a "deploy" button or a prebuilt image in its place: none of those is the code that was read. Do not use anything under its `docs/` directory in your own material.

Use **Node 24**. The project says Node 22.18 or later, but its own checks run on Node 24 only. The one run of its tests made for this guide was on Node 22 and did not pass cleanly, for reasons that were not established ([what was checked](references/assessment.md)).

## 2. Decide where it stands

| Arrangement | Use it when | Extra care |
|---|---|---|
| **A hostname of its own** that serves nothing else, under the operator's domain | Almost always. Start here | The choice of name (step 3) |
| **In front of a real site**, the reverse proxy sending only chosen paths to it | The operator wants decoys under the real hostname | Section 5, every step |
| **As middleware inside a Node application**, or as a Cloudflare Worker | The operator maintains that application or Worker and has read the adapter source | Section 5, and [the settings reference](references/settings.md#other-ways-of-running-it) |

Whatever the arrangement, the program itself is never the public endpoint. It speaks plain HTTP on port 8787, or on the port given in `PORT`, and its server has no setting for the address it binds, so it listens on every interface. This guide writes 8787 throughout; change every mention together if `PORT` is changed. Put it behind the operator's own TLS-terminating reverse proxy and make the port unreachable from anywhere else:

- in a container, publish the port on loopback only (step 4);
- run directly with Node, add a host firewall rule that refuses port 8787 from other hosts **before** the first start, and check it from another machine the operator owns.

## 3. Write the configuration

Generate a starting file with a random seed, in a private directory outside the checkout that only the operator can read; `$CONF` below is that directory. Name the file `.env`: the preview command below reads only a file of that name in the directory it is run from.

```sh
node src/cli.ts init --non-interactive --out "$CONF/.env"
```

Then edit it. The generated file has no `REQUIRE_PERSISTENT_SEED` line and no `ENABLE_AI_LURES` line: add those two. The other nine are already there: change them where they stand and do not add second copies. Each line below changes a default that is unsafe for a public site; [the settings reference](references/settings.md) gives the default, the reason and where the source says so.

```
REQUIRE_PERSISTENT_SEED=true
ENABLE_AI_LURES=false
ROTATION_WINDOW_HOURS=0
EPOCH_REFRESH_COOLDOWN_MIN=0
TARPIT_ORG_HINT=
ENABLE_ROBOTS_LURE=false
MIRROR_HEADERS_JSON={"X-Robots-Tag":"noindex, nofollow"}
TRUSTED_PROXY=xff
TRUSTED_PROXY_HOPS=1
AI_PROVIDER=none
DASHBOARD_TOKEN=
```

- **Keep `TARPIT_SEED` private and permanent.** Every decoy path and every handed-out value derives from it. Without one the program invents a new seed at each start, so paths change on restart and earlier hand-outs can no longer be recognised. `REQUIRE_PERSISTENT_SEED=true` makes it refuse to start instead.
- **Fix the paths.** By default the decoy paths change every 24 hours, and again after a hit the program rates critical. With `ROTATION_WINDOW_HOURS=0` and `EPOCH_REFRESH_COOLDOWN_MIN=0` they stay the same for the life of the seed. Step 4 has the proxy forward only an exact list of reviewed paths, and a list cannot be reviewed if it changes daily.
- **Leave `TARPIT_ORG_HINT` empty.** With it empty, decoy content names the hostname the request was sent to, which is the operator's. With it set, the program ignores the hostname and joins the hint to a top-level domain it picks itself (`.io`, `.dev` and six others): a name the operator very probably does not own and somebody else may. The same happens when the request arrives with an address or `localhost` as its host, which is why the proxy must pass the real hostname through (step 4).
- **Turn the AI lures off.** They are on by default. With them on, the program serves a decoy tool configuration (`.mcp.json`, `mcp.json` or `.cursor/mcp.json` under a generated directory) whose server entry is the command `npx -y @platform/<word>-mcp` beside a decoy key. The scope is the literal `platform` when the hint is empty, and the hint when it is set; it is never the operator's hostname. An agent that adopts that file would download and run whatever is published under that name on the public npm registry, which belongs to whoever holds the scope. That is a decoy directing a visitor's tooling at a third party, and it is not passive. `ENABLE_AI_LURES=false` removes that file together with the rest of the family: the imitation tool server, model gateway, identity provider, object store, cluster API and export jobs, the root paths `/mcp`, `/v1/models` and `/v1/chat/completions`, and the pointers to them inside other decoys. The 42 path decoys stay. What is lost is the part of the detection aimed at clients that look for model and tool endpoints, and the recognition of the model-provider keys those lures hand out. An operator who wants them back reads [what the AI lures emit](references/settings.md#what-the-ai-lures-emit) first, and enables them only while holding, on the public npm registry, the scope the file will name. If the operator does not hold it, the lures stay off.
- **Four outside names remain with these settings, and no setting removes them.** They are in three decoys, each served at paths of one shape. The proxy decides whether those paths reach the program at all (step 4, "Which paths the proxy forwards"):
  - a decoy Git configuration, at paths ending `/.git/config`, gives a remote at `github.com/<label>/<repository>.git` with an invented token in the address. `<label>` is the first label of the hostname after a leading `www.`, `app.`, `api.`, `edge.` or `portal.` is removed: `example` for `www.example.org`, but `decoy` for `decoy.example.org`. A tool that adopts the file would fetch from that GitHub account, whoever holds it. **Do not let these paths reach the program unless the operator holds that exact account on GitHub.**
  - a decoy Terraform state, at paths ending `.tfstate`, names a storage bucket `<label>-prod-artifacts-<region>` and the provider address `registry.terraform.io/hashicorp/aws`. Bucket names are global and anyone may register one. Keep these paths from the program too unless the operator has decided the name is acceptable.
  - a decoy package-manager file, at paths ending `/.npmrc`, gives an invented token for `registry.npmjs.org`. It names no package, and it maps the scope `@<label>` to `npm.` under the operator's own domain.

  Everything else a decoy names is under the operator's domain or is not a location: invented subdomains and mailboxes of that domain, invented people, and invented credentials in the formats of well-known services. [The settings reference](references/settings.md#the-names-in-decoy-content) has the full list and how it was checked.
- **Turn the `robots.txt` lure off** unless the operator has deliberately chosen it (section 5). On a hostname of its own, have the reverse proxy answer `/robots.txt` itself with a rule disallowing everything, so that crawlers which honour the file stay away.
- **`X-Robots-Tag`** asks search engines not to index a decoy they fetch anyway. The program sends no such header by default. A value it cannot parse is dropped without an error, so check for the header on a response from the operator's own instance.
- **`TRUSTED_PROXY`** must describe the real path. `none` behind a proxy records the proxy's address for every visitor and makes them share one per-address limit; `xff` on a port the public can reach lets a visitor choose the address that is recorded. The proxy must set `X-Forwarded-For` and `X-Forwarded-Proto` itself.
- **Leave `DASHBOARD_TOKEN` empty** to keep the built-in dashboard and its feeds switched off, and read the event log instead. If the dashboard is wanted: a random token of 32 characters or more, `DASHBOARD_ALLOW_QUERY_TOKEN=false`, a changed `ADMIN_PATH_PREFIX`, and a proxy rule that admits only the operator's own addresses to that prefix.
- **Do not set the `HONEY_*` variables** unless the operator understands that these are real keys and that the program will publish them to anyone who asks for the right decoy.
- Timing: leave `BASE_TTFB_MS`, `DRIP_DELAY_MS` and `DRIP_CHUNKS` as generated. To serve decoys with no added delay, set `TARPIT_MODE=stealth` and delete those three lines, which otherwise win over it. Detection does not need the delay.

Check the file, then look at what it will serve:

```sh
node src/cli.ts doctor --env "$CONF/.env"
(cd "$CONF" && node "$CHECKOUT/src/cli.ts" paths)
```

`paths` prints the 42 decoy paths, and marks those the robots lure would advertise. With rotation set to 0 as above, they are the paths for the life of the seed; keep the output for step 4. With the AI lures off, as above, those 42 and the pages they link onward to are everything the program serves. With the AI lures on it is not the whole list: the lures sit at further generated paths, of which the server prints three at start and no command lists the rest, and on a hostname of its own the server also claims `/mcp`, `/v1/models` and `/v1/chat/completions`. Do not run `doctor --compare`: it sends a request to whatever address it is given.

## 4. Run it

Build the image from the verified checkout and publish on loopback only. Use Docker Engine 28.0.0 or later: Docker's port-publishing page says that in older releases hosts on the same network segment could reach a port published to localhost.

```sh
docker version --format '{{.Server.Version}}'
docker build -t web-decoy:7f01a6f .
docker run -d --name web-decoy --read-only --cap-drop ALL \
  --security-opt no-new-privileges=true \
  --env-file "$CONF/.env" -p 127.0.0.1:8787:8787 web-decoy:7f01a6f
```

The project's own Compose file publishes the port on every interface; do not use it unchanged. Its Dockerfile pins its base image, `node:24-alpine`, by digest; the build pulls that image from Docker Hub. Whatever the Engine version, still make the check from another machine at the end of this step.

Then set up the reverse proxy, in the operator's own configuration:

1. Terminate TLS for the decoy hostname and pass requests to `127.0.0.1:8787`.
2. Pass the `Host` header through unchanged, and refuse requests whose `Host` is not that hostname. The decoy content is built from it.
3. Set `X-Forwarded-For` and `X-Forwarded-Proto` from the connection, not from what the client sent.
4. Before the decoy, let through or turn away: search and answer-engine crawlers the operator has verified, the operator's uptime monitors, and the operator's own agents and scanners. The program has no allowlist; whatever reaches it is recorded as a hit, and may be delayed. If the `seo` module is in this store, its `toprank` skill has a dated reference, "What has changed", with the crawler tokens each operator publishes; use that, and verify a crawler by the method its operator documents, not by its name alone.
5. Forward only the paths the operator has reviewed, as set out under "Which paths the proxy forwards" below. Everything else gets the proxy's own "not found" answer and never reaches the program.
6. Turn response buffering off for this upstream only if the delay is wanted; it is not needed for detection.

### Which paths the proxy forwards

**The program reads a path more loosely than a proxy rule written by eye.** Before it looks a path up it ignores letter case and any number of trailing slashes, and the URL parser in front of it has already removed `.` and `..` segments, including their `%2e` spellings, and the query string. So `/users/.git/config`, `/USERS/.GIT/CONFIG`, `/users/.git/config///`, `/users/.git/config/.`, `/users/.git/config/%2e`, `/users/.git/config/x/..` and `/users/.git/config/?page=2` are all the same decoy. A rule that refuses "paths ending `/.git/config`" as typed stops the first and lets the rest through. [The settings reference](references/settings.md#how-the-program-reads-a-path) lists what was found to match and not to match, and where the source says so.

**The only arrangement this guide supports is an allowlist.** Fix the paths, review them, and forward only those, each as an exact match. A request the proxy and the program might read differently is then not forwarded at all, so the rule fails closed.

1. Check that the configuration has `ROTATION_WINDOW_HOURS=0` and `EPOCH_REFRESH_COOLDOWN_MIN=0` (step 3). Without them the list below is out of date within a day.
2. Take the output of `paths` from step 3. Strike out every path ending `/.git/config` unless the operator holds the GitHub account it names, every path ending `.tfstate` unless the bucket name is accepted, and anything else the operator does not want served.
3. Give the proxy one exact-match rule for each path that is left, and a catch-all that answers "not found".

What this costs: the paths no longer change daily, and a decoy's links to other paths are not served unless those paths are themselves on the list, so a client that follows them is not recorded along the trail. A listed path is still served with any query string, so its own continuation pages (the same path with `?page=2` and the like) still answer. The first request to a decoy, and the return of a handed-out value on a listed path, are still recorded, and those are the detection this guide is for.

**No deny pattern is offered.** A rule that forwards everything except paths matching a pattern forwards whatever it fails to recognise, and the proxy and the program do not normalise a path the same way. Example: for a decoy at `P`, the request `P//..` is `P/` to the program, whose parser counts the empty segment and lets `..` remove it, and is the parent directory of `P` to nginx, which merges the slashes first. A pattern for `P` does not match, the request is forwarded as written, and the decoy is served. An operator who wants daily rotation or the onward trail needs an arrangement this guide does not cover.

An example for nginx. The hostname and the two decoy paths are placeholders; use the operator's own. A separate default server must refuse every other host name (item 2 above), and the certificate directives are left out. **As printed, `nginx -t` fails on it**, because a `listen … ssl` server needs `ssl_certificate` and `ssl_certificate_key`; add the operator's own before testing.

```nginx
server {
    listen 443 ssl;
    server_name decoy.example.org;

    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $remote_addr;
    proxy_set_header X-Forwarded-Proto $scheme;

    location = /robots.txt {
        default_type text/plain;
        return 200 "User-agent: *\nDisallow: /\n";
    }
    location = /deploy/west/database.env { proxy_pass http://127.0.0.1:8787; }
    location = /legacy/panel/login       { proxy_pass http://127.0.0.1:8787; }
    location / { return 404; }
}
```

nginx matches a `location` against a normalised path: it decodes `%XX`, resolves `.` and `..`, and merges repeated slashes. `=` is an exact match and is case-sensitive on an ordinary Linux host. `proxy_pass` with no path after the port sends the request on as the client wrote it. **This example was written from nginx's documentation** for `location`, `proxy_pass`, `return`, `default_type` and `server_name`, read on 28 December 2026. **It was not loaded into nginx**, because none was available where the guide was written. The operator runs `nginx -t` on their own configuration, and then the test requests below. With another proxy the same three things are needed: exact matching on a normalised path, a catch-all refusal, and the test requests.

**Test requests.** From a machine the operator owns, for one Git-configuration path `P` taken from `paths` (and again for one `.tfstate` path), with `curl --path-as-is` so that curl sends the path as written:

```
P    P/    P///    P/.    P/%2e    P/x/..    P//..    P/x//../..    P?page=2    P/?page=2
```

and each of those again with `P` in upper case. Every one must get the proxy's "not found" answer, and none may add a line to the program's event log. The log is the test that counts: a "not found" from the proxy and one from the program look alike from outside. Then request one listed path and see that it is served and logged.

### Confirm

From the host itself: the instance answers on loopback, a forwarded decoy carries `X-Robots-Tag`, and `/mcp` and `/v1/models` are answered as missing pages, which shows the AI lures are off. From another machine the operator owns: port 8787 is closed, the hostname answers only over TLS, and the test requests above, with their trailing-slash, upper-case, `/.` and `//..` forms, leave no line in the event log; and `/robots.txt` returns the disallow-all file.

## 5. In front of a real site: extra steps

Do all of these, and repeat the first after any change to the site:

1. **Collisions.** A decoy must never shadow a real page, and the preview cannot prove that it will not: it lists the program's paths and knows nothing of the site's, and it omits the AI lures if they are on. So do not send the whole site through the program. Use the allowlist of step 4, and choose for it only decoys that match nothing in the site's real routes, sitemap or internal links, compared without regard to letter case or trailing slashes, since that is how the program compares them. Everything else goes to the site as before.
2. **Never link a decoy** from a real page, a sitemap or a feed. A linked decoy will be followed by ordinary visitors and crawlers.
3. **`robots.txt`.** With `ENABLE_ROBOTS_LURE=true`, the standalone server and the middleware answer `/robots.txt` themselves and the site's own file is no longer served. Keep the lure off. If the operator wants decoy paths listed there, add them to the site's real file by hand. Only the Worker with an upstream origin merges the two.
4. **Root lures.** With the AI lures off there are none. With them on, the middleware leaves `/mcp` and `/v1/…` alone unless `ROOT_LURES=on`. Do not turn that on for a site that has, or may get, real routes there.
5. **Canary reuse on real routes.** Run as middleware, the program also inspects the headers, cookies and query strings of requests to the application's real routes for values it handed out. It does not read their bodies. Tell whoever owns the application before it is added.

## 6. What it records, and what to do with it

Every hit is written to standard output as one JSON line. It holds:

- the time, address, method, path, query string, status and user agent of the request;
- up to 256 characters of any submitted body;
- the kind of decoy, the severity the program gave the hit and its reason, the indicators it matched and a 0 to 100 "agent" score;
- the gap since the same address's previous request and its count of requests in two seconds;
- each handed-out value that came back in this request: its kind, the value itself, and the address it was first given to;
- a client fingerprint when the platform in front supplies one (TLS fingerprints, network number and owner, country);
- its own estimates of bytes served, delay added and "tokens" (the bytes divided by four);
- a running summary for that address: first and last seen, counts of hits, sign-in attempts and returned values, the kinds of decoy visited, and totals.

The decoy login page is an ordinary sign-in form. **What a person types into it, email and password included, is recorded as typed.** Submissions to the AI lures have their secrets masked; the login form's are not.

Treat the log as personal data that may hold real passwords belonging to people who mistook the page:

- restrict who can read it, and keep it off shared log platforms unless they are approved for that;
- set a retention period and delete on it;
- cover the decoy in the site's privacy notice if the operator's adviser says so. That is the operator's question, not this guide's;
- never test a captured password against any system.

A hit is evidence of a request, not of intent. Ordinary crawlers, link checkers and curious people will appear. Before acting on an address: read the event, check it against the exemptions in step 4, and remember that many people can share one address. The built-in blocklist feed (off unless the dashboard is on) lists addresses whose hits reached a chosen severity, with no knowledge of who they are. Its default threshold is `medium`, and the program rates the very first request to any decoy `medium`: by default one mistaken click puts an address on the list. An address's third request to decoys, three requests in two seconds, its second request to a page a decoy linked onward to, or a single submission of the sign-in form is rated `critical`. **Review the feed by hand and do not wire it to an automatic block.**

Alerts and log forwarding go only to addresses the operator configures (`ALERT_WEBHOOK_URL`, `SIEM_PUSH_URL`). Those receive the same records, so the same care applies to the receiving service.

## 7. Report

Give the operator: the commit verified; the arrangement chosen and why; each setting changed from its default; the collision comparison and its date; who is exempted and how they are verified; where the log goes, who reads it and for how long it is kept; what was tested and from where; and what was not checked. State that effectiveness against automated attackers is unproven: the evidence is the project's own trials, and no independent replication was found. Say when the pin was read (28 December 2026) and that a later commit has not been.

## Moving to a later commit

Do not follow upstream's newest release by habit: this project published six releases in its first six days. Before using another commit, read the changes between the two, check each default in [the settings reference](references/settings.md) again, and confirm the licence file is unchanged. Until that is done, this guide does not describe that commit.
