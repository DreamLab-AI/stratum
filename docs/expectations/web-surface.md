# Web surface expectations: the node's front page

What a member sees and does: [the web front page](../guides/web-surface.md). Crates: [`stratum-web-core`](../crates/stratum-web-core.md), [`stratum-web`](../crates/stratum-web.md), served by [`stratum-gate`](../crates/stratum-gate.md).

## Status of this contract

Revision 2 (8 December 2026). Revision 1 was written with the first build; this one follows the security review of that build and the first run in a browser. It covers a single-page application, Rust compiled to WebAssembly, that `stratum-gate` serves at `/` on the node's canonical origin, for a member whose key is in a NIP-07 browser extension (PodKey first).

Cases marked **unit** are checked by `cargo test -p stratum-web-core`; the test named is in that crate. Cases marked **wasm build** are checked by `scripts/build-web.sh`, which fails when they do not hold. Cases marked **gate** are checked by `cargo test -p stratum-gate`. Cases marked **native test** are checked by `cargo test -p stratum-web`, which needs no wasm toolchain. Cases marked **CI** are checked by the `web-dist` job of `.github/workflows/ci.yml` and nowhere else. Cases marked **review** are properties of the source that no test in this repository exercises, with the place to look. Cases marked **browser** need a real browser with a NIP-07 provider, against the built bundle served by a real gate. Four of the five browser cases have been run once, with a test provider and not with the PodKey extension; [In a browser](#in-a-browser) says which, on which build, and what is still open.

## What it is, and what it is not

The page holds no key, sets no cookie, keeps no session token, and stores nothing in the browser. Every request the page itself sends for a member is a fresh NIP-98 request, signed by the extension through `window.nostr.signEvent` and verified by the page before the page sends it. That sentence, WS24 and WS25 describe the page. An extension that intercepts requests on its own account can sign or repeat a request without the page: see WS92, which is open. It loads no script, font or image from anywhere but the node. It has no administrator function and no terminal.

It calls only routes the node already had. Nothing in the controller, the pod server or the signed-request profile changes.

## Terms

- **Canonical origin**: `node.canonical_origin`, such as `https://stratum.example`. The page is served from it, signs for it and fetches from it.
- **The extension**: whatever put `window.nostr` in the page. It is trusted to hold the key and not trusted to return what was asked for.
- **The core**: `stratum-web-core`, which decides. **The view layer**: `stratum-web`, which performs.
- **The dist**: the five files in `crates/stratum-gate/web-dist/`.

## Why user content on the same origin is tolerable

A member's pod is served from the same origin as the page, and a pod can hold files that an application wrote or that someone else was allowed to write. These four statements are the argument that such a file cannot act on the page. Each is checked, not assumed.

| # | Expectation | Checked by |
|---|---|---|
| WS1 | Every read under `/pods/<key>/` except the profile card needs a NIP-98 header. A browser cannot therefore load a member's file as a script, stylesheet, frame, image or top-level document: such loads carry no header and are answered 401. | gate (the unsigned-read rule, decision 4 in the gate's page), browser |
| WS2 | The page's content security policy allows script and style only from the embedded asset path, never `'self'`, so nothing under `/pods/` is an allowed source. | gate (Serving), browser |
| WS3 | The page never turns fetched bytes into markup, never opens a `blob:` address in a window or a frame, and renders a fetched file only when its stored media type is on a closed allow-list (WS31). The one `blob:` address the page hands to the browser for anything but an `img` is a download link's (WS32). | unit (`only_the_allow_list_previews`, `only_inert_types_are_previewed`, `a_download_is_saved_and_never_shown`), review (`stratum-web/src/dom.rs`: no `innerHTML`, `insertAdjacentHTML`, `document.write`, `eval` or `Function` anywhere in the crate) |
| WS4 | Pod and profile answers keep `Content-Security-Policy: sandbox`, `X-Content-Type-Options: nosniff` and `Cache-Control: no-store`. | gate (Serving) |

## The dist

| # | Expectation | Checked by |
|---|---|---|
| WS5 | `scripts/build-web.sh` writes exactly five files into `crates/stratum-gate/web-dist/`: `index.html`, `app.css`, `boot.js`, `stratum_web.js` and `stratum_web_bg.wasm`. It removes the directory first, so nothing else survives a build. | wasm build |
| WS6 | `index.html` refers to its assets only through the literal token `{{assets}}`. It has no inline script, no inline style, no `style` attribute and no event-handler attribute. | wasm build (the token), gate (Serving: the dist tests) |
| WS7 | `boot.js` is an ES module that imports `./stratum_web.js` and calls its default export. If the page cannot start it says so in the status line with `textContent`. | review (`crates/stratum-web/static/boot.js`), browser |
| WS8 | `stratum_web_bg.wasm` is at most 500 KiB (512,000 bytes) after `wasm-opt -Oz`. A larger one fails the build. | wasm build |
| WS9 | The `wasm-bindgen` crate is pinned exactly (`=0.2.129`) and the build refuses to run with a `wasm-bindgen` tool of any other version, so the JavaScript glue and the compiled module always agree. The build also refuses a `wasm-opt` other than binaryen 132, the release recorded in the script, and prints the compiler it used. | wasm build |
| WS10 | The bundle holds no path of the machine that built it: the repository, Cargo's home and the compiler's directory are remapped, and the build fails if any of them appears in the output. | wasm build |
| WS11 | A native `cargo test --workspace` compiles `stratum-web` as an empty library: all browser code is behind `cfg(target_arch = "wasm32")`. A server build embeds the committed dist and needs no wasm toolchain. | `cargo clippy -p stratum-web --all-targets` on a native target |
| WS12 | The build uses no JavaScript package and no package manager. | review (`scripts/build-web.sh`) |
| WS12a | `index.html`, `app.css` and `boot.js` in the dist are byte-equal to their sources in `crates/stratum-web/static/`, and that directory holds nothing else. | native test (`the_static_files_are_byte_equal_to_the_copies_the_gate_embeds`, `the_static_directory_holds_only_the_files_the_build_copies`) |
| WS12b | The committed dist is what the source builds to: CI installs Rust 1.99.1 with the `wasm32-unknown-unknown` target, `wasm-bindgen-cli` 0.2.129 and binaryen 132 (the release archive, checked against its published SHA-256), runs `scripts/build-web.sh` and fails on any difference in `crates/stratum-gate/web-dist/`. The job's tool versions are the ones the build pins. Limits: [Reproducing the dist](#reproducing-the-dist). | CI (`web-dist`), native test (`the_ci_job_installs_the_tool_versions_the_build_pins`) |

## Signing

| # | Expectation | Checked by |
|---|---|---|
| WS13 | The URL of a request is built once, and that one string is both signed (the `u` tag) and fetched. | unit (`a_body_is_hashed_and_a_bodiless_request_has_no_payload`), review (`stratum-web/src/net.rs`, `perform`) |
| WS14 | The event is kind 27235 with tags `u`, `method`, then `payload` exactly when the request has a body, then `nonce` (16 random bytes in hex), and empty content. | unit (`the_payload_tag_is_present_exactly_when_there_is_a_body`, the `EventTemplate` example) |
| WS15 | A body is hashed before the extension is asked. Bytes the page wrote are hashed in the core. A chosen file is hashed in the view layer with RustCrypto `sha2`, one 2 MiB slice at a time, so the whole file is never in wasm memory. The page implements no cryptography of its own. | unit (`an_upload_is_hashed_then_created_and_never_silently_overwrites`, `chunks_cover_the_file_exactly_once`), review (`stratum-web/src/app.rs`, `hash_chosen_file`) |
| WS16 | `created_at` is read immediately before `signEvent` is called, after any wait for an earlier prompt. | review (`stratum-web/src/net.rs`, `sign`) |
| WS17 | Calls to the extension are made one at a time, so the member sees one prompt at a time. Requests on the network are not serialised. | review (`SigningQueue` in `stratum-web/src/app.rs`), browser |
| WS18 | The event the extension returns is sent only if its event ID and BIP-340 signature verify (with `stratum-node-core`, the verifier the node uses) and its kind, creation time, tags and content are exactly those asked for. Members an extension adds to the object are dropped. | unit (`an_honest_signature_becomes_a_header_the_node_verifies`, `an_event_for_something_else_is_refused`, `a_forged_or_malformed_event_is_refused`, `members_an_extension_adds_are_dropped`) |
| WS19 | Every signed request carries the key the page was using when the core planned it, and the event is sent only if that key signed it, however long the request waited for its turn at the extension. A request planned before the member changed key in the extension is therefore not sent under the new key. A signed request that names no key is refused before the extension is asked: there is no way to accept an event whoever signed it. When the key in use is not the one that signed, the page returns to the doorway; a refusal about an earlier key leaves the present one alone. | unit (`another_key_is_refused`, `a_request_queued_before_a_key_switch_is_not_sent_under_the_new_key`, `a_signed_request_names_its_key_or_is_refused`, `every_signed_request_is_planned_for_the_key_in_use`, `a_request_queued_before_a_key_switch_stays_bound_to_the_old_key`, `a_signed_request_planned_with_no_key_is_refused_not_signed`, `a_signature_from_another_key_signs_the_member_out`), review (`stratum-web/src/net.rs`, `perform`: `expected_signer` is read before the signing turn is taken) |
| WS20 | Every request is sent with `credentials: 'omit'`, `cache: 'no-store'`, `redirect: 'error'`, `mode: 'same-origin'` and `referrerPolicy: 'no-referrer'`. | review (`stratum-web/src/net.rs`, `perform`), browser |
| WS21 | A declined signature is a finished decision: the page reports it and sends nothing, and does not ask again by itself. | unit (`a_declined_signature_is_final`, `a_locked_or_declining_extension_is_a_state_not_a_loop`) |
| WS22 | A write whose answer is lost is reported as possibly done and is never sent again by the page. The member decides. This holds for uploads, deletions, the redemption and installation actions. | unit (`a_lost_answer_to_a_write_is_reported_and_never_sent_again`, `a_lost_redemption_is_looked_up_not_repeated`, `an_action_whose_answer_is_lost_is_not_repeated`) |
| WS23 | A 401 is explained as a signature that was too old or a wrong clock. When the answer carries a `Date` more than 60 seconds from this device's clock, the message says by how much and in which direction. | unit (`a_stale_clock_is_named_with_its_direction`, `an_unreachable_node_is_not_mistaken_for_no_membership`) |
| WS24 | The page itself sends one request unsigned: the fetch of the node's notice. (The browser also fetches the page's own five files, and the glue fetches the module, with no signature; an extension may add one of its own, WS92.) | unit (`only_the_notice_is_unsigned`, `every_signed_request_is_planned_for_the_key_in_use`) |

## The doorway and joining

| # | Expectation | Checked by |
|---|---|---|
| WS25 | The page waits up to three seconds for `window.nostr`. If none appears it says so, with a "check again". The page itself asks the extension for nothing until the member presses "Continue with PodKey". What an extension signs unasked is WS92. | unit (`the_page_waits_for_the_extension_and_says_when_there_is_none`, `nothing_is_asked_of_the_extension_before_the_member_continues`), browser |
| WS26 | The doorway distinguishes: no extension; extension locked; extension declined; not a member; suspended; a membership still being set up; and a node that could not be asked. A node that could not be asked, or a refused signature, is never shown as "not a member". | unit (`the_node_decides_who_is_a_member`, `an_unreachable_node_is_not_mistaken_for_no_membership`, `a_membership_answer_about_another_key_is_not_believed`) |
| WS27 | The invitation is read from `#/join/<invitation>` or a paste box. It is in the fragment, so it is in no request line. Once the state holds it, the page replaces the address of the current history entry with `#/join` (`history.replaceState`), so neither the address bar nor Back holds it, and no address the page sets afterwards contains it. This holds for a page opened at the link and for a link followed while the page is open. | unit (`known_screens_round_trip`, `the_invitation_leaves_the_address_once_the_state_holds_it`, `no_address_the_page_sets_holds_the_invitation`, `an_invitation_arriving_later_is_taken_and_removed_the_same_way`), review (`Effect::ReplaceRoute` in `stratum-web/src/app.rs`), browser (not yet run on a build with the replacement) |
| WS28 | Before anything is signed for a join, the node's notice must name this origin, hash to the digest sent with it, and be the admission notice this build knows. The join screen shows the key about to be used and the notice text. | unit (`a_notice_that_fails_a_check_is_refused_before_anything_is_signed`, `nothing_is_redeemed_without_a_good_invitation_and_a_checked_notice`) |
| WS29 | Joining follows `stratum join`: redeem with the admission claim; ask for the membership until the pod is provisioned (five times by itself, then by hand); write the standard profile card and its access rules where missing, each only-if-absent; confirm. Closed invitations, a refused invitation and a full node each have their own words. | unit (`joining_follows_the_client_step_for_step`, `closed_invitations_and_a_refused_invitation_have_their_own_words`, `provisioning_that_takes_long_is_handed_back_to_the_member`, `a_card_that_is_not_the_members_does_not_stop_the_join`) |
| WS29a | A key whose membership is already `reserved` or `provisioned` when it signs in is shown that, with what continuing will do, and a "Continue joining" control. The steps of WS29 after the redemption, which sign and which make the profile card readable by anyone, start from that control and from nothing else: not from the node's answer, not from reaching the join screen, not from the notice arriving. The request is forgotten when another key signs in. | unit (`a_membership_left_half_done_is_continued`, `a_membership_left_half_done_signs_nothing_until_the_member_continues`, `continuing_is_asked_per_key_and_only_for_a_pending_membership`) |

## The pod

| # | Expectation | Checked by |
|---|---|---|
| WS30 | A container's listing is read in the JSON-LD shape the pod server writes. A listed child is shown only if it is on this origin, in this pod, directly inside the container, and a path the gate accepts. Others are counted and not shown or followed. | unit (`the_observed_shape_is_read`, `a_child_outside_the_container_is_never_followed`, `a_listing_for_another_folder_is_ignored`) |
| WS31 | A file is previewed only when the node stored it as `text/plain` or `application/json` (shown as text in a text node, cut at 256 KiB) or as PNG, JPEG, GIF or WebP within 20 MiB (shown by an `img` from a `blob:` address retyped to that media type). HTML, SVG, Turtle, PDF and everything else are download only. | unit (`only_the_allow_list_previews`, `an_oversized_image_is_download_only`, `only_inert_types_are_previewed`), browser |
| WS32 | A download is a signed fetch into a blob, retyped `application/octet-stream`, offered through a link with the `download` attribute whose address is that blob's, and revoked afterwards. The page clicks the link and never opens the blob in a window or a frame. In a browser that ignores `download`, the click is a navigation to a blob of `application/octet-stream`, which a browser saves or refuses and does not render. | unit (`a_download_is_saved_and_never_shown`), review (`save_blob` in `stratum-web/src/app.rs`), browser |
| WS33 | An upload is a raw `PUT` of at most 50 MiB with `If-None-Match: *`. If the name is taken nothing is written, and replacing it is a second decision. | unit (`an_upload_is_hashed_then_created_and_never_silently_overwrites`, `a_file_that_is_too_large_or_badly_named_is_not_hashed_or_sent`) |
| WS34 | A name must fit the gate's character rule, may not begin with a full stop, and may not end in `.acl` or `.meta`. The page offers a corrected name for editing and never changes one silently. | unit (`names_follow_the_gate_rule_and_the_reserved_endings`, `a_suggested_name_is_within_the_character_rule`) |
| WS35 | Deleting needs a confirmation. The page offers no deletion of a folder or of an access-rules document. | unit (`deleting_needs_a_confirmation_and_spares_folders_and_access_rules`) |
| WS36 | "New folder" sends nothing: it opens a folder that will exist once a file is uploaded into it. | unit (`a_new_folder_is_a_place_to_upload_into_not_a_request`) |
| WS37 | Leaving a screen releases the fetched blob, any image address and the chosen file. | unit (`leaving_a_screen_releases_the_blob_and_the_chosen_file`) |
| WS38 | A card shows the `stratum attach` command for this origin, ready to copy. | unit (`the_attach_card_prints_the_command_for_this_origin`) |

## The profile

| # | Expectation | Checked by |
|---|---|---|
| WS39 | The profile screen shows the member's identifier, the address of the public card, what the card is and who can read it, judged by the rules of `stratum profile init` and the same functions of `stratum-node-core`. | unit (`a_custom_card_that_names_the_owner_is_kept`, `a_card_for_another_key_or_of_another_kind_is_a_conflict`, `the_acl_is_standard_only_byte_for_byte`) |
| WS40 | The screen reads by itself and writes only when asked. Publishing writes the standard card and the standard access rules, each only if absent. | unit (`the_profile_screen_reads_and_writes_only_when_asked`) |
| WS41 | A card that does not qualify is replaced only after a confirmation and only on the version that was read (`If-Match`). With no version tag, or a changed card, nothing is written. | unit (`a_card_that_does_not_qualify_is_replaced_only_on_its_version`, `a_card_without_a_version_tag_is_not_replaced_blind`) |

## Applications

| # | Expectation | Checked by |
|---|---|---|
| WS42 | The screen lists the member's installations and the catalogue, read with the controller's own wire types. An answer about another member or another installation is refused. | unit (`an_installation_view_round_trips_through_the_shared_type`, `an_answer_about_someone_or_something_else_is_refused`, `jobs_and_action_answers_are_read`) |
| WS43 | A manual run needs a period and carries a fresh operation ID. A withdrawal needs a confirmation, and the containers whose access rules still name the application are shown with the command that cleans them. | unit (`a_manual_run_needs_a_period_and_carries_a_fresh_operation_id`, `a_withdrawal_needs_a_confirmation_and_reports_what_is_left_to_clean`) |
| WS44 | A suspension met in the middle of a session returns the page to the doorway. | unit (`a_suspension_met_mid_session_closes_the_door`) |

## The page itself

| # | Expectation | Checked by |
|---|---|---|
| WS45 | The DOM is built with `createElement` and `textContent`. The page sets no `style` attribute, no `element.style` property and no event-handler attribute; every event reaches one of five listeners attached once. | review (`stratum-web/src/dom.rs`, `listen` in `app.rs`), gate (Serving: the dist tests) |
| WS46 | A link's address is a fragment built from a parsed route. A fragment typed or linked by anyone selects a screen and nothing more: a pod path outside the gate's rule is the pod root. | unit (`a_hostile_fragment_selects_only_the_root`) |
| WS47 | Text from the node shown to the member is stripped of control characters and shortened. | unit (`the_envelope_is_read_and_its_text_is_made_plain`, `a_provisioning_error_is_made_plain`) |
| WS48 | The current time and every random byte reach the core as arguments. | review (`Env` in `stratum-web-core/src/state.rs`) |
| WS49 | The status line is an `aria-live` region that says what the page is waiting for ("Waiting for PodKey…", "Sending…"). Controls are buttons and links, reachable by keyboard, at least 44 px in each direction. Light and dark follow the system. | review (`static/index.html`, `static/app.css`), browser |

## Serving

The gate's rows: how `/` and `/_stratum/assets/<build-id>/<name>` are served, the headers of each, the build ID, and the tests over the committed dist. They are numbered from WS50; the browser rows below start at WS90. "gate" is `cargo test -p stratum-gate --test gate`, "real pod" is `--test real_pod` and "unit" is the crate's unit tests.

| # | Expectation | Checked by |
|---|---|---|
| WS50 | The committed dist is five non-empty files. `index.html` names its assets only through `{{assets}}`, names nothing but the four assets, and holds no inline script, `style` element, `style` attribute, event-handler attribute or `javascript:` URL. `stratum_web_bg.wasm` starts with the WebAssembly magic. The check itself is shown to find each kind of inline code. | gate (`ws50_*`) |
| WS51 | The build ID is the first 16 lower-case hex digits of the SHA-256 over the five files in order, each preceded by its name, a NUL, its decimal length and a line feed; computed once at start. | unit (`build_id_is_the_documented_digest`, against `sha256sum`), gate (`ws52_the_page_is_served_with_exactly_its_fields`, recomputed in the test) |
| WS52 | `GET /` is `index.html` with every token replaced by `/_stratum/assets/<build-id>` and no token left, with exactly the ten page fields in order. | gate, unit |
| WS53 | `HEAD /` is the head of `GET /`, byte for byte, and no body. | gate |
| WS54 | The page's policy is built from the directory's canonical origin and nothing in the request (`Host` case, `X-Forwarded-*`, `Forwarded`, `Referer`). `script-src` is the asset path and `'wasm-unsafe-eval'`; `style-src` is the asset path; neither allows `'self'`, inline, `data:`, `blob:` or a wildcard. | gate |
| WS55 | Everything the served page loads is an asset of this build, and each is served. | gate |
| WS56 | A page or asset request logs the route class `web`, no owner and no requester. | gate |
| WS57 | Each asset is served at `/_stratum/assets/<build-id>/<name>` with its exact type, exactly the eight asset fields, the committed bytes and no `Content-Encoding`. | gate, unit |
| WS58 | An asset's `ETag` is its own SHA-256, strong; `Cache-Control` is `public, max-age=31536000, immutable`. | gate |
| WS59 | `If-None-Match` naming the tag (as written, weak, in a list, or `*`) is 304 with no body; a tag that does not match is the whole asset. `HEAD` has no body. | gate, unit |
| WS60 | A connection is kept for the next request unless the caller asks to close. | gate |
| WS61 | No fallback: a wrong build ID, an unknown name, any query, `.`/`..`, an encoded character, an empty or extra segment, a trailing slash, `/index.html` and every other path at or under `/_stratum` is 404, for any method and for a member-signed request, and reaches neither the pod server nor the controller. A query outside the grammar is 400. | gate, unit, real pod |
| WS62 | A method other than `GET` or `HEAD` on the page or an asset is 405 with `Allow: GET, HEAD`. | gate |
| WS63 | Another `Host` is 421 and another `Origin` 403 on the page and on an asset; the canonical `Origin` is accepted; no CORS field is sent. | gate |
| WS64 | With no member directory the page and the assets are 503 `gate_unavailable`; a target that names nothing is still 404. | gate |
| WS65 | The page and assets are still served after the directory's lease has run out, with the origin last held, while pod requests are 503. | gate |
| WS66 | The proxy listener serves no page: 403 `app_forbidden`. | gate |
| WS67 | Page and asset requests are counted by no rate bucket and take nothing from the signed limits. | gate |
| WS68 | An unsigned `GET` or `HEAD` of any pod path other than exactly the profile card is 401 whatever `Sec-Fetch-Dest` and the other fetch metadata say, and is not forwarded. | gate, real pod |
| WS69 | Every answer relayed from a pod, whatever its status and on either listener, carries exactly one `Content-Security-Policy: sandbox`, one `X-Content-Type-Options: nosniff` and one `Cache-Control: no-store`, replacing the pod server's. Only a fixed list of fields is relayed from a pod (`POD_RELAYED_FIELDS`: content type and encoding, validators, ranges, `Location`, `Link`, the Solid access and method fields, `WWW-Authenticate`, `Retry-After`, `Date`, `Vary`); every other field, known or not, is dropped, so `Service-Worker-Allowed`, `Clear-Site-Data`, `Set-Cookie`, `Strict-Transport-Security`, reporting fields and every `Access-Control-` field never reach the caller. | gate, real pod, unit |
| WS70 | The whole page or asset answer must be written within 60 seconds; past that the connection is closed. | unit (`a_slow_reader_is_cut_off_at_the_whole_answer_deadline`) |
| WS71 | No compression: the gate sends the embedded bytes as they are. Known limit. | gate (WS57), docs |

## In a browser

Run once, on 8 December 2026: Chrome driven by automation, against a node served at its public name through a tunnel. The NIP-07 provider was a test provider built from PodKey's own signing code. It was **not the PodKey extension**, so nothing here says how the extension's own request interception behaves (WS92). The page was the first committed build, before the changes of revision 2. Record: [host run](../evidence/web-surface/host-run.md).

| # | Expectation | Checked by | Result |
|---|---|---|---|
| WS90 | The page loads and starts under the gate's policy, Trusted Types directives included, with no policy violation reported. In particular the `wasm-bindgen` glue runs. The glue has no `new Function` and no `eval`: where it cannot find the global object it gives up with `null`. If the Trusted Types directives ever break it, the gate drops those two directives and this row records why. | browser | passed: started under the full policy; no `securitypolicyviolation` event and no console message through the run |
| WS91 | A member signs in, lists the pod, uploads, previews a text file and an image, downloads, deletes, reads the profile and opens the applications screen. An invited key joins from `#/join/<invitation>`. | browser | passed, with the limit below |
| WS92 | The page and PodKey never both sign one request. PodKey's own interceptor leaves a request alone when it already carries `Authorization`. Read from its source, with its automatic signing on for the origin it signs a request the page sent unsigned (the notice, and the glue's fetch of the module), and repeats a request answered 401 with a signature of its own. The run records what the member then sees and whether that setting should be advised against. | browser, with the PodKey extension | **open: not run** |
| WS93 | An upload through the tunnel arrives with `Content-Length`, which the gate requires of a `PUT`. | browser | passed: uploads through the tunnel were accepted |
| WS94 | An HTML file and an SVG file in the pod are never rendered: not by a preview, not by a download, and not when their address is opened directly (401). | browser | passed |

Also seen in that run: the "no extension" state of the doorway (WS25), before the provider was installed; and a download through a link with `download` and a `blob:` address, which the policy (`default-src 'none'`) reported no violation for (WS32).

Limit observed in that run: after joining, the invitation was still in the address bar. That is what WS27 now removes. A second run the same day, against the rebuilt bundle, loaded a join link and saw the address become `#/join` at once; see the record.

## What this does not do, stated so that nobody relies on it

- **No size and no modification time in the list.** The pod server's listing names each child and says whether it is a container, and nothing else. Asking per file would cost a signature per row.
- **No empty folders.** The pod server creates a container on `PUT` only with a `Link` header that the gate does not forward. A folder comes into being with its first file.
- **No folder deletion and no editing of access rules.** What the pod server does with `DELETE` on a container is not established, and writing access rules needs the client's ACL editor. Both stay with `stratum`.
- **No installing and no grant clean-up.** Installing an application and cleaning up after a withdrawal change the access rules of the member's folders and state to the node that they were read back. The page shows the `stratum app install` and `stratum app cleanup` commands instead.
- **No profile fields.** The client writes one fixed card; so does the page.
- **No terminal, no administrator function, no export.**
- **No write probe on joining.** `stratum join` writes, reads and deletes a probe file first. The page goes straight to the profile card, which exercises the same write and read.
- **No compression by the gate.** Whatever is in front of it may compress.
- **No say over what an extension does by itself.** The page verifies what it asked the extension to sign. With PodKey's automatic request signing on for the node's origin, PodKey, read from its source, signs requests the page sent unsigned and repeats a request answered 401 with its own signature. Neither passes the page's check. Leave that setting off for the node until WS92 has been run.
- **The page does not survive a slow approval.** A signature is valid for 60 seconds. A member who takes longer to approve a prompt, or an upload that takes longer than that to arrive, is refused and must be sent again.

## Reproducing the dist

WS12b is only as good as the build is repeatable, so this is what has and has not been shown.

- **Shown, 8 December 2026.** The committed dist was built a second time from a second checkout at another path, with another target directory, an empty Cargo home that fetched every crate again, and the `wasm-opt` of binaryen's own release archive in place of the packaged one used for the first build. All five files had the same SHA-256 as the committed ones. Both builds ran on the same x86-64 Linux machine with the same Rust 1.99.1.
- **Not shown.** The `web-dist` job has not run on GitHub: that the hosted runner's Rust 1.99.1 gives these bytes is expected, since it is the same release, and is unverified until the job first runs. Nothing is known about a build on another operating system or processor.
- **The compiler is pinned for that job only.** The repository has no `rust-toolchain.toml`, and the script does not refuse a compiler. Someone who rebuilds the dist with another Rust release will commit different bytes, and the job will fail until the dist is rebuilt with 1.99.1 or the job and the dist are moved to the new release together. `wasm-bindgen` and `wasm-opt` are refused by the script at any other version.
- **What the job does not cover.** It compares the dist with what the source builds to. It says nothing about the source, the compiler or the two tools themselves, and it is no check at all on a commit that changes the workflow.

## Measured sizes

From `scripts/build-web.sh` on 8 December 2026, with Rust 1.99.1, `wasm-bindgen` 0.2.129 and `wasm-opt` version 132, at revision 2.

| File | Bytes | Brotli (quality 11) |
|---|---|---|
| `stratum_web_bg.wasm`, as compiled | 1,203,842 | |
| `stratum_web_bg.wasm`, after `wasm-bindgen` | 503,056 | |
| `stratum_web_bg.wasm`, after `wasm-opt -Oz` (shipped) | 455,131 | 151,313 |
| `stratum_web.js` | 37,884 | 6,227 |
| `app.css` | 7,612 | 1,768 |
| `index.html` | 611 | |
| `boot.js` | 468 | |

The shipped module is 444 KiB against a budget of 500 KiB. The first build's was 451,877 bytes.
