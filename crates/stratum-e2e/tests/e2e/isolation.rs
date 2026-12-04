//! Scenario 2: isolation through the real gate, using only the client
//! (E2.9, E2.27).

use std::fmt::Write as _;

use crate::support::stack::Run;
use crate::support::{Stack, Tenant};

/// Exit status of `forbidden`.
const FORBIDDEN: i32 = 12;

/// An ACL holding the owner's full control of their pod and, when given, a
/// read grant to `reader`, both inherited by everything in the pod.
fn root_acl(owner: &Tenant, reader: Option<&Tenant>) -> String {
    let pod = owner.pod("");
    let mut acl = format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#> .\n\
         <#owner> a acl:Authorization ;\n\
         acl:agent <{}> ;\n\
         acl:accessTo <{pod}> ;\n\
         acl:default <{pod}> ;\n\
         acl:mode acl:Read, acl:Write, acl:Control .\n",
        owner.did
    );
    if let Some(reader) = reader {
        let _ = write!(
            acl,
            "<#reader> a acl:Authorization ;\n\
             acl:agent <{}> ;\n\
             acl:accessTo <{pod}> ;\n\
             acl:default <{pod}> ;\n\
             acl:mode acl:Read .\n",
            reader.did
        );
    }
    acl
}

/// Each command `intruder` might run against `victim`'s pod, with the
/// refusal it must get.
fn refused_everywhere(stack: &Stack, intruder: &Tenant, victim: &Tenant, code: i32) {
    let resource = victim.pod("private/x.txt");
    let attempts: Vec<(&str, Run)> = vec![
        (
            "get",
            stack.get(intruder, &resource).expect_err("get is refused"),
        ),
        ("put", stack.put(intruder, &resource, b"intruder")),
        (
            "rm",
            stack.tenant(intruder, &["pod", "rm", &resource, "--yes"]),
        ),
        (
            "ls",
            stack.tenant(intruder, &["pod", "ls", &victim.pod("")]),
        ),
        (
            "ls nested",
            stack.tenant(intruder, &["pod", "ls", &victim.pod("private/")]),
        ),
        (
            "acl get",
            stack.tenant(intruder, &["pod", "acl", "get", &victim.pod("")]),
        ),
    ];
    for (what, run) in attempts {
        assert_eq!(
            run.code, code,
            "{} {what} on {}'s pod: {run}",
            intruder.name, victim.name
        );
    }
}

/// A and B write and read their own; each is refused on the other's pod; a
/// key that is not a member is refused everywhere; A grants B read, B reads
/// and still cannot write; A withdraws and B is refused again.
#[test]
fn tenants_are_isolated_through_the_gate() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    let b = stack.new_tenant("b");
    let c = stack.new_tenant("c");
    stack.admit(&a);
    stack.admit(&b);

    let a_bytes = b"A's private bytes\n".to_vec();
    let b_bytes = b"B's private bytes\n".to_vec();
    stack.put(&a, "private/x.txt", &a_bytes).ok();
    stack.put(&b, "private/x.txt", &b_bytes).ok();
    assert_eq!(stack.get(&a, "private/x.txt").expect("A reads"), a_bytes);
    assert_eq!(stack.get(&b, "private/x.txt").expect("B reads"), b_bytes);

    refused_everywhere(&stack, &a, &b, FORBIDDEN);
    refused_everywhere(&stack, &b, &a, FORBIDDEN);
    // C holds no membership: the gate refuses C (403) on every pod,
    // including the one C's key would own.
    refused_everywhere(&stack, &c, &a, FORBIDDEN);
    refused_everywhere(&stack, &c, &b, FORBIDDEN);
    let own = stack.put(&c, "private/x.txt", b"c");
    assert_eq!(own.code, FORBIDDEN, "C on its own would-be pod: {own}");

    // Nothing the intruders tried changed anything.
    assert_eq!(stack.get(&a, "private/x.txt").expect("A reads"), a_bytes);
    assert_eq!(stack.get(&b, "private/x.txt").expect("B reads"), b_bytes);

    let original = stack
        .tenant(&a, &["pod", "acl", "get"])
        .ok()
        .stdout
        .into_bytes();
    let grant = stack.dirs.work.join("grant.ttl");
    std::fs::write(&grant, root_acl(&a, Some(&b))).expect("write grant");
    stack
        .tenant(
            &a,
            &["pod", "acl", "put", "", grant.to_str().expect("utf-8")],
        )
        .ok();
    assert_eq!(
        stack
            .get(&b, &a.pod("private/x.txt"))
            .expect("B reads with the grant"),
        a_bytes
    );
    let listing = stack.tenant(&b, &["pod", "ls", &a.pod("private/")]).ok();
    assert!(
        listing.stdout.contains(&a.pod("private/x.txt")),
        "{listing}"
    );
    let write = stack.put(&b, &a.pod("private/x.txt"), b"overwrite");
    assert_eq!(
        write.code, FORBIDDEN,
        "B cannot write with a read grant: {write}"
    );
    let remove = stack.tenant(&b, &["pod", "rm", &a.pod("private/x.txt"), "--yes"]);
    assert_eq!(
        remove.code, FORBIDDEN,
        "B cannot delete with a read grant: {remove}"
    );
    let acl = stack.tenant(&b, &["pod", "acl", "get", &a.pod("")]);
    assert_eq!(
        acl.code, FORBIDDEN,
        "B cannot read A's ACL without Control: {acl}"
    );

    let withdraw = stack.dirs.work.join("withdraw.ttl");
    std::fs::write(&withdraw, &original).expect("write original");
    stack
        .tenant(
            &a,
            &["pod", "acl", "put", "", withdraw.to_str().expect("utf-8")],
        )
        .ok();
    refused_everywhere(&stack, &b, &a, FORBIDDEN);
    assert_eq!(stack.get(&a, "private/x.txt").expect("A reads"), a_bytes);
    assert_eq!(
        stack
            .tenant(&a, &["pod", "acl", "get"])
            .ok()
            .stdout
            .into_bytes(),
        original,
        "A's ACL is back to what provisioning wrote"
    );
}
