# The web front page

A Stratum node serves one page at its own address, such as `https://stratum.example/`. A member opens it in a browser to see their pod, upload and download files, look at their public profile card and see their applications. It does what a subset of the `stratum` command-line client does, for someone who would sooner not use a terminal.

What it promises, and how each promise is checked: [the contract](../expectations/web-surface.md). The page has been run once on a host, in Chrome, with a test signing provider built from PodKey's signing code and not the PodKey extension itself; how the page and PodKey behave together (WS92) has not been run ([host run](../evidence/web-surface/host-run.md)).

## What you need

- A browser with **PodKey**, or another extension that provides `window.nostr` (NIP-07), holding your key.
- To be a member of the node, or to hold an invitation to it.

The page never sees your key. It asks the extension for your public key once, and then for one signature per request. It sets no cookie and stores nothing in the browser: close the tab and nothing of the session is left.

## Signing in

1. Open the node's address. The page says it is a private node and offers **Continue with PodKey**.
2. PodKey asks whether to share your public key with the page. Agree.
3. The page asks the node about that key, which takes one signature. If the key is a member, your pod opens.

What else the doorway can say:

| It says | What it means |
|---|---|
| No signing extension was found | PodKey is not installed or not enabled for this site. Install or enable it, then **Check again**. |
| PodKey is locked | Unlock PodKey, then continue. |
| PodKey did not share a key | You, or the extension, declined. Nothing was sent. **Ask again** when you are ready. |
| This key is not a member of this node | The node does not know this key. If you hold an invitation, join with it. If you meant another key, switch in PodKey and choose **Use another key**. If you switch key in PodKey while the page is open, anything the page had already set out to do with the earlier key is dropped, not done with the new one. |
| Joining with this key was started and is not finished | An earlier join stopped part-way. **Continue joining** finishes it: the page says what that will write before you press it, and does nothing until you do. |
| The administrator has suspended this membership | Nothing can be done with this key here until the administrator resumes it. |
| The node refused the signature | A signature is valid for 60 seconds. Either approval took longer than that, or this device's clock is wrong. The page says which when it can tell. |

## Each action is a signature

Every request to the node carries a fresh signature, so PodKey is asked each time: once to list a folder, once to download a file, and so on. A line at the foot of the page says **Waiting for PodKey…** while it is your turn. Prompts come one at a time.

If you trust the node's address in PodKey so that it signs without asking, the page is simply faster; nothing else changes. You do not need PodKey's own automatic request signing for this page: the page asks for each signature itself, and leaving that setting off for the node keeps the two from overlapping.

Declining a prompt is final for that action. The page tells you nothing was sent and does not ask again by itself.

## Joining with an invitation

An administrator, or a steward the administrator has named (a forum's administrator, say), issues an invitation for one key. They can send it as a link, `https://stratum.example/#/join/<invitation>`, or as the 32-character invitation alone, which you paste into the box on the join screen. The invitation is in the part of the address after `#`, which a browser does not send to the server. Once the page has read it, the page takes it out of the address, so it is not left in the address bar or in the browser's history.

1. Open the link, and **Continue with PodKey**.
2. The page shows **the key about to be used**. Check that it is the key the invitation was issued for.
3. Read the notice. It says who can read your data on this node.
4. **Accept the notice and join.** This takes several signatures: one to redeem the invitation, a few to set up your public profile card, and one to confirm.

If the node is still preparing your pod after a few tries, the page stops asking and offers **Check again**. If an answer is lost on the way, the page does not repeat the step; it offers **Check how the membership stands**, which only reads.

## Your pod

The pod screen lists the current folder, folders first. The trail at the top leads back up.

- **Preview** shows a file in the page only if it is plain text, JSON, or a PNG, JPEG, GIF or WebP image. Anything else, including web pages and SVG, is never shown: download it.
- **Download** saves the file through the browser. The page never opens it.
- **Delete** asks first, and cannot be undone. Folders and access-rules files (`.acl`) cannot be deleted from the page.
- **Upload** takes one file of up to 50 MiB, or less where the node's `limits.max_pod_body_bytes` is lower (16 MiB by default); the node then refuses it as too large. The page reads the file on your device to compute its checksum, which your signature covers, then sends it. Names may use letters, digits, hyphen, full stop, underscore and tilde; the page proposes a name that fits and lets you change it. If a file of that name exists, nothing is written until you choose **Replace it**.
- **New folder** opens a folder that does not exist yet. It comes into being when you upload the first file into it; an empty folder cannot be made.

The list shows names only. The pod server's listing carries no sizes or dates.

If the page says an answer was lost, the node may or may not have made the change. **Reload** the list to see.

### Your workspace

The page has no terminal. The workspace card shows the command that opens your workspace from your own machine:

```
stratum attach --origin https://stratum.example
```

## Your profile

The profile screen shows your identifier (`did:nostr:…`), the address of your public card, the card itself and who can read it.

The card is a small fixed document saying that the address belongs to your key. It has no fields to fill in. Joining publishes it; if it is missing, **Publish the standard card** writes it and makes it readable by anyone. A card you wrote yourself that names your key is left alone. A card that does not name your key can be replaced with the standard one, after a confirmation.

## Your applications

The applications screen lists what you have installed and what the node's administrator has approved.

For an installation you can see its state, schedule and jobs, **Run** one period now, **Withdraw** it, and enable its key again after a restore.

Installing an application, and removing it from your folders' access rules after a withdrawal, change who may read and write your folders. Those two steps are done with the command-line client; the page shows the exact command for each:

```
stratum app install <application> --origin https://stratum.example
stratum app cleanup <installation> --origin https://stratum.example
```

## What the page does not do

Administration, exporting a pod, editing access rules, deleting folders, installing applications and the terminal are all in the `stratum` client: see the [command-line reference](../../crates/stratum-node-cli/README.md).

## For operators

There is nothing to switch on. A gate with a member directory serves the page at `/` on its canonical origin, from files compiled into the binary.

**Pages on other sites.** The page is served only to the node's own origin. To let another site's pages, such as a forum at `https://forum.example`, call members' pods and the admission routes from the browser, list that origin in `node.browser_origins` (at most eight, `https://` only, live). Such a page may then also call the steward route, `POST /api/v1/steward/invitations`, signed by a key in `membership.stewards`. The gate then answers those pages' preflight requests and names their origin in its answers; it never allows credentials and never answers with `*`. Each request is still signed with the member's key over the node's own URL, `https://stratum.example/pods/…`, and judged exactly as before. Such a page cannot reach the front page, its assets, the tenant routes or the administrator API. A page on a listed origin that holds a member's key can do in the browser whatever that key can do elsewhere: list an origin only if you trust its pages with your members' keys. The [gate notes](../crates/stratum-gate.md#forum-tier-additions-s1-browser-origins-s2-the-steward-route) say exactly what is answered. A server build needs no WebAssembly toolchain. To change the page, edit `crates/stratum-web` or `crates/stratum-web-core`, run `scripts/build-web.sh` and commit `crates/stratum-gate/web-dist/`.
