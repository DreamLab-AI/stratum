//! Step 3a: the profile document against the real gate and pod server
//! (E3a.11, E3a.12, E3a.13, E3a.14, E3a.15).

use std::io::Write as _;
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;

use stratum_node_core::{profile_acl, profile_card, DidNostr};

use crate::support::http::{self, Response};
use crate::support::stack::{stratum, Run};
use crate::support::{
    exit, put_acl, put_acl_as, root_acl, Stack, Tenant, Upstream, AUTHORITY, ORIGIN,
};

/// The seven fields the gate may send with a served profile, plus the
/// framing field it adds when the caller asked to close.
const PERMITTED: [&str; 8] = [
    "content-type",
    "content-length",
    "etag",
    "last-modified",
    "x-content-type-options",
    "content-security-policy",
    "cache-control",
    "connection",
];

/// The standard card for `tenant`.
fn card(tenant: &Tenant) -> String {
    profile_card(&tenant.did.parse::<DidNostr>().expect("DID"))
}

/// The standard card ACL for `tenant`.
fn card_acl(tenant: &Tenant) -> String {
    profile_acl(&tenant.did.parse::<DidNostr>().expect("DID"))
}

/// The card and its ACL on disk.
fn card_files(stack: &Stack, tenant: &Tenant) -> (PathBuf, PathBuf) {
    let dir = stack.dirs.pods.join(format!("pods/{}/profile", tenant.pk));
    (dir.join("card.jsonld"), dir.join("card.jsonld.acl"))
}

/// An unsigned `GET` of `tenant`'s profile path.
fn profile_get(stack: &Stack, tenant: &Tenant) -> Response {
    stack.unsigned("GET", &tenant.pod("profile/card.jsonld"), &[])
}

/// Asserts a served profile: 200, only the permitted fields, the fixed
/// values, and `body` (or no body for `HEAD`). `method` is the request's
/// method, optionally followed by a label for messages.
#[track_caller]
fn assert_served(response: &Response, body: &str, method: &str) {
    assert_eq!(response.status, 200, "{method}: {}", response.text());
    for (name, value) in &response.headers {
        let name = name.to_ascii_lowercase();
        assert!(
            PERMITTED.contains(&name.as_str()),
            "{method}: field {name} is not permitted: {:?}",
            response.headers
        );
        if name == "connection" {
            assert_eq!(value, "close", "{method}: the only framing field added");
        }
    }
    for (name, value) in [
        ("content-type", "application/ld+json"),
        ("x-content-type-options", "nosniff"),
        ("content-security-policy", "sandbox"),
        ("cache-control", "no-store"),
    ] {
        assert_eq!(response.header(name), Some(value), "{method}: {name}");
    }
    let length = body.len().to_string();
    assert_eq!(
        response.header("content-length"),
        Some(length.as_str()),
        "{method}: the length of the card"
    );
    if method.starts_with("GET") {
        assert_eq!(response.text(), body, "the stored card");
    } else {
        assert!(
            response.body.is_empty(),
            "HEAD has no body: {:?} {:?}",
            response.headers,
            response.text()
        );
    }
}

/// Asserts that `response` is the same 404, field for field and byte for
/// byte, as `reference`.
#[track_caller]
fn assert_same_404(response: &Response, reference: &Response, what: &str) {
    assert_eq!(response.status, 404, "{what}: {}", response.text());
    assert_eq!(response.headers, reference.headers, "{what}: fields");
    assert_eq!(response.body, reference.body, "{what}: body");
}

/// `stratum --json profile show <did>` with no key file at all.
fn profile_show(stack: &Stack, did: &str) -> Run {
    let connect = stack.gate().to_string();
    stratum(&[
        "--json",
        "profile",
        "show",
        did,
        "--origin",
        ORIGIN,
        "--connect",
        &connect,
    ])
}

/// E3a.11: `join` wrote exactly the standard card and ACL; `profile show`
/// reads it back with no key; for a member with no profile (as one
/// admitted before Step 3a), `profile init` writes both, and running it
/// again changes nothing.
#[test]
fn e3a_11_join_writes_the_profile_and_profile_init_and_show_work() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    let invitation = stack.invite(&a);
    let joined = stack.join(&a, &invitation, &[]).ok();
    let report = joined.json();
    assert_eq!(report["profile"]["card"]["outcome"], "written", "{joined}");
    assert_eq!(report["profile"]["acl"]["outcome"], "written", "{joined}");
    let (card_file, acl_file) = card_files(&stack, &a);
    assert_eq!(
        std::fs::read_to_string(&card_file).expect("card on disk"),
        card(&a)
    );
    assert_eq!(
        std::fs::read_to_string(&acl_file).expect("card ACL on disk"),
        card_acl(&a)
    );
    let shown = profile_show(&stack, &a.did).ok();
    assert_eq!(shown.json()["profile"], card(&a), "{shown}");
    assert_eq!(
        shown.json()["content_type"],
        "application/ld+json",
        "{shown}"
    );

    // A member with no profile: the profile container and anything kept
    // beside it are removed on disk, as for a member admitted before
    // Step 3a.
    let pod_root = stack.dirs.pods.join(format!("pods/{}", a.pk));
    std::fs::remove_dir_all(pod_root.join("profile")).expect("remove profile/");
    for entry in std::fs::read_dir(&pod_root).expect("pod root") {
        let path = entry.expect("entry").path();
        let name = path
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        if name.starts_with("profile.") {
            std::fs::remove_file(&path).expect("remove profile sibling");
        }
    }
    let none = profile_show(&stack, &a.did).code(exit::NOT_FOUND);
    assert!(none.json()["profile"].is_null(), "{none}");

    let init = stack.tenant(&a, &["--json", "profile", "init"]).ok();
    assert_eq!(init.json()["card"]["outcome"], "written", "{init}");
    assert_eq!(init.json()["acl"]["outcome"], "written", "{init}");
    assert_eq!(std::fs::read_to_string(&card_file).expect("card"), card(&a));
    assert_eq!(
        std::fs::read_to_string(&acl_file).expect("ACL"),
        card_acl(&a)
    );
    let modified = |path: &PathBuf| {
        std::fs::metadata(path)
            .expect("meta")
            .modified()
            .expect("mtime")
    };
    let (card_time, acl_time) = (modified(&card_file), modified(&acl_file));

    let again = stack.tenant(&a, &["--json", "profile", "init"]).ok();
    assert_eq!(again.json()["card"]["outcome"], "kept", "{again}");
    assert_eq!(again.json()["acl"]["outcome"], "kept", "{again}");
    assert_eq!(again.json()["acl"]["standard"], true, "{again}");
    assert_eq!(
        modified(&card_file),
        card_time,
        "the card was not rewritten"
    );
    assert_eq!(modified(&acl_file), acl_time, "the ACL was not rewritten");
    let shown = profile_show(&stack, &a.did).ok();
    assert_eq!(shown.json()["profile"], card(&a), "{shown}");
}

/// E3a.12: the unsigned `GET` and `HEAD` of exactly the profile path are
/// served for a `provisioned`, an `active` and a `suspended` owner with only
/// the permitted fields, and are the same 404 for a stranger and a removed
/// member. With the pod root private, neighbouring files are refused.
#[test]
fn e3a_12_profile_is_served_for_listed_owners_and_404_otherwise() {
    let stack = Stack::fresh(&[]);
    let active = stack.new_tenant("a");
    let provisioned = stack.new_tenant("p");
    let suspended = stack.new_tenant("s");
    let removed = stack.new_tenant("r");
    let stranger = stack.new_tenant("x");
    stack.admit(&active);
    stack.admit_provisioned(&provisioned);
    // The provisioned owner writes their own profile.
    let init = stack
        .tenant(&provisioned, &["--json", "profile", "init"])
        .ok();
    assert_eq!(init.json()["card"]["outcome"], "written", "{init}");
    stack.admit(&suspended);
    stack.suspend(&suspended.did);
    stack.admit(&removed);
    stack.suspend(&removed.did);
    stack
        .member_action("remove", &removed.did, &["--no-archive"])
        .ok();
    assert!(
        card_files(&stack, &removed).0.exists(),
        "the removed member's card is still on disk"
    );

    for (who, owner) in [
        ("active", &active),
        ("provisioned", &provisioned),
        ("suspended", &suspended),
    ] {
        assert_served(
            &profile_get(&stack, owner),
            &card(owner),
            &format!("GET {who}"),
        );
        let head = stack.unsigned("HEAD", &owner.pod("profile/card.jsonld"), &[]);
        assert_served(&head, &card(owner), &format!("HEAD {who}"));
    }

    let stranger_404 = profile_get(&stack, &stranger);
    assert_eq!(stranger_404.status, 404, "{}", stranger_404.text());
    assert_same_404(
        &profile_get(&stack, &removed),
        &stranger_404,
        "removed owner",
    );
    let stranger_head = stack.unsigned("HEAD", &stranger.pod("profile/card.jsonld"), &[]);
    assert_eq!(stranger_head.status, 404, "HEAD of a stranger's profile");
    let removed_head = stack.unsigned("HEAD", &removed.pod("profile/card.jsonld"), &[]);
    assert_eq!(
        removed_head.headers, stranger_head.headers,
        "HEAD 404 fields"
    );

    // Neighbouring private files, in the pod root and beside the card.
    stack.put(&active, "private.txt", b"private").ok();
    stack
        .put(&active, "profile/notes.txt", b"private notes")
        .ok();
    for target in [
        active.pod("private.txt"),
        active.pod("profile/notes.txt"),
        active.pod(""),
    ] {
        let response = stack.unsigned("GET", &target, &[]);
        assert_eq!(response.status, 401, "{target}: {}", response.text());
    }
}

/// E3a.13: with a public `acl:default` on `profile/`, the pod server itself
/// serves the listing and a neighbour unsigned, and the gate still refuses
/// both, and every other target but the exact card path.
#[test]
fn e3a_13_a_public_default_on_profile_still_leaves_neighbours_refused() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    stack.admit(&a);
    stack.put(&a, "profile/notes.txt", b"beside the card").ok();
    let container = a.pod("profile/");
    let public = format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#> .\n\
         @prefix foaf: <http://xmlns.com/foaf/0.1/> .\n\
         <#owner> a acl:Authorization ;\n\
         acl:agent <{}> ;\n\
         acl:accessTo <{container}> ;\n\
         acl:default <{container}> ;\n\
         acl:mode acl:Read, acl:Write, acl:Control .\n\
         <#public> a acl:Authorization ;\n\
         acl:agentClass foaf:Agent ;\n\
         acl:accessTo <{container}> ;\n\
         acl:default <{container}> ;\n\
         acl:mode acl:Read .\n",
        a.did
    );
    put_acl(&stack, &a, "profile/", public.as_bytes());

    // The pod server, asked directly, now serves them to anyone.
    for target in [a.pod("profile/notes.txt"), container.clone()] {
        let direct = http::exchange(
            stack.pod_addr(),
            &http::request("GET", &target, AUTHORITY, &[], None),
        );
        assert_eq!(direct.status, 200, "direct {target}: {}", direct.text());
    }

    // Through the gate, only the exact card path is served.
    assert_served(&profile_get(&stack, &a), &card(&a), "GET");
    for (target, status) in [
        (container, 401),
        (a.pod("profile"), 401),
        (a.pod("profile/notes.txt"), 401),
        (a.pod("profile/card"), 401),
        (a.pod("profile/card.jsonld.acl"), 401),
        (a.pod("profile/card.acl"), 401),
        (a.pod("profile/card.jsonld.meta"), 401),
        (a.pod("profile/card.jsonld?x=1"), 401),
        (a.pod("profile/card.jsonld?"), 401),
        (a.pod("profile/Card.jsonld"), 401),
        (a.pod("profile//card"), 400),
        (a.pod("profile/./card"), 400),
        (a.pod("profile/%2e/card"), 400),
    ] {
        let response = stack.unsigned("GET", &target, &[]);
        assert_eq!(response.status, status, "{target}: {}", response.text());
    }
    let upper = format!("/pods/{}/profile/card.jsonld", a.pk.to_ascii_uppercase());
    let response = stack.unsigned("GET", &upper, &[]);
    assert_eq!(response.status, 404, "upper-case key: {}", response.text());
    let empty = stack.unsigned(
        "GET",
        &a.pod("profile/card.jsonld"),
        &[("Authorization", "")],
    );
    assert_eq!(
        empty.status,
        401,
        "an empty Authorization: {}",
        empty.text()
    );
}

/// E3a.14: the gate sends upstream a fixed request whatever the caller
/// sent; a signed request after an unsigned one on the same connection is
/// verified on its own; an owner-only ACL, a deleted card and a card stored
/// with another content type are each the same 404 as a stranger's.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario, read top to bottom: the upstream request, then each unservable card"
)]
fn e3a_14_the_upstream_request_is_fixed_and_unservable_cards_are_404() {
    let stack = Stack::fresh_with(Upstream::Recorded, &[]);
    let a = stack.new_tenant("a");
    let x = stack.new_tenant("x");
    stack.admit(&a);
    stack.put(&a, "a.txt", b"A's file").ok();
    let stranger = profile_get(&stack, &x);
    assert_eq!(stranger.status, 404);

    let mark = stack.recorder().upstream_bytes();
    let response = stack.unsigned(
        "GET",
        &a.pod("profile/card.jsonld"),
        &[
            ("Accept", "text/turtle"),
            ("If-None-Match", "*"),
            ("If-Modified-Since", "Thu, 01 Jan 2026 00:00:00 GMT"),
            ("Range", "bytes=0-3"),
            ("Cookie", "session=1"),
            ("Origin", ORIGIN),
            ("X-Forwarded-For", "192.0.2.1"),
        ],
    );
    assert_served(&response, &card(&a), "GET with caller fields");
    let upstream = stack.recorder().upstream_since(mark);
    assert_eq!(
        upstream,
        format!(
            "GET {} HTTP/1.1\r\nHost: {AUTHORITY}\r\nAccept: application/ld+json\r\nConnection: close\r\n\r\n",
            a.pod("profile/card.jsonld")
        ),
        "exactly the fixed upstream request"
    );

    // Unsigned then signed on one connection.
    let mut stream = TcpStream::connect(stack.gate()).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("read timeout");
    let unsigned = format!(
        "GET {} HTTP/1.1\r\nHost: {AUTHORITY}\r\n\r\n",
        a.pod("profile/card.jsonld")
    );
    stream
        .write_all(unsigned.as_bytes())
        .expect("send unsigned");
    let first = http::read_response(&mut stream, Vec::new()).expect("first answer");
    assert_served(&first, &card(&a), "GET on a kept-alive connection");
    let mark = stack.recorder().upstream_bytes();
    stream
        .write_all(&a.signed_request("GET", &a.pod("a.txt"), None))
        .expect("send signed");
    let second = http::read_response(&mut stream, Vec::new()).expect("second answer");
    assert_eq!(second.status, 200, "{}", second.text());
    assert_eq!(second.body, b"A's file");
    assert!(
        stack
            .recorder()
            .upstream_since(mark)
            .contains("Authorization: Nostr "),
        "the signed request went upstream with its signature"
    );

    // An owner-only ACL on the card: private, so 404.
    let card_path = a.pod("profile/card.jsonld");
    let owner_only = format!(
        r##"{{"@context": {{"acl": "http://www.w3.org/ns/auth/acl#"}},
          "@graph": [{{"@id": "#owner", "@type": "acl:Authorization",
            "acl:agent": {{"@id": "{}"}}, "acl:accessTo": {{"@id": "{card_path}"}},
            "acl:mode": [{{"@id": "acl:Read"}}, {{"@id": "acl:Write"}}, {{"@id": "acl:Control"}}]}}]}}"##,
        a.did
    );
    put_acl_as(
        &stack,
        &a,
        "profile/card.jsonld",
        owner_only.as_bytes(),
        "application/ld+json",
    );
    assert_same_404(&profile_get(&stack, &a), &stranger, "owner-only ACL");
    put_acl_as(
        &stack,
        &a,
        "profile/card.jsonld",
        card_acl(&a).as_bytes(),
        "application/ld+json",
    );
    assert_served(
        &profile_get(&stack, &a),
        &card(&a),
        "GET, standard ACL again",
    );

    // The card deleted.
    stack
        .tenant(&a, &["pod", "rm", "profile/card.jsonld", "--yes"])
        .ok();
    assert_same_404(&profile_get(&stack, &a), &stranger, "deleted card");
    let init = stack.tenant(&a, &["--json", "profile", "init"]).ok();
    assert_eq!(init.json()["card"]["outcome"], "written", "{init}");
    assert_served(
        &profile_get(&stack, &a),
        &card(&a),
        "GET, card written again",
    );

    // The card stored as text/plain.
    let card_text = card(&a);
    let put = stack.signed_as(
        &a,
        "PUT",
        &card_path,
        Some((card_text.as_bytes(), "text/plain")),
    );
    assert!(
        put.status == 201 || put.status == 204 || put.status == 200,
        "the owner rewrites the card as text/plain: {} {}",
        put.status,
        put.text()
    );
    let signed_read = stack.signed_as(&a, "GET", &card_path, None);
    assert_eq!(
        signed_read.header("content-type").map(|value| value
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()),
        Some("text/plain"),
        "the pod server now labels the card text/plain"
    );
    assert_same_404(&profile_get(&stack, &a), &stranger, "card as text/plain");
}

/// D1 and the card's type, end to end: a card stored as `text/turtle` is the
/// same 404 as a stranger's; a card that names someone else, or two
/// identities, is that 404 too (logged as `profile_not_owner`); and a rich
/// hand-written card that names only its owner is served byte for byte.
#[test]
fn d1_a_card_that_does_not_name_its_owner_is_404_and_a_rich_one_is_served() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    let x = stack.new_tenant("x");
    stack.admit(&a);
    let stranger = profile_get(&stack, &x);
    assert_eq!(stranger.status, 404);
    let card_path = a.pod("profile/card.jsonld");
    let write = |body: &str, content_type: &str| {
        let put = stack.signed_as(&a, "PUT", &card_path, Some((body.as_bytes(), content_type)));
        assert!(
            matches!(put.status, 200 | 201 | 204),
            "the owner writes the card: {} {}",
            put.status,
            put.text()
        );
    };

    // A Turtle card, as the earlier release wrote: valid Turtle stored as
    // text/turtle (the pod server refuses JSON labelled as Turtle).
    let turtle = format!(
        "@prefix foaf: <http://xmlns.com/foaf/0.1/> .\n@prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
         <#me> a foaf:Person ; owl:sameAs <{}> .\n",
        a.did
    );
    write(&turtle, "text/turtle");
    assert_same_404(&profile_get(&stack, &a), &stranger, "stored as text/turtle");
    let someone_else = stack.new_tenant("y");
    write(&card(&someone_else), "application/ld+json");
    assert_same_404(&profile_get(&stack, &a), &stranger, "someone else's card");
    let two_identities = card(&a).replace(
        "\"owl:sameAs\"",
        &format!(
            "\"foaf:account\": {{\"@id\": \"{}\"}},\n  \"owl:sameAs\"",
            someone_else.did
        ),
    );
    write(&two_identities, "application/ld+json");
    assert_same_404(&profile_get(&stack, &a), &stranger, "two identities");
    write("not JSON at all", "application/ld+json");
    assert_same_404(&profile_get(&stack, &a), &stranger, "not JSON");

    let rich = format!(
        r##"{{
  "@context": {{
    "foaf": "http://xmlns.com/foaf/0.1/",
    "owl": "http://www.w3.org/2002/07/owl#",
    "rdfs": "http://www.w3.org/2000/01/rdf-schema#"
  }},
  "@id": "#me",
  "@type": "foaf:Person",
  "owl:sameAs": {{"@id": "{}"}},
  "foaf:nick": "ada",
  "rdfs:comment": "A comment with a colon: and nothing else.",
  "foaf:interest": ["chess", "rowing"],
  "foaf:homepage": {{"@id": "https://example.org/ada/"}}
}}
"##,
        a.did
    );
    write(&rich, "application/ld+json");
    assert_served(&profile_get(&stack, &a), &rich, "GET a rich card");
    let shown = profile_show(&stack, &a.did).ok();
    assert_eq!(shown.json()["names_owner"], true, "{shown}");
    assert_eq!(shown.json()["profile"], rich, "{shown}");
}

/// E3a.15: while B is suspended B's public profile is still served unsigned
/// and nothing else of B's is; a member suspended before writing any
/// profile has none (404).
#[test]
fn e3a_15_a_suspended_members_profile_stays_readable_and_nothing_else() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    let b = stack.new_tenant("b");
    let q = stack.new_tenant("q");
    stack.admit(&a);
    stack.admit(&b);
    stack.admit_provisioned(&q);
    stack.put(&b, "b.txt", b"B's file").ok();
    put_acl(&stack, &b, "", &root_acl(&b, &[(&a, "acl:Read")]));
    stack.suspend(&b.did);
    stack.suspend(&q.did);

    assert_served(&profile_get(&stack, &b), &card(&b), "GET suspended");
    let head = stack.unsigned("HEAD", &b.pod("profile/card.jsonld"), &[]);
    assert_served(&head, &card(&b), "HEAD suspended");
    let shown = profile_show(&stack, &b.did).ok();
    assert_eq!(shown.json()["profile"], card(&b), "{shown}");

    for target in [b.pod("b.txt"), b.pod(""), b.pod("profile/card.jsonld.acl")] {
        let response = stack.unsigned("GET", &target, &[]);
        assert_eq!(
            response.status,
            401,
            "unsigned {target}: {}",
            response.text()
        );
    }
    for (who, signer, target) in [
        ("B's own card", &b, b.pod("profile/card.jsonld")),
        ("B's own file", &b, b.pod("b.txt")),
        ("A on B's card", &a, b.pod("profile/card.jsonld")),
        ("A on B's file, granted", &a, b.pod("b.txt")),
    ] {
        let response = stack.signed_as(signer, "GET", &target, None);
        assert_eq!(response.status, 403, "{who}: {}", response.text());
        assert_eq!(response.code().as_deref(), Some("suspended"), "{who}");
    }
    let write = stack.signed_as(
        &b,
        "PUT",
        &b.pod("profile/card.jsonld"),
        Some((b"changed", "application/ld+json")),
    );
    assert_eq!(write.status, 403, "B's write to the card: {}", write.text());

    let none = profile_get(&stack, &q);
    assert_eq!(
        none.status,
        404,
        "suspended before any profile: {}",
        none.text()
    );
    let shown = profile_show(&stack, &q.did).code(exit::NOT_FOUND);
    assert!(shown.json()["profile"].is_null(), "{shown}");
}
