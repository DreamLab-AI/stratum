//! Step 5b, vault sync: end-to-end scenarios against the real binaries, the
//! real gate and the real pod server. The rows are VS1 to VS23 in
//! `docs/expectations/step-5.md`.

use crate::support::Stack;

/// The content type the vault writes.
const OCTET: &str = "application/octet-stream";

/// VS4 (the first proof): the real pod server, through the real gate,
/// enforces the conditions the vault relies on. A stale `If-Match` on `PUT`
/// and on `DELETE` is 412 and leaves the resource unchanged, `If-None-Match:
/// *` on an existing resource is 412, and a `PUT` to a path whose
/// containers do not exist creates them and answers with an entity tag.
#[test]
fn vs4_the_real_pod_enforces_conditional_writes_through_the_gate() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    stack.admit(&a);
    let target = a.pod("vault/main/blobs/0123");

    // Create with If-None-Match: * under containers that do not exist yet.
    let created = stack.signed_as_with(
        &a,
        "PUT",
        &target,
        Some((b"one", OCTET)),
        &[("If-None-Match", "*")],
    );
    assert_eq!(created.status, 201, "{}", created.text());
    let etag = created.header("etag").expect("PUT answers an ETag").to_owned();

    // A second create-only write is refused and changes nothing.
    let again = stack.signed_as_with(
        &a,
        "PUT",
        &target,
        Some((b"two", OCTET)),
        &[("If-None-Match", "*")],
    );
    assert_eq!(again.status, 412, "{}", again.text());

    // A stale If-Match on PUT is refused and changes nothing.
    let stale = "\"stale-etag\"";
    let put = stack.signed_as_with(
        &a,
        "PUT",
        &target,
        Some((b"three", OCTET)),
        &[("If-Match", stale)],
    );
    assert_eq!(put.status, 412, "{}", put.text());

    // A stale If-Match on DELETE is refused and changes nothing.
    let delete = stack.signed_as_with(&a, "DELETE", &target, None, &[("If-Match", stale)]);
    assert_eq!(delete.status, 412, "{}", delete.text());

    let read = stack.signed_as(&a, "GET", &target, None);
    assert_eq!(read.status, 200);
    assert_eq!(read.body, b"one", "the resource is unchanged");
    assert_eq!(read.header("etag"), Some(etag.as_str()), "same tag");

    // The right tag is accepted: update, then delete.
    let updated = stack.signed_as_with(
        &a,
        "PUT",
        &target,
        Some((b"four", OCTET)),
        &[("If-Match", &etag)],
    );
    assert!(
        (200..300).contains(&updated.status),
        "{} {}",
        updated.status,
        updated.text()
    );
    let new_tag = updated.header("etag").expect("update answers an ETag").to_owned();
    assert_ne!(new_tag, etag, "a new body has a new tag");
    let gone = stack.signed_as_with(&a, "DELETE", &target, None, &[("If-Match", &new_tag)]);
    assert!((200..300).contains(&gone.status), "{}", gone.text());
    assert_eq!(stack.signed_as(&a, "GET", &target, None).status, 404);
}
