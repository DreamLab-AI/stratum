//! Drawing the state: one function per screen.

use stratum_node_core::{CatalogueEntry, DidNostr, InstallationView, JobView, PodPath};
use stratum_web_core::{
    attach_command, bytes, installation_schedule, short_key, utc, AclState, BannerKind, CardState,
    Entry, EntryKind, Field, InstallationDetail, JoinStage, KeyRefusal, Load, Model, Msg, Preview,
    Route, Session, UploadStage, MAX_UPLOAD_BYTES,
};
use web_sys::Element;

use crate::dom::{append, attr, Ui};

/// The id of the line under the upload's name saying why it cannot be used.
pub(crate) const UPLOAD_PROBLEM_ID: &str = "upload-problem";

/// The id of the button that starts the upload.
pub(crate) const UPLOAD_GO_ID: &str = "upload-go";

/// Draws the whole page for `model`. `image_url` is the `blob:` address of
/// the image being previewed, when there is one. `picker` is the one file
/// input, which is placed in the upload card and outlives every redraw.
pub(crate) fn page(
    ui: &Ui,
    model: &Model,
    image_url: Option<&str>,
    picker: &Element,
) -> Vec<Element> {
    let mut parts = Vec::new();
    if let Some(key) = model.session.member() {
        parts.push(navigation(ui, model, key));
    }
    if let Some(banner) = &model.banner {
        let (class, role) = match banner.kind {
            BannerKind::Info => ("banner info", "status"),
            BannerKind::Error => ("banner error", "alert"),
        };
        let line = ui.group(
            "div",
            class,
            &[
                ui.text("p", "", &banner.text),
                ui.button("Dismiss", "quiet", "banner-dismiss", Msg::DismissBanner),
            ],
        );
        attr(&line, "role", role);
        parts.push(line);
    }
    let screen = match (&model.route, model.session.member()) {
        (Route::Join(_), _) => join(ui, model),
        (_, None) => doorway(ui, model),
        (Route::Pod(path), Some(key)) => pod(ui, model, key, path, image_url, picker),
        (Route::Profile, Some(key)) => profile(ui, model, key),
        (Route::Apps, Some(_)) => apps(ui, model),
    };
    parts.push(screen);
    parts
}

fn navigation(ui: &Ui, model: &Model, key: &DidNostr) -> Element {
    let item = |label: &str, route: Route| {
        let current = std::mem::discriminant(&route) == std::mem::discriminant(&model.route);
        let link = ui.link(label, "", &route);
        if current {
            attr(&link, "aria-current", "page");
        }
        link
    };
    let links = ui.group(
        "nav",
        "screens",
        &[
            item("Pod", Route::Pod(String::new())),
            item("Profile", Route::Profile),
            item("Applications", Route::Apps),
        ],
    );
    attr(&links, "aria-label", "Screens");
    let who = ui.text("span", "who", &short_key(&key.to_hex()));
    attr(&who, "title", &key.to_string());
    ui.group("header", "bar", &[links, who])
}

/// The lines every screen shows while there is no usable key.
fn extension_state(ui: &Ui, session: &Session) -> Vec<Element> {
    let connect = |label: &str| ui.button(label, "primary", "connect", Msg::Connect);
    match session {
        Session::Looking => vec![ui.text("p", "", "Looking for a signing extension…")],
        Session::NoExtension => vec![
            ui.text(
                "p",
                "",
                "No signing extension was found in this browser. Install PodKey, create or \
                 import your key in it, then check again.",
            ),
            ui.button("Check again", "primary", "check", Msg::CheckExtension),
        ],
        Session::SignedOut => vec![
            connect("Continue with PodKey"),
            ui.text(
                "p",
                "hint",
                "Your key stays in the extension. This page asks it to sign each request, and \
                 sets no cookie.",
            ),
        ],
        Session::AskingKey => vec![ui.text("p", "", "Waiting for PodKey…")],
        Session::KeyRefused(KeyRefusal::Locked) => vec![
            ui.text("p", "", "PodKey is locked. Unlock it, then continue."),
            connect("Continue with PodKey"),
        ],
        Session::KeyRefused(KeyRefusal::Declined) => vec![
            ui.text("p", "", "PodKey did not share a key with this page."),
            connect("Ask again"),
        ],
        Session::Checking(_) => vec![ui.text("p", "", "Asking the node about this key…")],
        Session::Unknown(_, why) => vec![ui.text("p", "", why), connect("Try again")],
        Session::NotMember(_)
        | Session::Suspended(_)
        | Session::Pending(_)
        | Session::Member(_) => Vec::new(),
    }
}

fn key_line(ui: &Ui, key: &DidNostr) -> Element {
    ui.text("p", "key", &key.to_string())
}

fn doorway(ui: &Ui, model: &Model) -> Element {
    let door = ui.el("section", "door");
    append(&door, &ui.text("h1", "", &model.host));
    append(
        &door,
        &ui.text(
            "p",
            "",
            "This is a private Stratum node. Its members keep their files and run their \
             applications here.",
        ),
    );
    for line in extension_state(ui, &model.session) {
        append(&door, &line);
    }
    match &model.session {
        Session::NotMember(key) => {
            append(
                &door,
                &ui.text("p", "", "This key is not a member of this node:"),
            );
            append(&door, &key_line(ui, key));
            append(
                &door,
                &ui.group(
                    "p",
                    "",
                    &[ui.link("Join with an invitation", "primary", &Route::Join(None))],
                ),
            );
            append(
                &door,
                &ui.button("Use another key", "quiet", "connect", Msg::Connect),
            );
        }
        Session::Suspended(key) => {
            append(
                &door,
                &ui.text(
                    "p",
                    "",
                    "The administrator has suspended this membership. Nothing can be done with \
                     this key on this node until they resume it.",
                ),
            );
            append(&door, &key_line(ui, key));
            append(
                &door,
                &ui.button("Check again", "quiet", "connect", Msg::Connect),
            );
        }
        Session::Pending(key) => {
            append(
                &door,
                &ui.text(
                    "p",
                    "",
                    "Joining with this key was started and is not finished:",
                ),
            );
            append(&door, &key_line(ui, key));
            for line in unfinished_join(ui) {
                append(&door, &line);
            }
        }
        _ => {}
    }
    door
}

/// What continuing a half-done membership will do, and the one control that
/// starts it. Nothing is signed for it until that control is used.
fn unfinished_join(ui: &Ui) -> [Element; 2] {
    [
        ui.text(
            "p",
            "hint",
            "Continuing asks for several signatures. Where they are missing it writes your \
             public profile card and the rules that let anyone read that card, and then \
             confirms your membership.",
        ),
        ui.button(
            "Continue joining",
            "primary",
            "join-resume",
            Msg::JoinResume,
        ),
    ]
}

#[expect(
    clippy::too_many_lines,
    reason = "a screen is one flat list of elements in reading order; splitting it scatters the layout"
)]
fn join(ui: &Ui, model: &Model) -> Element {
    let screen = ui.el("section", "join");
    append(&screen, &ui.text("h1", "", &format!("Join {}", model.host)));
    let notice = match &model.join.notice {
        Load::Idle | Load::Loading => {
            append(&screen, &ui.text("p", "", "Reading the node's notice…"));
            return screen;
        }
        Load::Failed(why) => {
            append(&screen, &ui.text("p", "problem", why));
            append(
                &screen,
                &ui.button("Try again", "primary", "reload", Msg::Reload),
            );
            return screen;
        }
        Load::Ready(notice) => notice,
    };
    for line in extension_state(ui, &model.session) {
        append(&screen, &line);
    }
    let Some(key) = model.session.key() else {
        return screen;
    };
    append(&screen, &ui.text("p", "", "The key about to be used:"));
    append(&screen, &key_line(ui, key));
    match (&model.session, model.join.stage) {
        (Session::Member(_), _) | (_, JoinStage::Done) => {
            append(&screen, &ui.text("p", "", "This key is a member here."));
            append(
                &screen,
                &ui.link("Open your pod", "primary", &Route::Pod(String::new())),
            );
        }
        (Session::Suspended(_), _) => append(
            &screen,
            &ui.text(
                "p",
                "problem",
                "The administrator has suspended this membership.",
            ),
        ),
        // The lines above already say what is being waited for, or why the
        // node could not be asked.
        (Session::Checking(_) | Session::Unknown(..), _) => {}
        (Session::NotMember(_), JoinStage::Idle) => {
            append(
                &screen,
                &ui.text(
                    "p",
                    "hint",
                    "Check that it is the key your invitation was issued for. An invitation \
                     works for one key only.",
                ),
            );
            append(
                &screen,
                &ui.input(
                    "Invitation",
                    Field::Invitation,
                    &model.join.invitation,
                    Some(Msg::JoinStart),
                ),
            );
            append(&screen, &ui.text("h2", "", "Before you join"));
            append(&screen, &ui.text("blockquote", "notice", &notice.text));
            append(
                &screen,
                &ui.text("p", "hint", &format!("This node is {}.", notice.node)),
            );
            append(
                &screen,
                &ui.button(
                    "Accept the notice and join",
                    "primary",
                    "join",
                    Msg::JoinStart,
                ),
            );
            append(
                &screen,
                &ui.text(
                    "p",
                    "hint",
                    "Joining asks for several signatures: one to redeem the invitation, some to \
                     set up your public profile card, and one to confirm.",
                ),
            );
        }
        (Session::Pending(_), JoinStage::Idle) => {
            append(
                &screen,
                &ui.text(
                    "p",
                    "",
                    "Joining with this key was started and is not finished.",
                ),
            );
            for line in unfinished_join(ui) {
                append(&screen, &line);
            }
        }
        (_, stage) => {
            let (text, check) = match stage {
                JoinStage::Redeeming => ("Redeeming the invitation…", None),
                JoinStage::Idle | JoinStage::Waiting => ("The node is preparing your pod…", None),
                JoinStage::Stalled => {
                    ("The node is still preparing your pod.", Some("Check again"))
                }
                JoinStage::Lost => (
                    "Joining stopped part-way. Nothing is repeated without you.",
                    Some("Check how the membership stands"),
                ),
                JoinStage::Profile => ("Setting up your public profile card…", None),
                JoinStage::Confirming => ("Confirming your membership…", None),
                JoinStage::Done => ("Joined.", None),
            };
            append(&screen, &ui.text("p", "", text));
            if let Some(error) = &model.join.last_error {
                append(
                    &screen,
                    &ui.text("p", "problem", &format!("The node reports: {error}")),
                );
            }
            if let Some(label) = check {
                append(
                    &screen,
                    &ui.button(label, "primary", "join-check", Msg::JoinCheck),
                );
            }
        }
    }
    screen
}

fn crumbs(ui: &Ui, path: &str) -> Element {
    let nav = ui.el("nav", "crumbs");
    attr(&nav, "aria-label", "Folder");
    append(&nav, &ui.link("Pod", "", &Route::Pod(String::new())));
    let mut so_far = String::new();
    for segment in path.split('/').filter(|segment| !segment.is_empty()) {
        so_far.push_str(segment);
        so_far.push('/');
        append(&nav, &ui.text("span", "sep", "/"));
        append(&nav, &ui.link(segment, "", &Route::Pod(so_far.clone())));
    }
    nav
}

fn entry_row(ui: &Ui, model: &Model, root: &PodPath, entry: &Entry) -> Element {
    let row = ui.el("li", "");
    let busy = model.pod.busy.is_some();
    let key = |verb: &str| format!("{verb}-{}", entry.name);
    match entry.kind {
        EntryKind::Folder => {
            let relative = entry.path.as_str()[root.as_str().len()..].to_owned();
            append(
                &row,
                &ui.link(&format!("{}/", entry.name), "name", &Route::Pod(relative)),
            );
            append(&row, &ui.text("span", "kind", "folder"));
        }
        EntryKind::File | EntryKind::AccessRules => {
            append(&row, &ui.text("span", "name", &entry.name));
            if entry.kind == EntryKind::AccessRules {
                append(&row, &ui.text("span", "kind", "access rules"));
            }
            let actions = ui.el("span", "actions");
            let mut controls = Vec::new();
            if entry.kind == EntryKind::File {
                controls.push(ui.button(
                    "Preview",
                    "quiet",
                    &key("preview"),
                    Msg::OpenPreview(entry.path.clone()),
                ));
            }
            controls.push(ui.button(
                "Download",
                "quiet",
                &key("download"),
                Msg::Download(entry.path.clone()),
            ));
            if entry.kind == EntryKind::File {
                controls.push(ui.button(
                    "Delete",
                    "quiet danger",
                    &key("delete"),
                    Msg::AskDelete(entry.path.clone()),
                ));
            }
            for control in controls {
                if busy {
                    attr(&control, "disabled", "");
                }
                append(&actions, &control);
            }
            append(&row, &actions);
            if model.pod.busy.as_ref() == Some(&entry.path) {
                append(&row, &ui.text("span", "kind", "working…"));
            }
        }
    }
    if model.pod.deleting.as_ref() == Some(&entry.path) {
        let confirm = ui.group(
            "div",
            "confirm",
            &[
                ui.text(
                    "p",
                    "",
                    &format!("Delete {}? This cannot be undone.", entry.name),
                ),
                ui.button("Delete", "danger", "delete-yes", Msg::ConfirmDelete),
                ui.button("Keep", "quiet", "delete-no", Msg::CancelDelete),
            ],
        );
        attr(&confirm, "role", "group");
        append(&row, &confirm);
    }
    row
}

fn preview(ui: &Ui, shown: &Preview, image_url: Option<&str>) -> Element {
    let section = ui.el("section", "card preview");
    let close = ui.button("Close", "quiet", "preview-close", Msg::ClosePreview);
    match shown {
        Preview::Text {
            name,
            text,
            truncated,
        } => {
            append(
                &section,
                &ui.group("div", "heading", &[ui.text("h2", "", name), close]),
            );
            append(&section, &ui.text("pre", "", text));
            if *truncated {
                append(
                    &section,
                    &ui.text(
                        "p",
                        "hint",
                        "Only the beginning is shown. Download the file for the rest.",
                    ),
                );
            }
        }
        Preview::Image { name } => {
            append(
                &section,
                &ui.group("div", "heading", &[ui.text("h2", "", name), close]),
            );
            if let Some(url) = image_url {
                let image = ui.el("img", "");
                attr(&image, "src", url);
                attr(&image, "alt", name);
                append(&section, &image);
            }
        }
    }
    section
}

fn upload_card(ui: &Ui, model: &Model, picker: &Element) -> Element {
    let card = ui.el("section", "card");
    append(&card, &ui.text("h2", "", "Upload"));
    let caption = ui.text("label", "", "Choose a file");
    attr(&caption, "for", "file");
    let field = ui.group("div", "field", &[caption]);
    append(&field, picker);
    append(&card, &field);
    let Some(upload) = &model.pod.upload else {
        append(
            &card,
            &ui.text(
                "p",
                "hint",
                &format!(
                    "Up to {}. The file is read on this device to compute its checksum, which \
                     your signature covers.",
                    bytes(MAX_UPLOAD_BYTES)
                ),
            ),
        );
        return card;
    };
    append(
        &card,
        &ui.text(
            "p",
            "",
            &format!("{} ({})", upload.original, bytes(upload.size)),
        ),
    );
    let editing = matches!(upload.stage, UploadStage::Chosen | UploadStage::Exists);
    let name = ui.input(
        "Name in your pod",
        Field::UploadName,
        &upload.name,
        Some(Msg::UploadStart),
    );
    if !editing {
        if let Some(input) = name.last_element_child() {
            attr(&input, "disabled", "");
        }
    }
    append(&card, &name);
    let problem = ui.text("p", "problem", upload.problem.as_deref().unwrap_or(""));
    attr(&problem, "id", UPLOAD_PROBLEM_ID);
    attr(&problem, "role", "status");
    append(&card, &problem);
    let cancel = ui.button("Cancel", "quiet", "upload-cancel", Msg::UploadCancel);
    match upload.stage {
        UploadStage::Chosen => {
            let go = ui.button("Upload", "primary", "upload-go", Msg::UploadStart);
            attr(&go, "id", UPLOAD_GO_ID);
            if upload.problem.is_some() {
                attr(&go, "disabled", "");
            }
            append(&card, &ui.group("div", "row", &[go, cancel]));
        }
        UploadStage::Hashing(done) => {
            let progress = ui.el("progress", "");
            attr(&progress, "max", &upload.size.max(1).to_string());
            attr(&progress, "value", &done.to_string());
            attr(&progress, "aria-label", "Reading the file");
            append(&card, &progress);
            append(&card, &ui.text("p", "hint", "Reading the file…"));
        }
        UploadStage::Sending => {
            append(&card, &ui.text("p", "hint", "Signing and sending…"));
        }
        UploadStage::Exists => {
            append(
                &card,
                &ui.text(
                    "p",
                    "problem",
                    &format!(
                        "A file named {} is already here. Nothing was written.",
                        upload.name
                    ),
                ),
            );
            append(
                &card,
                &ui.group(
                    "div",
                    "row",
                    &[
                        ui.button("Replace it", "danger", "upload-replace", Msg::UploadReplace),
                        cancel,
                    ],
                ),
            );
        }
    }
    card
}

#[expect(
    clippy::too_many_lines,
    reason = "a screen is one flat list of elements in reading order; splitting it scatters the layout"
)]
fn pod(
    ui: &Ui,
    model: &Model,
    key: &DidNostr,
    path: &str,
    image_url: Option<&str>,
    picker: &Element,
) -> Element {
    let screen = ui.el("section", "pod");
    let root = PodPath::pod_root(key);
    append(
        &screen,
        &ui.group(
            "div",
            "heading",
            &[
                crumbs(ui, path),
                ui.button("Reload", "quiet", "reload", Msg::Reload),
            ],
        ),
    );
    match &model.pod.listing {
        Load::Idle | Load::Loading => append(&screen, &ui.text("p", "", "Loading…")),
        Load::Failed(why) => {
            append(&screen, &ui.text("p", "problem", why));
            append(
                &screen,
                &ui.button("Try again", "primary", "retry", Msg::Reload),
            );
        }
        Load::Ready(listing) => {
            if model.pod.missing {
                append(
                    &screen,
                    &ui.text(
                        "p",
                        "note",
                        "This folder does not exist yet. It comes into being when you upload \
                         the first file into it.",
                    ),
                );
            } else if listing.entries.is_empty() {
                append(&screen, &ui.text("p", "note", "This folder is empty."));
            }
            let list = ui.el("ul", "files");
            for entry in &listing.entries {
                append(&list, &entry_row(ui, model, &root, entry));
            }
            append(&screen, &list);
            if listing.refused > 0 {
                append(
                    &screen,
                    &ui.text(
                        "p",
                        "hint",
                        &format!(
                            "{} listed item(s) are not shown: their address is not directly \
                             inside this folder.",
                            listing.refused
                        ),
                    ),
                );
            }
        }
    }
    if let Some(shown) = &model.pod.preview {
        append(&screen, &preview(ui, shown, image_url));
    }
    append(&screen, &upload_card(ui, model, picker));

    let folder = ui.el("section", "card");
    append(&folder, &ui.text("h2", "", "New folder"));
    append(
        &folder,
        &ui.input(
            "Name",
            Field::FolderName,
            &model.pod.folder_name,
            Some(Msg::NewFolder),
        ),
    );
    if let Some(problem) = &model.pod.folder_problem {
        append(&folder, &ui.text("p", "problem", problem));
    }
    append(
        &folder,
        &ui.button("Open the new folder", "", "folder-go", Msg::NewFolder),
    );
    append(
        &folder,
        &ui.text(
            "p",
            "hint",
            "A folder is made by its first file: open it here, then upload into it.",
        ),
    );
    append(&screen, &folder);

    let workspace = ui.el("section", "card");
    append(&workspace, &ui.text("h2", "", "Workspace"));
    append(
        &workspace,
        &ui.text(
            "p",
            "",
            "This page has no terminal. Open your workspace from your own machine with the \
             stratum client:",
        ),
    );
    append(
        &workspace,
        &ui.copyable(&attach_command(&model.origin), "copy-attach"),
    );
    append(&screen, &workspace);
    screen
}

/// A term and its description, for a definition list.
fn pair(ui: &Ui, list: &Element, term: &str, value: &str) {
    append(list, &ui.text("dt", "", term));
    append(list, &ui.text("dd", "", value));
}

#[expect(
    clippy::too_many_lines,
    reason = "a screen is one flat list of elements in reading order; splitting it scatters the layout"
)]
fn profile(ui: &Ui, model: &Model, key: &DidNostr) -> Element {
    let screen = ui.el("section", "profile");
    append(&screen, &ui.text("h1", "", "Profile"));
    append(&screen, &ui.text("h2", "", "Your identifier"));
    append(&screen, &ui.copyable(&key.to_string(), "copy-did"));
    match model.public_card_address() {
        Some(address) => {
            append(&screen, &ui.text("h2", "", "Public card address"));
            append(&screen, &ui.copyable(&address, "copy-card"));
            append(
                &screen,
                &ui.text(
                    "p",
                    "hint",
                    "Anyone can read the card at that address without signing, once it is \
                     published.",
                ),
            );
        }
        None => append(
            &screen,
            &ui.text(
                "p",
                "hint",
                "Your public card address appears here once your card exists.",
            ),
        ),
    }

    let card = ui.el("section", "card");
    append(&card, &ui.text("h2", "", "Card"));
    let writing = model.profile.publishing;
    match &model.profile.card {
        Load::Idle | Load::Loading => append(&card, &ui.text("p", "", "Reading your card…")),
        Load::Failed(why) => {
            append(&card, &ui.text("p", "problem", why));
            append(
                &card,
                &ui.button("Try again", "primary", "retry", Msg::Reload),
            );
        }
        Load::Ready(CardState::Missing) => {
            append(
                &card,
                &ui.text("p", "", "You have no public profile card yet."),
            );
            if !writing {
                append(
                    &card,
                    &ui.button(
                        "Publish the standard card",
                        "primary",
                        "publish",
                        Msg::PublishProfile,
                    ),
                );
            }
        }
        Load::Ready(CardState::Standard) => append(
            &card,
            &ui.text(
                "p",
                "",
                "Your card is the standard one: it says only that this address belongs to your \
                 key.",
            ),
        ),
        Load::Ready(CardState::NamesOwner) => append(
            &card,
            &ui.text(
                "p",
                "",
                "Your card is your own text. It names your key, so it is left as it is.",
            ),
        ),
        Load::Ready(CardState::Conflict(problem)) => {
            append(
                &card,
                &ui.text(
                    "p",
                    "problem",
                    &format!("There is a card here, but {problem}."),
                ),
            );
            if model.profile.confirm_replace {
                append(
                    &card,
                    &ui.group(
                        "div",
                        "confirm",
                        &[
                            ui.text(
                                "p",
                                "",
                                "Replace it with the standard card? The text below is lost.",
                            ),
                            ui.button("Replace", "danger", "replace-yes", Msg::ConfirmReplaceCard),
                            ui.button("Keep", "quiet", "replace-no", Msg::CancelReplaceCard),
                        ],
                    ),
                );
            } else if !writing {
                append(
                    &card,
                    &ui.button(
                        "Replace with the standard card",
                        "",
                        "replace",
                        Msg::AskReplaceCard,
                    ),
                );
            }
        }
    }
    if writing {
        append(&card, &ui.text("p", "hint", "Writing…"));
    }
    if let Some(text) = &model.profile.card_text {
        append(&card, &ui.text("pre", "", text));
    }
    append(
        &card,
        &ui.text(
            "p",
            "hint",
            "The card has no fields to fill in. The stratum client writes one fixed card, and \
             this page writes the same one.",
        ),
    );
    append(&screen, &card);

    let rules = ui.el("section", "card");
    append(&rules, &ui.text("h2", "", "Who can read it"));
    match &model.profile.acl {
        Load::Idle => append(
            &rules,
            &ui.text("p", "", "Not checked: the card comes first."),
        ),
        Load::Loading => append(&rules, &ui.text("p", "", "Reading the access rules…")),
        Load::Failed(why) => append(&rules, &ui.text("p", "problem", why)),
        Load::Ready(AclState::Standard) => append(
            &rules,
            &ui.text("p", "", "Anyone can read the card. Only you can change it."),
        ),
        Load::Ready(AclState::Custom) => append(
            &rules,
            &ui.text(
                "p",
                "",
                "The card has access rules of its own, which are left as they are. It may not \
                 be public.",
            ),
        ),
        Load::Ready(AclState::Missing) => {
            append(
                &rules,
                &ui.text(
                    "p",
                    "",
                    "The card has no access rules of its own, so it is private like the rest of \
                     your pod.",
                ),
            );
            let publishable = matches!(
                model.profile.card,
                Load::Ready(CardState::Standard | CardState::NamesOwner)
            );
            if publishable && !writing {
                append(
                    &rules,
                    &ui.button(
                        "Make the card public",
                        "primary",
                        "publish-acl",
                        Msg::PublishProfile,
                    ),
                );
            }
        }
    }
    append(&screen, &rules);
    screen
}

fn application_name(model: &Model, view: &InstallationView) -> String {
    model
        .apps
        .catalogue
        .ready()
        .and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry.application == view.application)
        })
        .map_or_else(
            || format!("application {}", short_key(&view.application.to_string())),
            |entry| format!("{} {}", entry.manifest.name, entry.manifest.version),
        )
}

fn jobs_table(ui: &Ui, jobs: &[JobView]) -> Element {
    let table = ui.el("table", "jobs");
    let head = ui.el("tr", "");
    for title in ["Period", "State", "Attempts", "Created", "Outcome", "Wrote"] {
        let cell = ui.text("th", "", title);
        attr(&cell, "scope", "col");
        append(&head, &cell);
    }
    append(&table, &ui.group("thead", "", &[head]));
    let body = ui.el("tbody", "");
    for job in jobs {
        let outcome = job
            .outcome
            .map_or_else(|| "–".to_owned(), |outcome| outcome.to_string());
        let wrote = match (&job.resource, job.length) {
            (Some(resource), Some(length)) => format!("{resource} ({})", bytes(length)),
            (Some(resource), None) => resource.clone(),
            _ => "–".to_owned(),
        };
        let row = ui.el("tr", "");
        for value in [
            job.period.to_string(),
            job.state.to_string(),
            job.attempts.to_string(),
            utc(job.created_at.as_secs()),
            outcome,
            wrote,
        ] {
            append(&row, &ui.text("td", "", &value));
        }
        append(&body, &row);
    }
    append(&table, &body);
    table
}

#[expect(
    clippy::too_many_lines,
    reason = "a screen is one flat list of elements in reading order; splitting it scatters the layout"
)]
fn installation_detail(
    ui: &Ui,
    model: &Model,
    view: &InstallationView,
    detail: &InstallationDetail,
) -> Element {
    let panel = ui.el("div", "detail");
    let facts = ui.el("dl", "");
    pair(ui, &facts, "Installation", &view.installation.to_string());
    pair(ui, &facts, "State", &view.state.to_string());
    pair(
        ui,
        &facts,
        "Schedule",
        &installation_schedule(view.schedule_secs, view.schedule.as_ref()),
    );
    pair(ui, &facts, "Workspace", &view.workspace.to_string());
    pair(ui, &facts, "Access", &view.grant.to_string());
    pair(ui, &facts, "Created", &utc(view.created_at.as_secs()));
    if let Some(at) = view.activated_at {
        pair(ui, &facts, "Active since", &utc(at.as_secs()));
    }
    if let Some(at) = view.withdrawn_at {
        pair(ui, &facts, "Withdrawn", &utc(at.as_secs()));
    }
    if let Some(app) = &view.app_did {
        pair(ui, &facts, "Its key", &app.to_string());
    }
    if !view.key_reasons.is_empty() {
        let reasons: Vec<String> = view.key_reasons.iter().map(ToString::to_string).collect();
        pair(ui, &facts, "Key disabled by", &reasons.join(", "));
    }
    append(&panel, &facts);

    let pending: Vec<String> = if detail.cleanup_pending.is_empty() {
        view.cleanup_pending
            .iter()
            .map(ToString::to_string)
            .collect()
    } else {
        detail.cleanup_pending.clone()
    };
    if !pending.is_empty() {
        append(
            &panel,
            &ui.text(
                "p",
                "note",
                &format!(
                    "Still to do: the access rules of {} name this application. Editing access \
                     rules is not done from this page. Remove the entry with the stratum client:",
                    pending.join(", ")
                ),
            ),
        );
        append(
            &panel,
            &ui.copyable(
                &format!(
                    "stratum app cleanup {} --origin {}",
                    view.installation, model.origin
                ),
                "copy-cleanup",
            ),
        );
    }

    let ended = matches!(view.state.as_str(), "withdrawn" | "removed");
    let busy = model.apps.busy;
    if model.apps.confirm_withdraw == Some(view.installation) {
        append(
            &panel,
            &ui.group(
                "div",
                "confirm",
                &[
                    ui.text(
                        "p",
                        "",
                        "Withdraw this installation? Its key is disabled and its jobs stop.",
                    ),
                    ui.button("Withdraw", "danger", "withdraw-yes", Msg::ConfirmWithdraw),
                    ui.button("Keep", "quiet", "withdraw-no", Msg::CancelWithdraw),
                ],
            ),
        );
    } else if !ended {
        let run = ui.el("div", "row");
        append(
            &run,
            &ui.input(
                "Period to run now",
                Field::Period,
                &model.apps.period,
                Some(Msg::Run(view.installation)),
            ),
        );
        let controls = [
            ui.button("Run", "", "run", Msg::Run(view.installation)),
            ui.button(
                "Withdraw",
                "quiet danger",
                "withdraw",
                Msg::AskWithdraw(view.installation),
            ),
        ];
        for control in &controls {
            if busy {
                attr(control, "disabled", "");
            }
            append(&run, control);
        }
        if view
            .key_reasons
            .iter()
            .any(|reason| reason.as_str() == "restore")
        {
            let resume = ui.button(
                "Enable its key again",
                "",
                "resume",
                Msg::Resume(view.installation),
            );
            if busy {
                attr(&resume, "disabled", "");
            }
            append(&run, &resume);
        }
        append(&panel, &run);
    }
    if busy {
        append(&panel, &ui.text("p", "hint", "Signing and sending…"));
    }

    append(&panel, &ui.text("h3", "", "Jobs"));
    match &detail.jobs {
        Load::Idle | Load::Loading => append(&panel, &ui.text("p", "", "Loading…")),
        Load::Failed(why) => append(&panel, &ui.text("p", "problem", why)),
        Load::Ready(jobs) if jobs.is_empty() => {
            append(&panel, &ui.text("p", "note", "No job has run yet."));
        }
        Load::Ready(jobs) => append(&panel, &jobs_table(ui, jobs)),
    }
    panel
}

fn catalogue_entry(ui: &Ui, model: &Model, entry: &CatalogueEntry) -> Element {
    let item = ui.el("li", "");
    let manifest = &entry.manifest;
    append(
        &item,
        &ui.text("h3", "", &format!("{} {}", manifest.name, manifest.version)),
    );
    let facts = ui.el("dl", "");
    for grant in &manifest.containers {
        let access: Vec<String> = grant.modes.iter().map(ToString::to_string).collect();
        let operations: Vec<String> = grant.operations.iter().map(ToString::to_string).collect();
        pair(
            ui,
            &facts,
            &format!("Folder {}", grant.path),
            &format!("{} ({})", access.join(", "), operations.join(", ")),
        );
    }
    pair(ui, &facts, "Workspace", &manifest.workspace.to_string());
    pair(ui, &facts, "Image", &manifest.image_id.to_string());
    append(&item, &facts);
    append(
        &item,
        &ui.copyable(
            &format!(
                "stratum app install {} --origin {}",
                entry.application, model.origin
            ),
            &format!("copy-install-{}", entry.application),
        ),
    );
    item
}

#[expect(
    clippy::too_many_lines,
    reason = "a screen is one flat list of elements in reading order; splitting it scatters the layout"
)]
fn apps(ui: &Ui, model: &Model) -> Element {
    let screen = ui.el("section", "apps");
    append(
        &screen,
        &ui.group(
            "div",
            "heading",
            &[
                ui.text("h1", "", "Applications"),
                ui.button("Reload", "quiet", "reload", Msg::Reload),
            ],
        ),
    );

    append(&screen, &ui.text("h2", "", "Your installations"));
    match &model.apps.installations {
        Load::Idle | Load::Loading => append(&screen, &ui.text("p", "", "Loading…")),
        Load::Failed(why) => append(&screen, &ui.text("p", "problem", why)),
        Load::Ready(list) if list.is_empty() => {
            append(
                &screen,
                &ui.text("p", "note", "You have installed nothing."),
            );
        }
        Load::Ready(list) => {
            let items = ui.el("ul", "installations");
            for view in list {
                let item = ui.el("li", "");
                let open = model
                    .apps
                    .open
                    .as_ref()
                    .filter(|detail| detail.id == view.installation);
                let toggle = if open.is_some() {
                    ui.button(
                        "Close",
                        "quiet",
                        &format!("open-{}", view.installation),
                        Msg::CloseInstallation,
                    )
                } else {
                    ui.button(
                        "Open",
                        "quiet",
                        &format!("open-{}", view.installation),
                        Msg::OpenInstallation(view.installation),
                    )
                };
                append(
                    &item,
                    &ui.group(
                        "div",
                        "heading",
                        &[
                            ui.text("h3", "", &application_name(model, view)),
                            ui.text(
                                "span",
                                "kind",
                                &format!(
                                    "{}, {}, {} job(s)",
                                    view.state,
                                    installation_schedule(
                                        view.schedule_secs,
                                        view.schedule.as_ref()
                                    ),
                                    view.jobs.total()
                                ),
                            ),
                            toggle,
                        ],
                    ),
                );
                if let Some(detail) = open {
                    append(&item, &installation_detail(ui, model, view, detail));
                }
                append(&items, &item);
            }
            append(&screen, &items);
        }
    }

    append(&screen, &ui.text("h2", "", "Catalogue"));
    append(
        &screen,
        &ui.text(
            "p",
            "hint",
            "Installing an application adds it to the access rules of the folders it uses, and \
             states that they were read back. That is done with the stratum client, not from \
             this page; each entry shows the command.",
        ),
    );
    match &model.apps.catalogue {
        Load::Idle | Load::Loading => append(&screen, &ui.text("p", "", "Loading…")),
        Load::Failed(why) => append(&screen, &ui.text("p", "problem", why)),
        Load::Ready(entries) if entries.is_empty() => append(
            &screen,
            &ui.text("p", "note", "This node has approved no application."),
        ),
        Load::Ready(entries) => {
            let items = ui.el("ul", "catalogue");
            for entry in entries {
                append(&items, &catalogue_entry(ui, model, entry));
            }
            append(&screen, &items);
        }
    }
    screen
}
