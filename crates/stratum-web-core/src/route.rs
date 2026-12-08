//! Screens named by the URL fragment.

/// The screen a URL fragment names.
///
/// The page is one document; everything after `#` picks the screen and is
/// never sent to the server. That is why the invitation travels in the
/// fragment: it is in no request line and no server log.
///
/// # Examples
///
/// ```
/// use stratum_web_core::Route;
///
/// assert_eq!(Route::parse("#/pod/docs/"), Route::Pod("docs/".to_owned()));
/// assert_eq!(Route::parse(""), Route::Pod(String::new()));
/// assert_eq!(Route::parse("#/join/00112233445566778899aabbccddeeff").fragment(),
///     "#/join/00112233445566778899aabbccddeeff");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// A container of the member's pod, relative to the pod root: empty for
    /// the root, otherwise segments each followed by `/`.
    Pod(String),
    /// The public profile card.
    Profile,
    /// Installations and the catalogue.
    Apps,
    /// Joining, with the invitation text the fragment carried, if any.
    Join(Option<String>),
}

impl Route {
    /// Reads a fragment, with or without its leading `#`.
    ///
    /// Anything that is not a known screen, and any pod path outside the
    /// gate's character rule, is the pod root: a fragment is typed or linked
    /// by anyone, so it never selects more than a screen.
    pub fn parse(fragment: &str) -> Self {
        let text = fragment.strip_prefix('#').unwrap_or(fragment);
        let text = text.strip_prefix('/').unwrap_or(text);
        let (head, rest) = text.split_once('/').unwrap_or((text, ""));
        match head {
            "profile" if rest.is_empty() => Self::Profile,
            "apps" if rest.is_empty() => Self::Apps,
            "join" => Self::Join((!rest.is_empty()).then(|| rest.to_owned())),
            "pod" => Self::Pod(container(rest).unwrap_or_default()),
            _ => Self::Pod(String::new()),
        }
    }

    /// Writes the fragment for this screen, with its leading `#`.
    pub fn fragment(&self) -> String {
        match self {
            Self::Pod(path) => format!("#/pod/{path}"),
            Self::Profile => "#/profile".to_owned(),
            Self::Apps => "#/apps".to_owned(),
            Self::Join(Some(token)) => format!("#/join/{token}"),
            Self::Join(None) => "#/join".to_owned(),
        }
    }
}

/// Normalises a relative container path, or `None` when a segment is empty,
/// a dot segment or holds a byte outside the gate's rule.
fn container(text: &str) -> Option<String> {
    let body = text.strip_suffix('/').unwrap_or(text);
    if body.is_empty() {
        return Some(String::new());
    }
    let valid = body.split('/').all(|segment| {
        !segment.is_empty()
            && segment != "."
            && segment != ".."
            && segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
    });
    valid.then(|| format!("{body}/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_screens_round_trip() {
        for route in [
            Route::Pod(String::new()),
            Route::Pod("a/b/".to_owned()),
            Route::Profile,
            Route::Apps,
            Route::Join(None),
            Route::Join(Some("abc".to_owned())),
        ] {
            assert_eq!(Route::parse(&route.fragment()), route, "{route:?}");
        }
    }

    #[test]
    fn a_container_gets_its_trailing_slash() {
        assert_eq!(Route::parse("#/pod/docs"), Route::Pod("docs/".to_owned()));
        assert_eq!(Route::parse("#/pod/"), Route::Pod(String::new()));
        assert_eq!(Route::parse("#/pod"), Route::Pod(String::new()));
    }

    #[test]
    fn a_hostile_fragment_selects_only_the_root() {
        for fragment in [
            "#/pod/../other/",
            "#/pod/a//b/",
            "#/pod/a%2fb/",
            "#/pod/a b/",
            "#/pod/./",
            "#/nowhere",
            "#/profile/extra",
            "#javascript:alert(1)",
        ] {
            assert_eq!(
                Route::parse(fragment),
                Route::Pod(String::new()),
                "{fragment}"
            );
        }
    }
}
