//! The public profile card as the page reads it.

use std::fmt;

use stratum_node_core::{
    card_names_owner, profile_acl, profile_card, profile_card_path, DidNostr, PROFILE_CONTENT_TYPE,
    PROFILE_MAX_BYTES,
};

/// Why an existing card is not served as the member's public profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardProblem {
    /// It is stored with a media type other than `text/turtle`.
    NotTurtle,
    /// It is larger than the 64 KiB the gate serves unsigned.
    TooLarge,
    /// It does not state, about `<#me>`, that it is this key.
    NamesSomeoneElse,
}

impl fmt::Display for CardProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotTurtle => "it is not stored as text/turtle, so it is never served publicly",
            Self::TooLarge => "it is larger than 64 KiB, so it is never served publicly",
            Self::NamesSomeoneElse => "it does not name your key as its owner",
        })
    }
}

/// What the member's profile card is, as `stratum profile init` judges it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardState {
    /// There is none.
    Missing,
    /// It is exactly the standard card the client writes.
    Standard,
    /// It is not the standard text, but it is Turtle within the size limit
    /// and names the owner. It is left alone.
    NamesOwner,
    /// It exists and does not qualify.
    Conflict(CardProblem),
}

/// Judges the answer to a signed `GET` of the member's own card.
///
/// `status` is the HTTP status (200 or 404; any other is not a card state
/// and is the caller's to report), `content_type` and `body` are the
/// answer's. The rules are `stratum profile init`'s: stored as
/// `text/turtle`, at most 64 KiB, and naming the owner by
/// `stratum-node-core`'s `card_names_owner`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{profile_card, DidNostr};
/// use stratum_web_core::{assess_card, CardProblem, CardState};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let card = profile_card(&owner);
/// assert_eq!(assess_card(200, Some("text/turtle"), card.as_bytes(), &owner), CardState::Standard);
/// assert_eq!(assess_card(404, None, b"", &owner), CardState::Missing);
/// assert_eq!(
///     assess_card(200, Some("text/html"), card.as_bytes(), &owner),
///     CardState::Conflict(CardProblem::NotTurtle),
/// );
/// # Ok(())
/// # }
/// ```
pub fn assess_card(
    status: u16,
    content_type: Option<&str>,
    body: &[u8],
    owner: &DidNostr,
) -> CardState {
    if status == 404 {
        return CardState::Missing;
    }
    let essence = content_type
        .and_then(|value| value.split(';').next())
        .map(str::trim)
        .unwrap_or_default();
    if !essence.eq_ignore_ascii_case(PROFILE_CONTENT_TYPE) {
        return CardState::Conflict(CardProblem::NotTurtle);
    }
    if body.len() > PROFILE_MAX_BYTES {
        return CardState::Conflict(CardProblem::TooLarge);
    }
    if body == profile_card(owner).as_bytes() {
        return CardState::Standard;
    }
    if card_names_owner(body, owner) {
        return CardState::NamesOwner;
    }
    CardState::Conflict(CardProblem::NamesSomeoneElse)
}

/// What the access rules beside the card are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AclState {
    /// There are none, so the card follows the pod's rules: private.
    Missing,
    /// Exactly the standard rules: the owner in full, everyone may read.
    Standard,
    /// Something else, left alone; the card may not be public.
    Custom,
}

/// Judges the answer to a signed `GET` of the card's ACL: 404 is
/// [`AclState::Missing`], the standard text byte for byte is
/// [`AclState::Standard`], anything else [`AclState::Custom`].
pub fn assess_acl(status: u16, body: &[u8], owner: &DidNostr) -> AclState {
    if status == 404 {
        AclState::Missing
    } else if body == profile_acl(owner).as_bytes() {
        AclState::Standard
    } else {
        AclState::Custom
    }
}

/// Returns the address anyone can read the member's card at, unsigned.
///
/// # Examples
///
/// ```
/// use stratum_node_core::DidNostr;
/// use stratum_web_core::public_card_url;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let key = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
/// let owner = DidNostr::from_hex(key)?;
/// assert_eq!(
///     public_card_url("https://stratum.example", &owner),
///     format!("https://stratum.example/pods/{key}/profile/card"),
/// );
/// # Ok(())
/// # }
/// ```
pub fn public_card_url(origin: &str, owner: &DidNostr) -> String {
    format!("{origin}{}", profile_card_path(owner))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner() -> DidNostr {
        DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")
            .expect("a valid key")
    }

    fn other() -> DidNostr {
        DidNostr::from_hex("c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5")
            .expect("a valid key")
    }

    #[test]
    fn a_custom_card_that_names_the_owner_is_kept() {
        let owner = owner();
        let custom = format!(
            "@prefix foaf: <http://xmlns.com/foaf/0.1/> .\n\
             @prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
             <#me> a foaf:Person ; foaf:name \"Ada\" ; owl:sameAs <{owner}> .\n"
        );
        assert_eq!(
            assess_card(
                200,
                Some("text/turtle; charset=utf-8"),
                custom.as_bytes(),
                &owner
            ),
            CardState::NamesOwner
        );
    }

    #[test]
    fn a_card_for_another_key_or_of_another_kind_is_a_conflict() {
        let owner = owner();
        let theirs = profile_card(&other());
        assert_eq!(
            assess_card(200, Some("text/turtle"), theirs.as_bytes(), &owner),
            CardState::Conflict(CardProblem::NamesSomeoneElse)
        );
        assert_eq!(
            assess_card(200, None, profile_card(&owner).as_bytes(), &owner),
            CardState::Conflict(CardProblem::NotTurtle)
        );
        let large = vec![b' '; PROFILE_MAX_BYTES + 1];
        assert_eq!(
            assess_card(200, Some("text/turtle"), &large, &owner),
            CardState::Conflict(CardProblem::TooLarge)
        );
    }

    #[test]
    fn the_acl_is_standard_only_byte_for_byte() {
        let owner = owner();
        let standard = profile_acl(&owner);
        assert_eq!(
            assess_acl(200, standard.as_bytes(), &owner),
            AclState::Standard
        );
        assert_eq!(
            assess_acl(200, format!("{standard}\n").as_bytes(), &owner),
            AclState::Custom
        );
        assert_eq!(assess_acl(404, b"", &owner), AclState::Missing);
    }
}
