//! The profile document: the gate's exact matcher (E3a.12, E3a.13), the
//! document and ACL the client writes (E3a.11), and the rule's panic-freedom.

use proptest::prelude::*;
use stratum_node_core::{
    card_names_owner, profile_card, profile_card_path, profile_owner, DidNostr, NostrSecretKey,
    PodPath, PROFILE_CARD_RELATIVE,
};

fn key(byte: u8) -> DidNostr {
    NostrSecretKey::from_hex(&format!("{byte:02x}").repeat(32))
        .expect("fixed key")
        .public()
}

fn path(owner: &DidNostr) -> String {
    profile_card_path(owner).as_str().to_owned()
}

#[test]
fn the_profile_path_is_fixed() {
    let owner = key(7);
    let hex = owner.to_hex();
    assert_eq!(
        path(&owner),
        format!("/pods/{hex}/profile/card.jsonld"),
        "path"
    );
    assert_eq!(
        PodPath::pod_root(&owner)
            .join(PROFILE_CARD_RELATIVE)
            .expect("join")
            .as_str(),
        path(&owner),
        "relative form"
    );
    assert_eq!(
        profile_owner(path(&owner).as_bytes()),
        Some(owner),
        "matcher accepts it"
    );
}

/// E3a.13's raw-byte list, and the spellings the pod server is known to
/// serve as the card (profile-spike Q3), each refused by the matcher.
#[test]
fn the_refusal_table_is_refused_byte_for_byte() {
    let hex = key(7).to_hex();
    let upper = hex.to_uppercase();
    let base = format!("/pods/{hex}");
    let refused: Vec<Vec<u8>> = [
        format!("{base}/profile/card"),
        format!("{base}/profile/card.json"),
        format!("{base}/profile/card.JSONLD"),
        format!("{base}/profile/card%2ejsonld"),
        format!("{base}/profile/card.jsonld.acl"),
        format!("{base}/profile/card.jsonld/"),
        format!("{base}/profile/Card.jsonld"),
        format!("{base}/profile/"),
        format!("{base}/profile"),
        format!("{base}/profile/card.jsonld.meta"),
        format!("{base}/profile/card.jsonld.meta.json"),
        format!("{base}/profile//card.jsonld"),
        format!("{base}//profile/card.jsonld"),
        format!("{base}/profile/./card.jsonld"),
        format!("{base}/./profile/card.jsonld"),
        format!("{base}/profile/x/../card.jsonld"),
        format!("{base}/profile/%2e/card.jsonld"),
        format!("{base}/profile/%63ard.jsonld"),
        format!("{base}/profile/card.jsonld%00"),
        format!("/pods/{upper}/profile/card.jsonld"),
        format!("{base}/profile/card.jsonld?"),
        format!("{base}/profile/card.jsonld?x=1"),
        format!("{base}/profile/card.jsonld#me"),
        format!("{base}/profile/card.jsonld "),
        format!(" {base}/profile/card.jsonld"),
        format!("{base}/PROFILE/card.jsonld"),
        format!("{base}.acl"),
        format!("{base}/"),
        format!("/pods/{hex}0/profile/card.jsonld"),
        format!("/pods/{}/profile/card.jsonld", &hex[1..]),
        format!("/Pods/{hex}/profile/card.jsonld"),
        format!("//pods/{hex}/profile/card.jsonld"),
        format!("http://h/pods/{hex}/profile/card.jsonld"),
        format!("/pods/did:nostr:{hex}/profile/card.jsonld"),
        String::new(),
    ]
    .into_iter()
    .map(String::into_bytes)
    .chain([
        [base.as_bytes(), b"/profile/card.jsonld\0"].concat(),
        [base.as_bytes(), b"/profile/card.jsonld\r\n"].concat(),
        [base.as_bytes(), b"/profile/c\xc3\xa1rd.jsonld"].concat(),
    ])
    .collect();
    for target in refused {
        assert_eq!(
            profile_owner(&target),
            None,
            "{:?}",
            String::from_utf8_lossy(&target)
        );
    }
}

#[test]
fn a_key_that_is_not_a_point_is_refused() {
    // x = 0 is not the x-coordinate of a point on secp256k1.
    let target = format!("/pods/{}/profile/card.jsonld", "0".repeat(64));
    assert!(DidNostr::from_hex(&"0".repeat(64)).is_err(), "not a key");
    assert_eq!(profile_owner(target.as_bytes()), None, "refused");
}

proptest! {
    /// Accepting a target implies it is byte for byte the canonical path of
    /// the key it names, for arbitrary bytes.
    #[test]
    fn arbitrary_bytes_are_accepted_only_when_exact(target in proptest::collection::vec(any::<u8>(), 0..96)) {
        if let Some(owner) = profile_owner(&target) {
            prop_assert_eq!(target, path(&owner).into_bytes());
        }
    }

    /// One edit (insert, delete or replace a byte) of a valid path is
    /// accepted only when the result is itself exactly a valid path; an edit
    /// outside the key is always refused.
    #[test]
    fn single_edits_of_a_valid_path_are_refused(
        byte in 1u8..=0xfe,
        at in 0usize..90,
        edit in 0u8..3,
        insert in any::<u8>(),
    ) {
        let owner = key(byte);
        let valid = path(&owner).into_bytes();
        let mut edited = valid.clone();
        let at = at.min(valid.len() - 1);
        match edit {
            0 => edited.insert(at, insert),
            1 => { edited.remove(at); }
            _ => edited[at] = insert,
        }
        // Replacing a byte with itself is no edit: the path is still valid.
        prop_assume!(edited != valid);
        if let Some(found) = profile_owner(&edited) {
            prop_assert_eq!(&edited, &path(&found).into_bytes());
            // Only a replacement inside the key can name another key.
            prop_assert_eq!(edit, 2);
            prop_assert!((6..70).contains(&at));
        } else {
            prop_assert_ne!(edited, valid);
        }
    }

    /// Every valid key's path is accepted and names that key.
    #[test]
    fn every_key_is_matched(byte in 1u8..=0xfe) {
        let owner = key(byte);
        prop_assert_eq!(profile_owner(path(&owner).as_bytes()), Some(owner));
    }
}

#[test]
fn the_standard_card_names_its_owner_and_no_one_else() {
    let owner = key(9);
    let card = profile_card(&owner);
    assert!(
        card_names_owner(card.as_bytes(), &owner, None),
        "names its owner"
    );
    assert!(
        !card_names_owner(card.as_bytes(), &key(10), None),
        "and no one else"
    );
}

proptest! {
    /// The rule never panics and never accepts a card that lacks the
    /// owner's identifier, whatever the bytes.
    #[test]
    fn arbitrary_cards_never_panic(card in proptest::collection::vec(any::<u8>(), 0..512)) {
        let owner = key(11);
        let accepted = card_names_owner(&card, &owner, None);
        let did = owner.to_string();
        let names = card.windows(did.len()).any(|window| window == did.as_bytes());
        prop_assert!(!accepted || names);
    }

    /// Text built from JSON-LD's own pieces never panics either, and is
    /// accepted only when the naming statement is present.
    #[test]
    fn json_like_cards_are_never_accepted_without_the_owner(parts in proptest::collection::vec(
        prop::sample::select(vec![
            "{", "}", "[", "]", ":", ",", " ", "\n", "\"@id\"", "\"#me\"", "\"@context\"",
            "\"@type\"", "\"foaf\"", "\"owl\"", "\"owl:sameAs\"", "\"foaf:name\"", "\"s\"",
            "\"http://www.w3.org/2002/07/owl#\"", "\"http://xmlns.com/foaf/0.1/\"", "null",
            "true", "1.5", "\"did:nostr:\"", "\\u0000", "\"@graph\"",
        ]),
        0..40,
    )) {
        let owner = key(11);
        let card = parts.concat();
        prop_assert!(!card_names_owner(card.as_bytes(), &owner, None));
    }
}
