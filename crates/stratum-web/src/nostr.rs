//! The NIP-07 extension: `window.nostr`.
//!
//! The page holds no key. It asks the extension for the public key once and
//! for one signature per request, and treats what comes back as untrusted:
//! `stratum-web-core` verifies every signed event before it is sent.

use js_sys::{Function, Promise, Reflect};
use stratum_web_core::{Failure, KeyRefusal};
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::JsFuture;

/// The longest text kept from an extension's error.
const MAX_REFUSAL_TEXT: usize = 200;

/// Returns `window.nostr` when an extension has put an object there.
pub(crate) fn provider(window: &web_sys::Window) -> Option<JsValue> {
    let nostr = Reflect::get(window, &JsValue::from_str("nostr")).ok()?;
    nostr.is_object().then_some(nostr)
}

/// Calls a method of the extension and waits for its answer. A method that
/// is missing, throws or rejects is an error carrying the extension's text.
async fn call(
    provider: &JsValue,
    method: &str,
    argument: Option<&JsValue>,
) -> Result<JsValue, String> {
    let function: Function = Reflect::get(provider, &JsValue::from_str(method))
        .ok()
        .and_then(|value| value.dyn_into().ok())
        .ok_or_else(|| format!("the extension has no {method}"))?;
    let returned = match argument {
        Some(argument) => function.call1(provider, argument),
        None => function.call0(provider),
    }
    .map_err(|err| text_of(&err))?;
    // `resolve` accepts a promise or a plain value alike.
    JsFuture::from(Promise::resolve(&returned))
        .await
        .map_err(|err| text_of(&err))
}

/// The words of a thrown value: an `Error`'s message, or a string.
fn text_of(err: &JsValue) -> String {
    let text = err
        .dyn_ref::<js_sys::Error>()
        .map(|error| String::from(error.message()))
        .or_else(|| err.as_string())
        .unwrap_or_default();
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_REFUSAL_TEXT)
        .collect()
}

/// Reads an extension's refusal: one that says it is locked, or any other.
fn refusal(text: &str) -> KeyRefusal {
    if text.to_ascii_lowercase().contains("locked") {
        KeyRefusal::Locked
    } else {
        KeyRefusal::Declined
    }
}

/// Asks the extension for the public key, as 64 hex digits.
pub(crate) async fn public_key(provider: &JsValue) -> Result<String, (KeyRefusal, String)> {
    match call(provider, "getPublicKey", None).await {
        Ok(value) => value
            .as_string()
            .ok_or_else(|| (KeyRefusal::Declined, String::new())),
        Err(text) => Err((refusal(&text), text)),
    }
}

/// Asks the extension to sign `event` and returns what it gave back, as
/// JSON text for `stratum-web-core` to verify.
pub(crate) async fn sign_event(provider: &JsValue, event: &JsValue) -> Result<String, Failure> {
    let signed = call(provider, "signEvent", Some(event))
        .await
        .map_err(|text| match refusal(&text) {
            KeyRefusal::Locked => Failure::Locked(text),
            KeyRefusal::Declined => Failure::Declined(text),
        })?;
    js_sys::JSON::stringify(&signed)
        .ok()
        .and_then(|text| text.as_string())
        .ok_or_else(|| Failure::Declined("the extension returned no event".to_owned()))
}
