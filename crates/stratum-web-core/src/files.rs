//! Rules for names, sizes, content types and previews.

use std::fmt;
use std::path::Path;

use stratum_node_core::{ParsePodPathError, PodPath};

/// The largest file the page uploads: 50 MiB.
///
/// The gate holds a whole upload in memory and refuses a signature older
/// than 60 seconds once the body is in, so a larger file belongs to the
/// command-line client.
pub const MAX_UPLOAD_BYTES: u64 = 50 * 1024 * 1024;

/// The largest file the page downloads into memory: 256 MiB.
pub const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;

/// The most text shown in a preview: 256 KiB. A longer file is cut there.
pub const MAX_PREVIEW_TEXT_BYTES: u64 = 256 * 1024;

/// The largest image shown in a preview: 20 MiB.
pub const MAX_PREVIEW_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

/// The size of each slice of a file hashed before upload: 2 MiB.
pub const HASH_CHUNK_BYTES: u64 = 2 * 1024 * 1024;

/// Why a name cannot be used for a file or folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameProblem {
    /// It is empty.
    Empty,
    /// It holds a character outside `A-Z a-z 0-9 - . _ ~`.
    Character,
    /// It is `.` or `..`.
    DotSegment,
    /// It begins with `.`, which the pod server hides and reserves.
    Hidden,
    /// It ends in `.acl` or `.meta`, which name access rules and metadata.
    Reserved,
}

impl fmt::Display for NameProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "Give a name.",
            Self::Character => {
                "Names may use only letters, digits, hyphen, full stop, underscore and tilde: no \
                 spaces."
            }
            Self::DotSegment => "A name cannot be . or ..",
            Self::Hidden => "A name cannot begin with a full stop.",
            Self::Reserved => {
                "Names ending in .acl or .meta are reserved for access rules and metadata."
            }
        })
    }
}

impl std::error::Error for NameProblem {}

/// Checks one path segment against the gate's rule and the page's own.
fn check_segment(name: &str) -> Result<(), NameProblem> {
    if name.is_empty() {
        return Err(NameProblem::Empty);
    }
    if name == "." || name == ".." {
        return Err(NameProblem::DotSegment);
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
    {
        return Err(NameProblem::Character);
    }
    if name.starts_with('.') {
        return Err(NameProblem::Hidden);
    }
    let reserved = Path::new(name).extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("acl") || extension.eq_ignore_ascii_case("meta")
    });
    if reserved {
        return Err(NameProblem::Reserved);
    }
    Ok(())
}

/// Maps a path error that the segment check should have caught.
fn from_path_error(err: ParsePodPathError) -> NameProblem {
    match err {
        ParsePodPathError::DotSegment => NameProblem::DotSegment,
        ParsePodPathError::EmptySegment => NameProblem::Empty,
        _ => NameProblem::Character,
    }
}

/// Returns the path a file named `name` is uploaded to in `container`.
///
/// # Errors
///
/// Returns the [`NameProblem`] with the name.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{DidNostr, PodPath};
/// use stratum_web_core::{upload_target, NameProblem};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let root = PodPath::pod_root(&owner);
/// assert!(upload_target(&root, "notes.txt")?.as_str().ends_with("/notes.txt"));
/// assert_eq!(upload_target(&root, "my notes.txt"), Err(NameProblem::Character));
/// assert_eq!(upload_target(&root, "rules.acl"), Err(NameProblem::Reserved));
/// # Ok(())
/// # }
/// ```
pub fn upload_target(container: &PodPath, name: &str) -> Result<PodPath, NameProblem> {
    check_segment(name)?;
    container.join(name).map_err(from_path_error)
}

/// Returns the container a folder named `name` would be in `container`.
///
/// # Errors
///
/// Returns the [`NameProblem`] with the name.
pub fn folder_target(container: &PodPath, name: &str) -> Result<PodPath, NameProblem> {
    check_segment(name)?;
    container.join(&format!("{name}/")).map_err(from_path_error)
}

/// Suggests an acceptable name for a file called `original` on the member's
/// device: every run of other characters becomes one hyphen.
///
/// The result is offered for editing, never used silently, and may still be
/// refused (an empty name, a reserved ending).
///
/// # Examples
///
/// ```
/// use stratum_web_core::suggest_name;
///
/// assert_eq!(suggest_name("Holiday photo (1).JPG"), "Holiday-photo-1-.JPG");
/// assert_eq!(suggest_name(".env"), "env");
/// assert_eq!(suggest_name("résumé.pdf"), "r-sum-.pdf");
/// ```
pub fn suggest_name(original: &str) -> String {
    let mut out = String::with_capacity(original.len());
    let mut gap = false;
    for c in original.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~') {
            if gap && !out.is_empty() {
                out.push('-');
            }
            gap = false;
            out.push(c);
        } else {
            gap = true;
        }
    }
    out.trim_start_matches('.').to_owned()
}

/// Returns the media type a file named `name` is stored with.
///
/// The table is the command-line client's, by extension, with GIF and WebP
/// added so that an uploaded image of those types can be previewed. The
/// browser's own guess is not used: it varies between browsers and devices.
///
/// # Examples
///
/// ```
/// use stratum_web_core::content_type_for;
///
/// assert_eq!(content_type_for("notes.TXT"), "text/plain");
/// assert_eq!(content_type_for("archive.tar.gz"), "application/octet-stream");
/// ```
pub fn content_type_for(name: &str) -> &'static str {
    let extension = name
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "ttl" => "text/turtle",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "html" | "htm" => "text/html",
        "json" => "application/json",
        "jsonld" => "application/ld+json",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// How a fetched resource may be shown in the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    /// As plain text in a text node, cut at [`MAX_PREVIEW_TEXT_BYTES`].
    Text,
    /// As an image, through a `blob:` URL retyped to this media type.
    Image(&'static str),
    /// Not at all: it is offered for download only.
    None,
}

/// Decides whether a resource may be previewed, from the media type the
/// node stored it with and its length.
///
/// The allow-list is closed: `text/plain`, `application/json` (as text) and
/// PNG, JPEG, GIF and WebP images within [`MAX_PREVIEW_IMAGE_BYTES`].
/// Everything else, including HTML, SVG, Turtle and PDF, is never rendered:
/// a member's pod can hold files written by an application or shared by
/// someone else, and none of them may become markup or script in this page.
///
/// # Examples
///
/// ```
/// use stratum_web_core::{preview_for, PreviewKind};
///
/// assert_eq!(preview_for(Some("text/plain; charset=utf-8"), 10), PreviewKind::Text);
/// assert_eq!(preview_for(Some("IMAGE/PNG"), 10), PreviewKind::Image("image/png"));
/// assert_eq!(preview_for(Some("image/svg+xml"), 10), PreviewKind::None);
/// assert_eq!(preview_for(Some("text/html"), 10), PreviewKind::None);
/// assert_eq!(preview_for(None, 10), PreviewKind::None);
/// ```
pub fn preview_for(content_type: Option<&str>, size: u64) -> PreviewKind {
    let essence = content_type
        .and_then(|value| value.split(';').next())
        .map(|value| value.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let image = match essence.as_str() {
        "text/plain" | "application/json" => return PreviewKind::Text,
        "image/png" => "image/png",
        "image/jpeg" => "image/jpeg",
        "image/gif" => "image/gif",
        "image/webp" => "image/webp",
        _ => return PreviewKind::None,
    };
    if size > MAX_PREVIEW_IMAGE_BYTES {
        return PreviewKind::None;
    }
    PreviewKind::Image(image)
}

/// Returns the byte ranges, each at most [`HASH_CHUNK_BYTES`] long, that
/// cover a file of `size` bytes in order.
///
/// # Examples
///
/// ```
/// use stratum_web_core::{chunk_ranges, HASH_CHUNK_BYTES};
///
/// let ranges: Vec<(u64, u64)> = chunk_ranges(HASH_CHUNK_BYTES + 5).collect();
/// assert_eq!(ranges, [(0, HASH_CHUNK_BYTES), (HASH_CHUNK_BYTES, HASH_CHUNK_BYTES + 5)]);
/// assert_eq!(chunk_ranges(0).count(), 0);
/// ```
pub fn chunk_ranges(size: u64) -> impl Iterator<Item = (u64, u64)> {
    (0..size.div_ceil(HASH_CHUNK_BYTES)).map(move |index| {
        let start = index * HASH_CHUNK_BYTES;
        (start, size.min(start + HASH_CHUNK_BYTES))
    })
}

#[cfg(test)]
mod tests {
    use stratum_node_core::DidNostr;

    use super::*;

    fn root() -> PodPath {
        let owner =
            DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")
                .expect("a valid key");
        PodPath::pod_root(&owner)
    }

    #[test]
    fn names_follow_the_gate_rule_and_the_reserved_endings() {
        let root = root();
        for (name, problem) in [
            ("", NameProblem::Empty),
            ("a b", NameProblem::Character),
            ("a/b", NameProblem::Character),
            ("a%20b", NameProblem::Character),
            ("é", NameProblem::Character),
            (".", NameProblem::DotSegment),
            ("..", NameProblem::DotSegment),
            (".hidden", NameProblem::Hidden),
            ("x.acl", NameProblem::Reserved),
            ("x.ACL", NameProblem::Reserved),
            ("x.meta", NameProblem::Reserved),
        ] {
            assert_eq!(upload_target(&root, name), Err(problem), "{name:?}");
            assert_eq!(folder_target(&root, name), Err(problem), "{name:?}");
        }
        let file = upload_target(&root, "a-b_c~d.txt").expect("valid");
        assert!(!file.is_container());
        let folder = folder_target(&root, "docs").expect("valid");
        assert!(folder.is_container());
        assert!(folder.as_str().ends_with("/docs/"));
    }

    #[test]
    fn a_suggested_name_is_within_the_character_rule() {
        for original in [
            "plain.txt",
            "two words.txt",
            "  padded  ",
            "tab\there",
            "日本語.png",
            "a/b\\c",
            "trailing space .txt",
            "...",
            "",
        ] {
            let suggested = suggest_name(original);
            assert!(
                suggested
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')),
                "{original:?} -> {suggested:?}"
            );
            assert!(!suggested.starts_with('.'), "{original:?} -> {suggested:?}");
        }
        assert_eq!(suggest_name("plain.txt"), "plain.txt");
        assert_eq!(suggest_name("two words.txt"), "two-words.txt");
        assert_eq!(suggest_name("  padded  "), "padded");
    }

    #[test]
    fn only_the_allow_list_previews() {
        for refused in [
            "text/html",
            "application/xhtml+xml",
            "image/svg+xml",
            "text/turtle",
            "application/pdf",
            "text/javascript",
            "application/octet-stream",
            "text/plainx",
            "",
        ] {
            assert_eq!(
                preview_for(Some(refused), 1),
                PreviewKind::None,
                "{refused}"
            );
        }
        assert_eq!(preview_for(Some("application/json"), 1), PreviewKind::Text);
        assert_eq!(
            preview_for(Some(" image/webp ;q=1"), 1),
            PreviewKind::Image("image/webp")
        );
    }

    #[test]
    fn an_oversized_image_is_download_only() {
        assert_eq!(
            preview_for(Some("image/png"), MAX_PREVIEW_IMAGE_BYTES),
            PreviewKind::Image("image/png")
        );
        assert_eq!(
            preview_for(Some("image/png"), MAX_PREVIEW_IMAGE_BYTES + 1),
            PreviewKind::None
        );
    }

    #[test]
    fn chunks_cover_the_file_exactly_once() {
        for size in [1, HASH_CHUNK_BYTES - 1, HASH_CHUNK_BYTES, MAX_UPLOAD_BYTES] {
            let ranges: Vec<(u64, u64)> = chunk_ranges(size).collect();
            assert_eq!(ranges.first().map(|r| r.0), Some(0), "{size}");
            assert_eq!(ranges.last().map(|r| r.1), Some(size), "{size}");
            for pair in ranges.windows(2) {
                assert_eq!(pair[0].1, pair[1].0, "{size}");
            }
            assert!(
                ranges
                    .iter()
                    .all(|(a, b)| b > a && b - a <= HASH_CHUNK_BYTES),
                "{size}"
            );
        }
    }

    #[test]
    fn content_types_match_the_extension_table() {
        assert_eq!(content_type_for("a.jpeg"), "image/jpeg");
        assert_eq!(content_type_for("a.webp"), "image/webp");
        assert_eq!(content_type_for("noextension"), "application/octet-stream");
        assert_eq!(content_type_for("a.svg"), "application/octet-stream");
    }
}
