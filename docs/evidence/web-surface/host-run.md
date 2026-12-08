# Web front page: host run (8 December 2026)

The page was opened in Chrome, driven by automation, at the public name of a node served through a tunnel. The name is written `stratum.example` here. The page was the bundle as first committed (`02da8b2`, a module of 451,877 bytes), served by the gate that embeds it: the build before the security review's changes.

The signing extension was a **test NIP-07 provider built from PodKey's own signing code. It was not the PodKey extension.** This run therefore says nothing about the extension's own behaviour, its signing or repeating of requests on its own account included.

Cases are those of [the contract](../../expectations/web-surface.md).

## Host cases

| Case | Observed | Result |
|---|---|---|
| WS90 | The page started under the gate's full policy, the two Trusted Types directives included. No `securitypolicyviolation` event was reported and the console held no message from the start of the run to its end. | passed |
| WS91 | An invited key opened `https://stratum.example/#/join/<invitation>` and joined. The provider was asked for a signature for the membership question, the redemption, the `GET` and the `PUT` of the profile card, the `GET` and the `PUT` of the card's `.acl`, the confirmation and the pod listing. The member then uploaded a text file, a PNG, an HTML file and an SVG file; previewed the text file as text and the PNG as an image of 1 by 1 pixel; downloaded through a link with `download` whose address was a `blob:` URL; deleted a file after the confirmation; and opened the profile and the applications screens. | passed |
| WS92 | Not run. It needs the PodKey extension itself, with its automatic request signing on for the origin. | open |
| WS93 | The uploads above went through the tunnel and were accepted by the gate, which requires `Content-Length` of a `PUT`. | passed |
| WS94 | Asked to preview the HTML file and the SVG file, the page said "This kind of file is not shown in the page". The document held no `iframe`, `object` or `embed`, and the scripts in the two files did not run. A direct `GET` of the HTML file's address with no signature was answered 401. | passed |

Before the provider was installed, the doorway showed its "no extension" state (WS25).

## Limit observed

After the join, the invitation was still in the address bar. The page at that build read the invitation from the fragment and left the fragment as it was. The page now replaces the current history entry's address with `#/join` once it holds the invitation (WS27). That change is checked by unit tests only: it has not been run in a browser.

## What this run does not show

- WS92: how the page and the PodKey extension behave together, in particular whether PodKey signs the page's unsigned requests and repeats a request answered 401.
- Anything about the build that followed the security review: a request bound to the key it was planned for (WS19), a half-done membership waiting for "Continue joining" (WS29a) and the invitation leaving the address (WS27).
- A browser other than Chrome, a browser that ignores the `download` attribute, or a phone.
- A member whose key is changed in the extension during a session, a suspended member, or a node with invitations closed.

## Second run, same day, rebuilt bundle

After the review fixes the bundle was rebuilt (a module of 455,131 bytes) and the node's gate replaced. The same browser and test provider were used, with the key that had joined in the first run.

| Check | Result |
|---|---|
| A join link was loaded: `#/join/<32 characters>` | The address became `#/join` at once (WS27). |
| Sign in with a key that is already a member | "This key is already a member here", then the pod. One signature, for the admission operation. |
| Listing, upload of a text file, preview of it as text | Passed. The listing showed the files of the first run and the new one. |
| Profile and applications screens | Passed. |
| Policy | Zero `securitypolicyviolation` events through the run. |

Nine signatures were asked for in all: the admission operation, two listings, one `PUT`, one `GET` of the file, the profile card and its `.acl`, the catalogue and the installations. The join itself was not repeated, so the stop before a pending join continues (WS29a) has not been seen in a browser. WS92 is still open.
