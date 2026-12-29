//! Whether an SVG file can be passed on to a reader.
//!
//! A page shows a picture through `<img>`, where a browser runs no script.
//! The same file opened by itself is a document, and there a script does
//! run. So a drawing is copied only when every element and every attribute
//! in it is on a list of those that draw, and every style and attribute
//! value uses only functions that load nothing; anything else, and anything
//! that is not well formed, is held back with the reason.

use std::collections::BTreeSet;

use quick_xml::{
    events::{BytesStart, Event},
    reader::Reader,
    XmlVersion,
};

/// Elements that draw or describe, and the few of HTML that diagram tools
/// write into labels. No element that links, embeds, animates or scripts.
const ELEMENTS: &[&str] = &[
    "svg",
    "g",
    "defs",
    "symbol",
    "use",
    "title",
    "desc",
    "metadata",
    "style",
    "path",
    "rect",
    "circle",
    "ellipse",
    "line",
    "polyline",
    "polygon",
    "text",
    "tspan",
    "textPath",
    "marker",
    "clipPath",
    "mask",
    "pattern",
    "linearGradient",
    "radialGradient",
    "stop",
    "filter",
    "feBlend",
    "feColorMatrix",
    "feComponentTransfer",
    "feComposite",
    "feDropShadow",
    "feFlood",
    "feFuncA",
    "feFuncB",
    "feFuncG",
    "feFuncR",
    "feGaussianBlur",
    "feMerge",
    "feMergeNode",
    "feOffset",
    "foreignObject",
    "div",
    "span",
    "p",
    "br",
    "b",
    "i",
    "strong",
    "em",
    "code",
];

/// The functions of CSS and of SVG attributes that load nothing. `url` is
/// not among them: it is accepted in one form, `url(#id)`.
const FUNCTIONS: &[&str] = &[
    "rgb",
    "rgba",
    "hsl",
    "hsla",
    "hwb",
    "lab",
    "lch",
    "oklab",
    "oklch",
    "color",
    "color-mix",
    "calc",
    "min",
    "max",
    "clamp",
    "var",
    "translate",
    "translatex",
    "translatey",
    "scale",
    "scalex",
    "scaley",
    "rotate",
    "skewx",
    "skewy",
    "matrix",
    "cubic-bezier",
    "steps",
    "blur",
    "brightness",
    "contrast",
    "drop-shadow",
    "grayscale",
    "hue-rotate",
    "invert",
    "opacity",
    "saturate",
    "sepia",
    "linear-gradient",
    "radial-gradient",
    "not",
    "is",
    "where",
    "nth-child",
    "nth-of-type",
];

/// The largest drawing read, in bytes, and the most attributes of one
/// element.
pub const SVG_BYTES: usize = 4 << 20;
const ATTRIBUTES: usize = 256;

/// The size a drawing asks for, in whole pixels, when it states one.
pub type Size = Option<(u32, u32)>;

const MALFORMED: &str = "it is not well-formed XML";
const LOADS: &str = "its style could load another file";

/// What is gathered over the whole file.
#[derive(Default)]
struct Seen {
    root: bool,
    doctype: bool,
    /// The text of every style element, one after another. It is judged
    /// whole at the end, so that no comment, section or element inside it
    /// can hide a word by standing in its middle.
    styles: String,
    declared: BTreeSet<String>,
    used: BTreeSet<String>,
}

/// Read a drawing. The error is why it is held back.
pub fn inspect(text: &str) -> Result<Size, String> {
    let malformed = || MALFORMED.to_owned();
    if text.len() > SVG_BYTES {
        return Err(format!("it is larger than {SVG_BYTES} bytes"));
    }
    if !text.chars().all(allowed) {
        return Err(malformed());
    }
    let mut reader = Reader::from_str(text);
    reader.config_mut().enable_all_checks(true);
    let mut size = None;
    // The open elements, and whether each is a style element.
    let mut open: Vec<bool> = Vec::new();
    let mut seen = Seen::default();
    let mut first = true;
    loop {
        let event = reader.read_event().map_err(|_| malformed())?;
        let in_style = open.last().copied().unwrap_or(false);
        match event {
            Event::Start(_) | Event::Empty(_) if in_style => {
                return Err("its style sheet holds an element".to_owned())
            }
            Event::Start(tag) => {
                size = element(&tag, open.is_empty(), &mut seen)?.or(size);
                open.push(tag.local_name().as_ref() == "style");
            }
            Event::Empty(tag) => {
                size = element(&tag, open.is_empty(), &mut seen)?.or(size);
            }
            Event::End(_) => {
                open.pop();
            }
            Event::Text(text) if open.is_empty() => {
                if !text.trim().is_empty() {
                    return Err(malformed());
                }
            }
            Event::CData(_) | Event::GeneralRef(_) if open.is_empty() => return Err(malformed()),
            Event::Text(text) if in_style => seen.styles.push_str(&text),
            Event::CData(text) if in_style => seen.styles.push_str(&text),
            Event::GeneralRef(name) => {
                let c = reference(&name).ok_or_else(malformed)?;
                if in_style {
                    seen.styles.push(c);
                }
            }
            Event::DocType(text) => {
                if seen.root || seen.doctype {
                    return Err(malformed());
                }
                if text.contains('[') {
                    return Err("it declares entities".to_owned());
                }
                seen.doctype = true;
            }
            Event::PI(_) => return Err("it holds a processing instruction".to_owned()),
            Event::Decl(decl) => {
                if !first || !decl.version().is_ok_and(|v| v.as_ref() == "1.0") {
                    return Err(malformed());
                }
                if let Some(encoding) = decl.encoding() {
                    let utf8 = encoding.is_ok_and(|e| e.eq_ignore_ascii_case("utf-8"));
                    if !utf8 {
                        return Err("it declares an encoding other than UTF-8".to_owned());
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        first = false;
    }
    if !open.is_empty() || !seen.used.is_subset(&seen.declared) {
        return Err(malformed());
    }
    if !seen.root {
        return Err("its first element is not svg".to_owned());
    }
    if !harmless(&seen.styles) {
        return Err(LOADS.to_owned());
    }
    Ok(size)
}

/// A character that XML 1.0 allows in a file.
fn allowed(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r') || (c >= ' ' && c != '\u{fffe}' && c != '\u{ffff}')
}

/// The character that `&name;` stands for, where no entity is declared.
fn reference(name: &str) -> Option<char> {
    let number = match name {
        "amp" => return Some('&'),
        "lt" => return Some('<'),
        "gt" => return Some('>'),
        "quot" => return Some('"'),
        "apos" => return Some('\''),
        _ => name.strip_prefix('#')?,
    };
    let (digits, base) = match number.strip_prefix('x') {
        Some(hex) => (hex, 16),
        None => (number, 10),
    };
    if !digits.chars().all(|c| c.is_digit(base)) {
        return None;
    }
    char::from_u32(u32::from_str_radix(digits, base).ok()?).filter(|c| allowed(*c))
}

fn element(tag: &BytesStart, root: bool, seen: &mut Seen) -> Result<Size, String> {
    let malformed = || MALFORMED.to_owned();
    let name = tag.name();
    let name: &str = name.as_ref();
    if !ELEMENTS.contains(&name) {
        return Err(format!(
            "it holds the element {}",
            crate::report::escape_short(name, 40)
        ));
    }
    if root {
        if seen.root || name != "svg" {
            return Err("its first element is not svg".to_owned());
        }
        seen.root = true;
    }
    let (mut width, mut height, mut view) = (None, None, None);
    for (i, attribute) in tag.attributes().enumerate() {
        if i == ATTRIBUTES {
            return Err(format!("an element has more than {ATTRIBUTES} attributes"));
        }
        let attribute = attribute.map_err(|_| malformed())?;
        let whole: &str = attribute.key.as_ref();
        let named = whole.starts_with(|c: char| c.is_alphabetic() || c == '_')
            && whole
                .chars()
                .all(|c| c.is_alphanumeric() || "_-.:\u{b7}".contains(c));
        if !named || attribute.value.contains('<') {
            return Err(malformed());
        }
        let (prefix, key) = whole.split_once(':').unwrap_or(("", whole));
        let value = attribute
            .normalized_value(XmlVersion::Explicit1_0)
            .map_err(|_| "an attribute holds an unknown entity".to_owned())?;
        match prefix {
            "" | "xml" => {}
            "xmlns" => {
                seen.declared.insert(key.to_owned());
            }
            prefix => {
                seen.used.insert(prefix.to_owned());
            }
        }
        let low = key.to_ascii_lowercase();
        // `xml:base` would give `#id` another file to be found in.
        if low.starts_with("on") || low == "base" {
            return Err(format!(
                "it holds the attribute {}",
                crate::report::escape_short(whole, 40)
            ));
        }
        if matches!(low.as_str(), "href" | "src") && !value.starts_with('#') {
            return Err("it refers to another file or address".to_owned());
        }
        // Which attributes a browser reads as CSS has changed and will
        // again, so each is judged.
        if !harmless(&value) {
            return Err(LOADS.to_owned());
        }
        match key {
            "width" => width = pixels(&value),
            "height" => height = pixels(&value),
            "viewBox" => {
                let parts: Vec<&str> = value.split([' ', ',']).filter(|p| !p.is_empty()).collect();
                if let [_, _, w, h] = parts[..] {
                    view = pixels(w).zip(pixels(h));
                }
            }
            _ => {}
        }
    }
    Ok(if root {
        width.zip(height).or(view)
    } else {
        None
    })
}

fn pixels(text: &str) -> Option<u32> {
    let n: f64 = text.trim().trim_end_matches("px").parse().ok()?;
    // Within the range checked, so the conversion loses only the fraction.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    (1.0..=100_000.0).contains(&n).then(|| n.round() as u32)
}

/// Whether a style sheet, or the value of an attribute, can only draw. It
/// is searched without reading its grammar, comments and strings included,
/// so it is refused too often and not too seldom: a backslash, which can
/// spell any name another way; an at-rule but `@media` and `@keyframes`;
/// and a word before a bracket that is not on the list of functions.
fn harmless(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    let word = |c: char| c.is_alphanumeric() || c == '-' || c == '_' || !c.is_ascii();
    if low.contains('\\') {
        return false;
    }
    let rules = low.split('@').skip(1).all(|rest| {
        let name = rest.split(|c| !word(c)).next().unwrap_or("");
        matches!(name, "media" | "keyframes")
    });
    let mut pieces = low.split('(').peekable();
    let mut functions = true;
    while let Some(before) = pieces.next() {
        let Some(after) = pieces.peek() else {
            break;
        };
        let name = before.rsplit(|c| !word(c)).next().unwrap_or("");
        functions &= match name {
            // A bracket that groups, as in `@media (min-width: 1px)`.
            "" => true,
            "url" => own(after),
            // `@media(` with no blank is an at-rule and not a function.
            "media" => before.ends_with("@media"),
            name => FUNCTIONS.contains(&name),
        };
    }
    rules && functions
}

/// Whether what follows `url(` is `#id)`, in quotes or not.
fn own(after: &str) -> bool {
    let Some((inside, _)) = after.split_once(')') else {
        return false;
    };
    let inside = inside.trim();
    let bare = ['"', '\'']
        .iter()
        .find_map(|q| inside.strip_prefix(*q)?.strip_suffix(*q))
        .unwrap_or(inside);
    bare.strip_prefix('#').is_some_and(|id| {
        !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_alphanumeric() || "_-.:".contains(c))
    })
}

#[cfg(test)]
mod tests {
    use super::inspect;

    fn wrap(inner: &str) -> String {
        format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 120.4 60\">{inner}</svg>")
    }

    #[test]
    fn a_drawing_passes_with_its_size() {
        let text = wrap("<style>.a{fill:url(#g)}</style><g id=\"a\"><text class=\"a\">A &amp; b</text></g><use href=\"#a\"/><foreignObject><div xmlns=\"http://www.w3.org/1999/xhtml\">x<br/></div></foreignObject>");
        assert_eq!(inspect(&text), Ok(Some((120, 60))));
        let doctype = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\">\n{text}");
        assert!(inspect(&doctype).is_ok());
    }

    #[test]
    fn styles_that_only_draw_pass() {
        for inner in [
            "<style>@keyframes d{from{stroke-dashoffset:0}} .a > .b:not(.c){color:rgba(1,2,3,0.5)}</style>",
            "<style>.a &gt; .b{fill:url( \"#a-1\" )}<!-- x --></style>",
            "<style>@media(prefers-reduced-motion:reduce){.a{fill:none}}</style>",
            "<g transform=\"translate(1, 2) rotate(3)\" marker-end=\"url(#a_b-c)\"/>",
            "<g style=\"width:calc(1px + (2px * 3));color:var(--x)\"/>",
            "<text>a &#233; &lt;b&gt; (c) f(x)</text>",
            "<g xmlns:o=\"urn:x\" o:label=\"x\" xml:space=\"preserve\"/>",
        ] {
            assert!(inspect(&wrap(inner)).is_ok(), "{inner}: {:?}", inspect(&wrap(inner)));
        }
    }

    #[test]
    fn what_could_act_or_load_is_held_back() {
        for inner in [
            "<script>alert(1)</script>",
            "<x:script xmlns:x=\"http://www.w3.org/2000/svg\">alert(1)</x:script>",
            "<SCRIPT/>",
            "<g onload=\"alert(1)\"/>",
            "<g ONclick=\"alert(1)\"/>",
            "<a href=\"javascript:alert(1)\"><text>x</text></a>",
            "<use href=\"other.svg#a\"/>",
            "<use xmlns:l=\"http://www.w3.org/1999/xlink\" l:href=\"&#106;avascript:x\"/>",
            "<image href=\"https://example.org/x.png\"/>",
            "<animate attributeName=\"href\" to=\"javascript:x\"/>",
            "<foreignObject><iframe xmlns=\"http://www.w3.org/1999/xhtml\"/></foreignObject>",
            "<style>@import 'https://example.org/x.css';</style>",
            "<style>.a{fill:url(https://example.org/x)}</style>",
            "<style>.a{fill:\\75rl(https://example.org/x)}</style>",
            "<style><![CDATA[.a{fill:url('//example.org/x')}]]></style>",
            "<style>.a{fill:&#117;rl(//example.org)}</style>",
            "<g style=\"background:url( &quot;https://example.org/x&quot; )\"/>",
            "<g fill=\"url(https://example.org/x)\"/>",
            "<?xml-stylesheet href=\"x.css\"?>",
            "<style>.a{fill:ur<!-- -->l(https://example.org/x)}</style>",
            "<style>@imp<!-- -->ort \"https://example.org/x.css\";</style>",
            "<style>.a{fill:ur<![CDATA[l(https://example.org/x)}]]></style>",
            "<style>.a{fill:ur<g/>l(https://example.org/x)}</style>",
            "<style>.a{fill:ur</style><style>l(https://example.org/x)}</style>",
            "<style>.a{fill:url(#a)}<g/></style>",
            "<style>.a{fill:&#92;75rl(https://example.org/x)}</style>",
            "<style>.a{fill:image-set('https://example.org/x' 1x)}</style>",
            "<style>.a{fill:src('https://example.org/x')}</style>",
            "<style>@font-face{font-family:x}</style>",
            "<g filter=\"\\75rl(https://example.org/x)\"/>",
            "<g mask=\"image-set('https://example.org/x' 1x)\"/>",
            "<g cursor=\"image-set('https://example.org/x' 1x), auto\"/>",
            "<g mask=\"src('https://example.org/x')\"/>",
            "<g mask=\"-webkit-image-set('https://example.org/x' 1x)\"/>",
            "<g fill=\"url(#a) url(//example.org/x)\"/>",
            "<g fill=\"url(#a\"/>",
            "<style>.a{fill:media(x)}</style>",
            "<style>.a{fill:url<!-- -->(https://example.org/x)}</style>",
            "<style>.a{fill:ur\\6c (https://example.org/x)}</style>",
            "<g fill=\"ur\\6c (https://example.org/x)\"/>",
            "<g xml:base=\"https://example.org/\"/>",
            "<g class=\"a<b\"/>",
            "<text>&unknown;</text>",
            "<text>&#0;</text>",
            "<text>a & b</text>",
            "<text>a\u{1}</text>",
            "<g o:x=\"1\"/>",
            "<g>",
            "</svg><svg>",
            "<g a=\"1\" a=\"2\"/>",
        ] {
            assert!(inspect(&wrap(inner)).is_err(), "{inner}");
        }
        for text in [
            "",
            "not xml",
            "<html/>",
            "<!DOCTYPE svg [<!ENTITY a \"b\">]><svg/>",
            "<?xml version=\"1.0\" encoding=\"UTF-7\"?><svg/>",
            "<?xml version=\"1.0\"?><?xml version=\"1.0\"?><svg/>",
            "<svg><?xml version=\"1.0\"?></svg>",
            "<svg/>text",
            "<svg/><!DOCTYPE svg>",
        ] {
            assert!(inspect(text).is_err(), "{text}");
        }
    }
}
