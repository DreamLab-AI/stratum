//! The running page: its state, its listeners and the effects it performs.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::rc::Rc;

use js_sys::{Array, Function, Promise, Uint8Array};
use sha2::{Digest as _, Sha256};
use stratum_web_core::{chunk_ranges, update, Effect, Env, Field, Model, Msg, Request, Route, Tag};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{
    Blob, BlobPropertyBag, Document, Element, Event, File, HtmlAnchorElement, HtmlElement,
    HtmlInputElement, KeyboardEvent, Url, Window,
};

use crate::dom::{self, attr, Ui};
use crate::{net, nostr, num, view};

/// How long the page waits for an extension to put `window.nostr` in place.
const EXTENSION_WAIT_MS: u32 = 3000;

/// How often it looks during that wait.
const EXTENSION_POLL_MS: u32 = 100;

/// How long a `blob:` address handed to the browser for saving is kept
/// before it is revoked: long enough for the download to have started.
const SAVE_REVOKE_MS: u32 = 60_000;

/// The media type a saved file's blob is given. A blob of this type is
/// never rendered by a browser, whatever the file holds.
const SAVE_MEDIA_TYPE: &str = "application/octet-stream";

/// One prompt at a time: whoever holds the turn may ask the extension.
#[derive(Default)]
struct SigningQueue {
    taken: Cell<bool>,
    waiting: RefCell<VecDeque<Function>>,
}

/// The turn to ask the extension; the next in line gets it on drop.
pub(crate) struct SigningTurn<'a>(&'a SigningQueue);

impl Drop for SigningTurn<'_> {
    fn drop(&mut self) {
        // Bind first: the `RefCell` borrow must end before the waiter runs.
        let next = self.0.waiting.borrow_mut().pop_front();
        match next {
            // The turn passes straight to the next waiter.
            Some(resolve) => {
                let _ = resolve.call0(&JsValue::NULL);
            }
            None => self.0.taken.set(false),
        }
    }
}

/// Clears the status line when the last piece of work ends.
pub(crate) struct Working<'a>(&'a App);

impl Drop for Working<'_> {
    fn drop(&mut self) {
        let left = self.0.working.get().saturating_sub(1);
        self.0.working.set(left);
        if left == 0 {
            self.0.status.set_text_content(Some(""));
        }
    }
}

/// The page while it runs.
pub(crate) struct App {
    window: Window,
    document: Document,
    /// The element the screens are drawn into.
    root: Element,
    /// The `aria-live` line that says what the page is waiting for.
    status: Element,
    /// The one file input, kept across redraws so that a choice made while
    /// the page was being drawn again is not lost.
    picker: HtmlInputElement,
    model: RefCell<Model>,
    /// The message each drawn control sends, by its index.
    actions: RefCell<Vec<Msg>>,
    /// The file chosen for upload.
    file: RefCell<Option<File>>,
    /// The blob last fetched for a download or a preview.
    blob: RefCell<Option<Blob>>,
    /// The `blob:` address of the image being previewed.
    image_url: RefCell<Option<String>>,
    signing: SigningQueue,
    working: Cell<u32>,
}

impl App {
    /// Finds the page's elements, attaches the listeners and starts.
    pub(crate) fn start() -> Result<(), &'static str> {
        let window = web_sys::window().ok_or("this is not a browser window")?;
        let document = window.document().ok_or("the window has no document")?;
        let root = document
            .get_element_by_id("app")
            .ok_or("the page has no #app element")?;
        let status = document
            .get_element_by_id("status")
            .ok_or("the page has no #status element")?;
        let location = window.location();
        let origin = location.origin().map_err(|_| "the page has no origin")?;
        let host = location.host().map_err(|_| "the page has no host")?;
        let fragment = location.hash().unwrap_or_default();

        let picker: HtmlInputElement = document
            .create_element("input")
            .ok()
            .and_then(|element| element.dyn_into().ok())
            .ok_or("the browser made no input element")?;
        attr(&picker, "type", "file");
        attr(&picker, "id", "file");
        attr(&picker, dom::FILE, "");
        attr(&picker, dom::KEY, "file");

        let app = Rc::new(Self {
            window,
            document,
            root,
            status,
            picker,
            model: RefCell::new(Model::new(&origin, &host, &fragment)),
            actions: RefCell::new(Vec::new()),
            file: RefCell::new(None),
            blob: RefCell::new(None),
            image_url: RefCell::new(None),
            signing: SigningQueue::default(),
            working: Cell::new(0),
        });
        app.listen();
        let effects = app.model.borrow_mut().start();
        for effect in effects {
            app.perform(effect);
        }
        app.draw();
        Ok(())
    }

    pub(crate) fn window(&self) -> &Window {
        &self.window
    }

    /// Returns the origin every request is signed for and sent to.
    pub(crate) fn origin(&self) -> String {
        self.model.borrow().origin.clone()
    }

    pub(crate) fn chosen_file(&self) -> Option<File> {
        self.file.borrow().clone()
    }

    pub(crate) fn keep_blob(&self, blob: Blob) {
        *self.blob.borrow_mut() = Some(blob);
    }

    /// Returns bytes from the browser's generator.
    ///
    /// # Panics
    ///
    /// Panics when the browser has no `crypto.getRandomValues`: without it
    /// no nonce can be made, and the page must not sign with a fixed one.
    pub(crate) fn random<const N: usize>(&self) -> [u8; N] {
        let mut bytes = [0_u8; N];
        self.window
            .crypto()
            .and_then(|crypto| crypto.get_random_values_with_u8_array(&mut bytes))
            .expect("the browser provides crypto.getRandomValues");
        bytes
    }

    /// Shows `text` in the status line until the returned guard is dropped
    /// and no other work is in progress.
    pub(crate) fn working(&self, text: &str) -> Working<'_> {
        self.working.set(self.working.get() + 1);
        self.status.set_text_content(Some(text));
        Working(self)
    }

    /// Waits for the turn to ask the extension.
    pub(crate) async fn signing_turn(&self) -> SigningTurn<'_> {
        if self.signing.taken.replace(true) {
            let promise = Promise::new(&mut |resolve, _reject| {
                self.signing.waiting.borrow_mut().push_back(resolve);
            });
            // The promise is resolved by the holder's drop and never
            // rejected.
            let _ = JsFuture::from(promise).await;
        }
        SigningTurn(&self.signing)
    }

    /// Applies a message, performs what it asks for and draws the result.
    fn dispatch(self: &Rc<Self>, msg: Msg) {
        let quiet = msg.is_quiet();
        let names_upload = matches!(msg, Msg::Input(Field::UploadName, _));
        let env = Env {
            now: num::now_secs(),
            random: self.random(),
        };
        // The borrow ends before any effect runs: an effect may dispatch.
        let effects = update(&mut self.model.borrow_mut(), msg, &env);
        for effect in effects {
            self.perform(effect);
        }
        if !quiet || (names_upload && !self.patch_upload()) {
            self.draw();
        }
    }

    /// Updates the two things that depend on the upload's name without
    /// drawing the page again, so the caret stays put. Returns `false` when
    /// they are not on the page as drawn.
    fn patch_upload(&self) -> bool {
        let model = self.model.borrow();
        let (Some(upload), Some(problem), Some(go)) = (
            &model.pod.upload,
            self.document.get_element_by_id(view::UPLOAD_PROBLEM_ID),
            self.document.get_element_by_id(view::UPLOAD_GO_ID),
        ) else {
            return false;
        };
        problem.set_text_content(Some(upload.problem.as_deref().unwrap_or("")));
        if upload.problem.is_some() {
            attr(&go, "disabled", "");
        } else {
            let _ = go.remove_attribute("disabled");
        }
        true
    }

    /// Draws the page from the state, keeping focus on the control that had
    /// it when that control is still there.
    fn draw(&self) {
        let focused = self
            .document
            .active_element()
            .and_then(|element| element.get_attribute(dom::KEY));
        let ui = Ui::new(self.document.clone());
        let parts = {
            let model = self.model.borrow();
            let image_url = self.image_url.borrow();
            view::page(&ui, &model, image_url.as_deref(), &self.picker)
        };
        self.root.set_text_content(None);
        for part in &parts {
            dom::append(&self.root, part);
        }
        *self.actions.borrow_mut() = ui.into_actions();
        let Some(focused) = focused else { return };
        let Ok(keyed) = self.root.query_selector_all("[data-k]") else {
            return;
        };
        for index in 0..keyed.length() {
            let Some(element) = keyed
                .item(index)
                .and_then(|node| node.dyn_into::<HtmlElement>().ok())
            else {
                continue;
            };
            if element.get_attribute(dom::KEY).as_deref() == Some(focused.as_str()) {
                let _ = element.focus();
                if let Some(input) = element.dyn_ref::<HtmlInputElement>() {
                    let end = u32::try_from(input.value().len()).unwrap_or(u32::MAX);
                    let _ = input.set_selection_range(end, end);
                }
                break;
            }
        }
    }

    /// Returns the message of the control an event came from, through the
    /// attribute that holds its index.
    fn message_for(&self, event: &Event, attribute: &str) -> Option<Msg> {
        let target: Element = event.target()?.dyn_into().ok()?;
        let holder = target.closest(&format!("[{attribute}]")).ok()??;
        let index: usize = holder.get_attribute(attribute)?.parse().ok()?;
        self.actions.borrow().get(index).cloned()
    }

    /// Attaches the page's listeners: four on the root, one on the file
    /// input and one for the fragment. They live as long as the page.
    fn listen(self: &Rc<Self>) {
        let on = |target: &web_sys::EventTarget, kind: &str, handler: Box<dyn FnMut(Event)>| {
            let closure = Closure::wrap(handler);
            target
                .add_event_listener_with_callback(kind, closure.as_ref().unchecked_ref())
                .expect("a listener can be added to an element");
            closure.forget();
        };

        let app = Rc::clone(self);
        on(
            &self.root,
            "click",
            Box::new(move |event| {
                if let Some(msg) = app.message_for(&event, dom::ACTION) {
                    app.dispatch(msg);
                }
            }),
        );

        let app = Rc::clone(self);
        on(
            &self.root,
            "input",
            Box::new(move |event| {
                let Some(input) = event
                    .target()
                    .and_then(|target| target.dyn_into::<HtmlInputElement>().ok())
                else {
                    return;
                };
                let field = input
                    .get_attribute(dom::FIELD)
                    .and_then(|code| dom::field_from_code(&code));
                if let Some(field) = field {
                    app.dispatch(Msg::Input(field, input.value()));
                }
            }),
        );

        let app = Rc::clone(self);
        on(
            &self.root,
            "keydown",
            Box::new(move |event| {
                let enter = event
                    .dyn_ref::<KeyboardEvent>()
                    .is_some_and(|key| key.key() == "Enter");
                if !enter {
                    return;
                }
                if let Some(msg) = app.message_for(&event, dom::ENTER) {
                    event.prevent_default();
                    app.dispatch(msg);
                }
            }),
        );

        let app = Rc::clone(self);
        on(
            &self.picker,
            "change",
            Box::new(move |_event| {
                let Some(file) = app.picker.files().and_then(|files| files.get(0)) else {
                    return;
                };
                let (name, size) = (file.name(), num::whole(file.size()));
                *app.file.borrow_mut() = Some(file);
                app.dispatch(Msg::FileChosen(name, size));
            }),
        );

        let app = Rc::clone(self);
        on(
            &self.window,
            "hashchange",
            Box::new(move |_event| {
                let fragment = app.window.location().hash().unwrap_or_default();
                app.dispatch(Msg::RouteChanged(Route::parse(&fragment)));
            }),
        );
    }

    /// Runs `after` once, `millis` from now.
    fn later(&self, millis: u32, after: impl FnOnce() + 'static) {
        let callback = Closure::once_into_js(after);
        let _ = self
            .window
            .set_timeout_with_callback_and_timeout_and_arguments_0(
                callback.unchecked_ref(),
                i32::try_from(millis).unwrap_or(i32::MAX),
            );
    }

    /// Waits `millis`.
    async fn sleep(&self, millis: u32) {
        let promise = Promise::new(&mut |resolve, _reject| {
            self.later(millis, move || {
                let _ = resolve.call0(&JsValue::NULL);
            });
        });
        let _ = JsFuture::from(promise).await;
    }

    /// Does what the state asked for.
    fn perform(self: &Rc<Self>, effect: Effect) {
        match effect {
            Effect::WaitForExtension => {
                let app = Rc::clone(self);
                spawn_local(async move {
                    let mut waited = 0;
                    while nostr::provider(&app.window).is_none() && waited < EXTENSION_WAIT_MS {
                        app.sleep(EXTENSION_POLL_MS).await;
                        waited += EXTENSION_POLL_MS;
                    }
                    app.dispatch(if nostr::provider(&app.window).is_some() {
                        Msg::ExtensionFound
                    } else {
                        Msg::ExtensionMissing
                    });
                });
            }
            Effect::AskPublicKey => {
                let app = Rc::clone(self);
                spawn_local(async move {
                    let answer = match nostr::provider(&app.window) {
                        Some(provider) => {
                            let _turn = app.signing_turn().await;
                            let _waiting = app.working("Waiting for PodKey…");
                            nostr::public_key(&provider).await
                        }
                        None => Err((stratum_web_core::KeyRefusal::Declined, String::new())),
                    };
                    app.dispatch(Msg::PublicKey(answer));
                });
            }
            Effect::Send(tag, request) => self.send(tag, *request),
            Effect::After(millis, msg) => {
                let app = Rc::clone(self);
                self.later(millis, move || app.dispatch(*msg));
            }
            Effect::HashChosenFile => {
                let app = Rc::clone(self);
                spawn_local(async move {
                    let digest = app.hash_chosen_file().await;
                    app.dispatch(Msg::FileHashed(digest));
                });
            }
            Effect::SaveBlob(name) => self.save_blob(&name),
            Effect::ShowImage(media_type) => self.show_image(media_type),
            Effect::ReadBlobText(limit) => {
                let app = Rc::clone(self);
                spawn_local(async move {
                    let (text, truncated) = app.blob_text(limit).await;
                    app.dispatch(Msg::PreviewText(text, truncated));
                });
            }
            Effect::DropBlob => {
                self.blob.borrow_mut().take();
                if let Some(url) = self.image_url.borrow_mut().take() {
                    let _ = Url::revoke_object_url(&url);
                }
            }
            Effect::DropFile => {
                self.file.borrow_mut().take();
                // So that choosing the same file again is still a change.
                self.picker.set_value("");
            }
            Effect::SetRoute(route) => {
                let fragment = route.fragment();
                let location = self.window.location();
                if location.hash().unwrap_or_default() == fragment {
                    // No `hashchange` will fire for an unchanged fragment.
                    self.dispatch(Msg::RouteChanged(route));
                } else {
                    let _ = location.set_hash(&fragment);
                }
            }
            Effect::ReplaceRoute(route) => {
                // `replaceState` rewrites the current history entry and
                // fires no `hashchange`: the invitation that was in the
                // address is then in neither the address bar nor Back.
                if let Ok(history) = self.window.history() {
                    let _ =
                        history.replace_state_with_url(&JsValue::NULL, "", Some(&route.fragment()));
                }
            }
            Effect::Copy(text) => {
                // The promise is not awaited: a refused write changes nothing.
                let _ = self.window.navigator().clipboard().write_text(&text);
            }
        }
    }

    fn send(self: &Rc<Self>, tag: Tag, request: Request) {
        let app = Rc::clone(self);
        spawn_local(async move {
            let result = net::perform(&app, &request).await;
            app.dispatch(Msg::Response(tag, result));
        });
    }

    /// Computes the chosen file's SHA-256 with `sha2` (the `RustCrypto` crate), reading
    /// it one slice at a time so that the whole file is never in wasm
    /// memory at once. Returns the digest in hex, or `None` when the file
    /// could not be read or was replaced meanwhile.
    async fn hash_chosen_file(self: &Rc<Self>) -> Option<String> {
        let file = self.chosen_file()?;
        let size = num::whole(file.size());
        let mut hasher = Sha256::new();
        for (start, end) in chunk_ranges(size) {
            let slice = file
                .slice_with_f64_and_f64(num::float(start), num::float(end))
                .ok()?;
            let buffer = JsFuture::from(slice.array_buffer()).await.ok()?;
            let bytes = Uint8Array::new(&buffer).to_vec();
            if u64::try_from(bytes.len()).ok()? != end - start {
                // The file changed on disk while it was being read.
                return None;
            }
            hasher.update(&bytes);
            let same = self
                .file
                .borrow()
                .as_ref()
                .is_some_and(|current| js_sys::Object::is(current, &file));
            if !same {
                return None;
            }
            self.dispatch(Msg::HashProgress(end));
        }
        let mut hex = String::with_capacity(64);
        for byte in hasher.finalize() {
            write!(hex, "{byte:02x}").ok()?;
        }
        Some(hex)
    }

    /// Wraps the kept blob in a new one of the given media type.
    fn retyped(&self, media_type: &str) -> Option<Blob> {
        let blob = self.blob.borrow_mut().take()?;
        let options = BlobPropertyBag::new();
        options.set_type(media_type);
        Blob::new_with_blob_sequence_and_options(&Array::of1(&blob), &options).ok()
    }

    /// Hands the kept blob to the browser to save as `name`.
    ///
    /// The blob is given the type `application/octet-stream` and offered
    /// through a link with the `download` attribute, which makes the browser
    /// save it. It is never navigated to or opened by the page.
    fn save_blob(&self, name: &str) {
        let Some(blob) = self.retyped(SAVE_MEDIA_TYPE) else {
            return;
        };
        let Ok(url) = Url::create_object_url_with_blob(&blob) else {
            return;
        };
        let link: Option<HtmlAnchorElement> = self
            .document
            .create_element("a")
            .ok()
            .and_then(|element| element.dyn_into().ok());
        if let Some(link) = link {
            link.set_href(&url);
            link.set_download(name);
            link.click();
        }
        self.later(SAVE_REVOKE_MS, move || {
            let _ = Url::revoke_object_url(&url);
        });
    }

    /// Makes a `blob:` address for the kept blob as an image of
    /// `media_type`, one of the four the preview allow-list names.
    fn show_image(&self, media_type: &str) {
        let url = self
            .retyped(media_type)
            .and_then(|blob| Url::create_object_url_with_blob(&blob).ok());
        if let Some(old) = self.image_url.replace(url) {
            let _ = Url::revoke_object_url(&old);
        }
    }

    /// Reads at most `limit` bytes of the kept blob as text, and says
    /// whether the blob was longer.
    async fn blob_text(&self, limit: u64) -> (String, bool) {
        let Some(blob) = self.blob.borrow_mut().take() else {
            return (String::new(), false);
        };
        let truncated = num::whole(blob.size()) > limit;
        let head = blob
            .slice_with_f64_and_f64(0.0, num::float(limit))
            .unwrap_or(blob);
        let text = JsFuture::from(head.text())
            .await
            .ok()
            .and_then(|text| text.as_string())
            .unwrap_or_default();
        (text, truncated)
    }
}
