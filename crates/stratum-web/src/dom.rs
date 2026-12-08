//! Building the page: elements, text and attributes only.
//!
//! Nothing here parses markup. Every element comes from `createElement`,
//! every piece of text is a text node set through `textContent`, and the
//! only attributes written are `class`, `id`, `type`, `value`, `href` (a
//! fragment this crate built), `src` (a `blob:` URL this crate created),
//! `max`, `download`, the ARIA ones and the `data-` indices the event
//! listeners read. No `style` attribute and no event-handler attribute is
//! ever set, so the page runs under a policy that forbids both.

use std::cell::RefCell;

use stratum_web_core::{Field, Msg, Route};
use web_sys::{Document, Element};

/// The attribute holding an index into the table of click messages.
pub(crate) const ACTION: &str = "data-a";

/// The attribute holding the field a text input edits.
pub(crate) const FIELD: &str = "data-f";

/// The attribute holding the index of the message Enter sends in an input.
pub(crate) const ENTER: &str = "data-enter";

/// The attribute marking the file input.
pub(crate) const FILE: &str = "data-file";

/// The attribute holding a stable name, used to give focus back after the
/// page is drawn again.
pub(crate) const KEY: &str = "data-k";

/// Returns the code of a field, written into [`FIELD`].
pub(crate) fn field_code(field: Field) -> &'static str {
    match field {
        Field::Invitation => "invitation",
        Field::FolderName => "folder",
        Field::UploadName => "upload",
        Field::Period => "period",
    }
}

/// Reads a field's code back.
pub(crate) fn field_from_code(code: &str) -> Option<Field> {
    [
        Field::Invitation,
        Field::FolderName,
        Field::UploadName,
        Field::Period,
    ]
    .into_iter()
    .find(|field| field_code(*field) == code)
}

/// Builds elements and collects the message each control sends.
///
/// A control carries only an index. The click listener on the page's root
/// looks the index up in [`Ui::into_actions`], so no closure is made per
/// element and none outlives a redraw.
pub(crate) struct Ui {
    document: Document,
    actions: RefCell<Vec<Msg>>,
}

impl Ui {
    pub(crate) fn new(document: Document) -> Self {
        Self {
            document,
            actions: RefCell::new(Vec::new()),
        }
    }

    /// Returns the messages, indexed as the controls name them.
    pub(crate) fn into_actions(self) -> Vec<Msg> {
        self.actions.into_inner()
    }

    fn register(&self, msg: Msg) -> String {
        let mut actions = self.actions.borrow_mut();
        actions.push(msg);
        (actions.len() - 1).to_string()
    }

    /// Creates an element with a class (empty for none).
    ///
    /// # Panics
    ///
    /// Panics only if the browser refuses a tag name written in this
    /// crate's source, which no browser does.
    pub(crate) fn el(&self, tag: &str, class: &str) -> Element {
        let element = self
            .document
            .create_element(tag)
            .expect("a tag name from this crate's source is valid");
        if !class.is_empty() {
            attr(&element, "class", class);
        }
        element
    }

    /// Creates an element holding only text.
    pub(crate) fn text(&self, tag: &str, class: &str, text: &str) -> Element {
        let element = self.el(tag, class);
        element.set_text_content(Some(text));
        element
    }

    /// Creates an element holding the given children.
    pub(crate) fn group(&self, tag: &str, class: &str, children: &[Element]) -> Element {
        let element = self.el(tag, class);
        for child in children {
            append(&element, child);
        }
        element
    }

    /// Creates a button that sends `msg`. `key` names it for focus.
    pub(crate) fn button(&self, label: &str, class: &str, key: &str, msg: Msg) -> Element {
        let button = self.text("button", class, label);
        attr(&button, "type", "button");
        attr(&button, ACTION, &self.register(msg));
        attr(&button, KEY, key);
        button
    }

    /// Creates a link to a screen. The address is a fragment built from the
    /// route, never text from the node.
    pub(crate) fn link(&self, label: &str, class: &str, route: &Route) -> Element {
        let link = self.text("a", class, label);
        attr(&link, "href", &route.fragment());
        link
    }

    /// Creates a labelled text input for `field`. Enter sends `enter`.
    pub(crate) fn input(
        &self,
        label: &str,
        field: Field,
        value: &str,
        enter: Option<Msg>,
    ) -> Element {
        let code = field_code(field);
        let id = format!("field-{code}");
        let caption = self.text("label", "", label);
        attr(&caption, "for", &id);
        let input = self.el("input", "");
        attr(&input, "type", "text");
        attr(&input, "id", &id);
        attr(&input, "value", value);
        attr(&input, "autocomplete", "off");
        attr(&input, "autocapitalize", "none");
        attr(&input, "spellcheck", "false");
        attr(&input, FIELD, code);
        attr(&input, KEY, &id);
        if let Some(msg) = enter {
            attr(&input, ENTER, &self.register(msg));
        }
        self.group("div", "field", &[caption, input])
    }

    /// Creates a line of selectable text with a button that copies it.
    pub(crate) fn copyable(&self, text: &str, key: &str) -> Element {
        let code = self.text("code", "", text);
        let copy = self.button("Copy", "quiet", key, Msg::Copy(text.to_owned()));
        self.group("div", "copyable", &[code, copy])
    }
}

/// Sets an attribute.
///
/// # Panics
///
/// Panics only if the browser refuses an attribute name written in this
/// crate's source, which no browser does.
pub(crate) fn attr(element: &Element, name: &str, value: &str) {
    element
        .set_attribute(name, value)
        .expect("an attribute name from this crate's source is valid");
}

/// Appends a child.
///
/// # Panics
///
/// Panics only if the browser refuses to append a new element to a new
/// element, which cannot form a cycle.
pub(crate) fn append(parent: &Element, child: &Element) {
    parent
        .append_child(child)
        .expect("a newly made element can be appended");
}
