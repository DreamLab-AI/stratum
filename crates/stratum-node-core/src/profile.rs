//! The public profile document: its fixed path, the exact matcher the gate
//! uses for the unsigned read, the document and ACL a client writes, and
//! the check `profile init` makes on an existing card.
//!
//! Every function here is pure. The gate matches the request target with
//! [`profile_owner`]; the client writes [`profile_card`] and [`profile_acl`]
//! with `text/turtle` to [`profile_card_path`] and beside it.

use crate::did::DidNostr;
use crate::pod_path::PodPath;

/// The profile document's path inside a pod, relative to the pod root:
/// `profile/card`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::PROFILE_CARD_RELATIVE;
///
/// assert_eq!(PROFILE_CARD_RELATIVE, "profile/card");
/// ```
pub const PROFILE_CARD_RELATIVE: &str = "profile/card";

/// The content type the profile document is written and served with.
///
/// # Examples
///
/// ```
/// use stratum_node_core::PROFILE_CONTENT_TYPE;
///
/// assert_eq!(PROFILE_CONTENT_TYPE, "text/turtle");
/// ```
pub const PROFILE_CONTENT_TYPE: &str = "text/turtle";

/// The largest profile document the gate serves unsigned: 64 KiB. A larger
/// one is answered 404.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{profile_card, DidNostr, PROFILE_MAX_BYTES};
///
/// # fn main() -> Result<(), stratum_node_core::ParseDidError> {
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// assert!(profile_card(&owner).len() < PROFILE_MAX_BYTES);
/// # Ok(())
/// # }
/// ```
pub const PROFILE_MAX_BYTES: usize = 65_536;

/// The bytes before the key in a profile path.
const PODS_PREFIX: &[u8] = b"/pods/";

/// The bytes after the key in a profile path.
const CARD_SUFFIX: &[u8] = b"/profile/card";

/// The length of a key in lowercase hex.
const KEY_HEX_LEN: usize = 64;

/// The OWL namespace, whose `sameAs` names the owner's identifier.
const OWL_NAMESPACE: &str = "http://www.w3.org/2002/07/owl#";

/// The full IRI of `owl:sameAs`.
const OWL_SAME_AS: &str = "http://www.w3.org/2002/07/owl#sameAs";

/// The scheme of every decentralised identifier, lowercase.
const DID_SCHEME: &str = "did:";

/// Returns the profile document's path for `owner`:
/// `/pods/<pk>/profile/card`.
///
/// # Panics
///
/// Does not panic: the path is built from a valid key and fixed segments,
/// so it always parses.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{profile_card_path, DidNostr};
///
/// # fn main() -> Result<(), stratum_node_core::ParseDidError> {
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let path = profile_card_path(&owner);
/// assert_eq!(path.as_str(), format!("/pods/{}/profile/card", owner.to_hex()));
/// assert_eq!(path.owner(), owner);
/// # Ok(())
/// # }
/// ```
pub fn profile_card_path(owner: &DidNostr) -> PodPath {
    PodPath::pod_root(owner)
        .join(PROFILE_CARD_RELATIVE)
        .expect("the profile path is a valid pod path")
}

/// Returns the owner of the profile document named by a request target,
/// or `None` when the target is anything but exactly
/// `/pods/<64 lower-case hex>/profile/card`.
///
/// The comparison is byte for byte on the target as received: nothing is
/// decoded or normalised. A query (even a bare `?`), a fragment, any `%`,
/// an empty segment, a dot segment, a trailing slash, a suffix such as
/// `.acl`, a different case, or a key that is not a valid public key all
/// fail. The pod server serves the card under several equivalent spellings,
/// so this exact match is what confines the unsigned read to one resource
/// per pod.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{profile_card_path, profile_owner, DidNostr};
///
/// # fn main() -> Result<(), stratum_node_core::ParseDidError> {
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let path = profile_card_path(&owner);
/// assert_eq!(profile_owner(path.as_str().as_bytes()), Some(owner));
///
/// let hex = owner.to_hex();
/// for refused in [
///     format!("/pods/{hex}/profile/card?"),
///     format!("/pods/{hex}/profile/./card"),
///     format!("/pods/{hex}/profile/%2e/card"),
///     format!("/pods/{hex}/profile/card.acl"),
///     format!("/pods/{}/profile/card", hex.to_uppercase()),
/// ] {
///     assert_eq!(profile_owner(refused.as_bytes()), None, "{refused}");
/// }
/// # Ok(())
/// # }
/// ```
pub fn profile_owner(target: &[u8]) -> Option<DidNostr> {
    let rest = target.strip_prefix(PODS_PREFIX)?;
    let key = rest.get(..KEY_HEX_LEN)?;
    if rest.get(KEY_HEX_LEN..)? != CARD_SUFFIX {
        return None;
    }
    if !key.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let key = std::str::from_utf8(key).ok()?;
    DidNostr::from_hex(key).ok()
}

/// Returns the profile document for `owner`, exactly as the client writes
/// it.
///
/// It is Turtle with one subject, `<#me>`, typed `foaf:Person`, and one
/// further statement, `owl:sameAs`, naming the owner's `did:nostr`
/// identifier. `owl:sameAs` is the back-link the pod server's own
/// `did:nostr` resolver looks for. The text ends with a newline.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{card_names_owner, profile_card, DidNostr};
///
/// # fn main() -> Result<(), stratum_node_core::ParseDidError> {
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let card = profile_card(&owner);
/// assert!(card.contains(&format!("owl:sameAs <{owner}>")));
/// assert!(card_names_owner(card.as_bytes(), &owner));
/// # Ok(())
/// # }
/// ```
pub fn profile_card(owner: &DidNostr) -> String {
    format!(
        "@prefix foaf: <http://xmlns.com/foaf/0.1/> .\n\
         @prefix owl: <{OWL_NAMESPACE}> .\n\
         \n\
         <#me> a foaf:Person ;\n    owl:sameAs <{owner}> .\n"
    )
}

/// Returns the ACL for the profile document of `owner`, exactly as the
/// client writes it beside the card.
///
/// It has exactly two rules, each naming the card by its root-relative
/// IRI: the owner with read, write and control, and everyone
/// (`foaf:Agent`) with read. There is no `acl:default`. The pod server
/// applies an ACL on one resource in place of the inherited one, and
/// refuses one that would remove the writer's control, so the owner rule
/// is required. The text ends with a newline.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{profile_acl, DidNostr};
///
/// # fn main() -> Result<(), stratum_node_core::ParseDidError> {
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let acl = profile_acl(&owner);
/// assert_eq!(acl.matches("a acl:Authorization").count(), 2);
/// assert!(acl.contains(&format!("acl:accessTo </pods/{}/profile/card>", owner.to_hex())));
/// assert!(!acl.contains("acl:default"));
/// # Ok(())
/// # }
/// ```
pub fn profile_acl(owner: &DidNostr) -> String {
    let card = profile_card_path(owner);
    let card = card.as_str();
    format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#> .\n\
         @prefix foaf: <http://xmlns.com/foaf/0.1/> .\n\
         \n\
         <#owner> a acl:Authorization ;\n    \
             acl:agent <{owner}> ;\n    \
             acl:accessTo <{card}> ;\n    \
             acl:mode acl:Read, acl:Write, acl:Control .\n\
         \n\
         <#public> a acl:Authorization ;\n    \
             acl:agentClass foaf:Agent ;\n    \
             acl:accessTo <{card}> ;\n    \
             acl:mode acl:Read .\n"
    )
}

/// Returns `true` when an existing profile card names `owner`, for
/// `profile init`'s decision to leave it alone.
///
/// The check is conservative: it may say `false` for a card a full Turtle
/// parser would accept, in which case `profile init` reports a conflict and
/// changes nothing without `--replace`. It never says `true` for a card
/// that does not state, about `<#me>`, `owl:sameAs <did:nostr:<owner>>`.
///
/// The card is read with a small tokenizer that understands Turtle's IRIs,
/// string literals (all four quotings, with escapes), comments,
/// punctuation and prefix directives. It returns `true` only when all of
/// these hold:
///
/// - the bytes are UTF-8 and tokenize completely (an unterminated IRI or
///   string is `false`);
/// - there is no `@base` or `BASE` directive, so `<#me>` means this
///   document;
/// - some statement has the subject `<#me>` and, in its own predicate list,
///   the predicate `owl:sameAs` (with `owl:` bound, at that point, to the
///   OWL namespace) or `<http://www.w3.org/2002/07/owl#sameAs>`, with the
///   object `<did:nostr:<owner hex>>`;
/// - that statement contains no blank-node or collection brackets;
/// - no IRI anywhere in the card, prefix declarations included, begins
///   with `did:` (in any case) other than the owner's exact one, so no
///   other identifier can be named directly or built from a prefix.
///
/// An identifier in a comment or a string literal does not count, nor does
/// one stated about another subject.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{card_names_owner, DidNostr};
///
/// # fn main() -> Result<(), stratum_node_core::ParseDidError> {
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let custom = format!(
///     "@prefix foaf: <http://xmlns.com/foaf/0.1/> .\n\
///      @prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
///      <#me> a foaf:Person ; foaf:name \"Ada\" ; owl:sameAs <{owner}> .\n"
/// );
/// assert!(card_names_owner(custom.as_bytes(), &owner));
///
/// let comment_only = format!("<#me> a <http://xmlns.com/foaf/0.1/Person> . # owl:sameAs <{owner}>\n");
/// assert!(!card_names_owner(comment_only.as_bytes(), &owner));
/// # Ok(())
/// # }
/// ```
pub fn card_names_owner(card: &[u8], owner: &DidNostr) -> bool {
    let Ok(text) = std::str::from_utf8(card) else {
        return false;
    };
    let Some(tokens) = tokenize(text) else {
        return false;
    };
    let owner_iri = owner.to_string();
    let foreign_did = tokens.iter().any(|token| match token {
        Token::Iri(iri) => {
            iri.get(..DID_SCHEME.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(DID_SCHEME))
                && *iri != owner_iri
        }
        _ => false,
    });
    if foreign_did {
        return false;
    }
    let mut owl: Option<&str> = None;
    for statement in tokens.split(|token| *token == Token::Dot) {
        let mut statement = statement;
        // A SPARQL-style `PREFIX` has no closing `.`, so it shares a slice
        // with the statement after it.
        while let [Token::Word(word), Token::Word(name), Token::Iri(iri), rest @ ..] = statement {
            if !word.eq_ignore_ascii_case("prefix") {
                break;
            }
            if *name == "owl:" {
                owl = Some(iri);
            }
            statement = rest;
        }
        match statement.first() {
            Some(Token::Word(word)) if is_directive(word, "base") => return false,
            Some(Token::Word(word)) if is_directive(word, "prefix") => {
                if let [_, Token::Word(name), Token::Iri(iri)] = statement {
                    if *name == "owl:" {
                        owl = Some(iri);
                    }
                } else {
                    return false;
                }
            }
            Some(Token::Iri("#me")) if states_same_as(&statement[1..], &owner_iri, owl) => {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// Returns `true` when `word` is the directive `name` in either Turtle
/// spelling: `@name` (case-sensitive) or the SPARQL-style `NAME`
/// (case-insensitive).
fn is_directive(word: &str, name: &str) -> bool {
    word.strip_prefix('@') == Some(name) || word.eq_ignore_ascii_case(name)
}

/// Returns `true` when a predicate-object list (the statement after its
/// subject) has `owl:sameAs` with the owner's IRI among its objects. `owl`
/// is the IRI the `owl:` prefix is bound to at this point, if any.
fn states_same_as(list: &[Token<'_>], owner_iri: &str, owl: Option<&str>) -> bool {
    if list.contains(&Token::Bracket) {
        return false;
    }
    let owl_bound = owl == Some(OWL_NAMESPACE);
    list.split(|token| *token == Token::Semicolon).any(|pair| {
        let Some((predicate, objects)) = pair.split_first() else {
            return false;
        };
        let is_same_as = match predicate {
            Token::Iri(iri) => *iri == OWL_SAME_AS,
            Token::Word(word) => owl_bound && *word == "owl:sameAs",
            _ => false,
        };
        is_same_as
            && objects
                .split(|token| *token == Token::Comma)
                .any(|object| matches!(object, [Token::Iri(iri)] if *iri == owner_iri))
    })
}

/// One token of the subset of Turtle [`card_names_owner`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    /// The text between `<` and `>`.
    Iri(&'a str),
    /// A string literal, whatever its content.
    Literal,
    /// Any other run of characters: a prefixed name, a keyword, a number,
    /// `a`, a language tag or a datatype marker.
    Word(&'a str),
    /// `.` ending a statement.
    Dot,
    /// `;` between predicates.
    Semicolon,
    /// `,` between objects.
    Comma,
    /// `[`, `]`, `(` or `)`.
    Bracket,
}

/// Splits `text` into tokens; `None` when an IRI or string literal is not
/// terminated, or an IRI holds a character Turtle forbids there.
fn tokenize(text: &str) -> Option<Vec<Token<'_>>> {
    let mut tokens = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
        let Some(first) = rest.chars().next() else {
            return Some(tokens);
        };
        match first {
            '#' => {
                rest = rest.find('\n').map_or("", |end| &rest[end..]);
            }
            '<' => {
                let end = rest.find('>')?;
                let iri = &rest[1..end];
                if iri
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control() || "<\"{}|^`".contains(c))
                {
                    return None;
                }
                tokens.push(Token::Iri(iri));
                rest = &rest[end + 1..];
            }
            '"' | '\'' => {
                rest = skip_literal(rest, first)?;
                tokens.push(Token::Literal);
            }
            '.' => {
                tokens.push(Token::Dot);
                rest = &rest[1..];
            }
            ';' => {
                tokens.push(Token::Semicolon);
                rest = &rest[1..];
            }
            ',' => {
                tokens.push(Token::Comma);
                rest = &rest[1..];
            }
            '[' | ']' | '(' | ')' => {
                tokens.push(Token::Bracket);
                rest = &rest[1..];
            }
            _ => {
                let end = rest
                    .find(|c: char| c.is_ascii_whitespace() || "<\"'#;,[]()".contains(c))
                    .unwrap_or(rest.len());
                let word = &rest[..end];
                // A statement's final `.` may touch the word before it.
                let trimmed = word.trim_end_matches('.');
                if !trimmed.is_empty() {
                    tokens.push(Token::Word(trimmed));
                }
                for _ in trimmed.len()..word.len() {
                    tokens.push(Token::Dot);
                }
                rest = &rest[end..];
            }
        }
    }
}

/// Skips the string literal at the start of `text`, which begins with
/// `quote`, and returns what follows it; `None` when it is not terminated.
fn skip_literal(text: &str, quote: char) -> Option<&str> {
    let triple: String = std::iter::repeat_n(quote, 3).collect();
    let (body, close) = if text.starts_with(&triple) {
        (&text[3..], triple.as_str())
    } else {
        (&text[1..], &text[..1])
    };
    let mut chars = body.char_indices();
    while let Some((at, c)) = chars.next() {
        if c == '\\' {
            chars.next()?;
            continue;
        }
        if close.len() == 1 && c == '\n' {
            return None;
        }
        if body[at..].starts_with(close) {
            return Some(&body[at + close.len()..]);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{tokenize, Token};

    #[test]
    fn tokenizer_reads_the_subset() {
        let tokens = tokenize("<#me> a ex:P ; ex:n \"a;b.\" , '''x\n.''' . # c <x>\nex:z.")
            .expect("tokenizes");
        assert_eq!(
            tokens,
            [
                Token::Iri("#me"),
                Token::Word("a"),
                Token::Word("ex:P"),
                Token::Semicolon,
                Token::Word("ex:n"),
                Token::Literal,
                Token::Comma,
                Token::Literal,
                Token::Dot,
                Token::Word("ex:z"),
                Token::Dot,
            ],
            "tokens"
        );
    }

    #[test]
    fn tokenizer_refuses_unterminated_input() {
        for text in [
            "<#me",
            "\"open",
            "'''open",
            "\"line\nbreak\"",
            "<a b>",
            "\"esc\\",
        ] {
            assert_eq!(tokenize(text), None, "{text:?}");
        }
    }
}
