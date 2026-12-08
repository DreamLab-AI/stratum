//! Signing and sending one request.

use js_sys::Uint8Array;
use stratum_node_core::DidNostr;
use stratum_web_core::{
    authorise, Body, EventTemplate, Failure, ReadAs, Reply, Request, NONCE_BYTES,
};
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Blob, Headers, ReferrerPolicy, RequestCache, RequestCredentials, RequestInit, RequestMode,
    RequestRedirect, Response,
};

use crate::app::App;
use crate::{nostr, num};

/// The most read of a refusal's body when the success would have been kept
/// as a blob: enough for the error envelope.
const MAX_REFUSAL_BYTES: u64 = 64 * 1024;

/// Signs `request` (when it is signed), sends it and reads the answer.
///
/// The order is fixed. The URL is built once and that string is signed and
/// fetched. The body's digest is already in the request. The creation time
/// is read immediately before the extension is asked, and a fresh nonce
/// goes into the event. Calls to the extension are made one at a time, so
/// the member sees one prompt at a time; the network is not serialised.
/// The signed event is verified before anything is sent, and it must be
/// signed by the key the core planned the request for: a request that
/// waited while the member changed key in the extension is not sent under
/// the new key. A signed request that names no key is refused before the
/// extension is asked.
///
/// The request itself is sent with no cookies, no cache and no redirect
/// following, to this origin only. It is sent once: nothing here repeats a
/// request, whatever the outcome.
pub(crate) async fn perform(app: &App, request: &Request) -> Result<Reply, Failure> {
    let origin = app.origin();
    let url = request.url(&origin);
    let unreadable = |_| Failure::Unreadable("the browser refused to build the request");

    let headers = Headers::new().map_err(unreadable)?;
    for (name, value) in request.headers() {
        headers.set(name, &value).map_err(unreadable)?;
    }
    if let Some(expected) = request.expected_signer()? {
        let header = sign(app, request, &origin, expected).await?;
        headers.set("Authorization", &header).map_err(unreadable)?;
    }

    let init = RequestInit::new();
    init.set_method(request.method.as_str());
    init.set_headers(&headers);
    init.set_credentials(RequestCredentials::Omit);
    init.set_cache(RequestCache::NoStore);
    init.set_redirect(RequestRedirect::Error);
    init.set_mode(RequestMode::SameOrigin);
    init.set_referrer_policy(ReferrerPolicy::NoReferrer);
    match &request.body {
        Body::None => {}
        Body::Bytes(bytes) => init.set_body(&Uint8Array::from(bytes.as_slice())),
        Body::ChosenFile => {
            let file = app
                .chosen_file()
                .ok_or(Failure::Unreadable("the chosen file is no longer held"))?;
            init.set_body(&file);
        }
    }
    let outgoing = web_sys::Request::new_with_str_and_init(&url, &init).map_err(unreadable)?;

    let _sending = app.working("Sending…");
    let response: Response = JsFuture::from(app.window().fetch_with_request(&outgoing))
        .await
        .map_err(|_| Failure::Network)?
        .dyn_into()
        .map_err(|_| Failure::Network)?;
    read(app, request.read, &response).await
}

/// Asks the extension for a signature over `request` and returns the
/// `Authorization` value, once `stratum-web-core` has verified the event
/// and that `expected`, the key the request was planned for, signed it.
async fn sign(
    app: &App,
    request: &Request,
    origin: &str,
    expected: &DidNostr,
) -> Result<String, Failure> {
    let _turn = app.signing_turn().await;
    let _waiting = app.working("Waiting for PodKey…");
    let provider = nostr::provider(app.window()).ok_or(Failure::NoExtension)?;
    let nonce: [u8; NONCE_BYTES] = app.random();
    // The time is read here, after any wait for an earlier prompt, so the
    // 60-second window starts as late as it can.
    let template =
        EventTemplate::for_request(&request.sign_request(origin), num::now_secs(), &nonce);
    let event = js_sys::JSON::parse(&template.to_json())
        .map_err(|_| Failure::Unreadable("the event could not be handed to the extension"))?;
    let signed = nostr::sign_event(&provider, &event).await?;
    authorise(&template, expected, &signed)
        .map(|authorised| authorised.header)
        .map_err(Failure::BadEvent)
}

/// Reads a header's value.
fn header(response: &Response, name: &str) -> Option<String> {
    response.headers().get(name).ok().flatten()
}

/// Reads a body into memory.
async fn bytes_of(body: Result<js_sys::Promise, JsValue>) -> Result<Vec<u8>, Failure> {
    let buffer = JsFuture::from(body.map_err(|_| Failure::Network)?)
        .await
        .map_err(|_| Failure::Network)?;
    Ok(Uint8Array::new(&buffer).to_vec())
}

/// Reads the answer as far as `read` allows.
async fn read(app: &App, read: ReadAs, response: &Response) -> Result<Reply, Failure> {
    let mut reply = Reply {
        status: response.status(),
        content_type: header(response, "content-type"),
        etag: header(response, "etag"),
        retry_after: header(response, "retry-after"),
        clock_ahead_secs: header(response, "date").and_then(|date| num::clock_ahead_secs(&date)),
        ..Reply::default()
    };
    let declared = header(response, "content-length").and_then(|text| text.parse::<u64>().ok());
    let (limit, keep_blob) = match read {
        ReadAs::Bytes(limit) => (limit, false),
        ReadAs::Blob(limit) if reply.is_success() => (limit, true),
        ReadAs::Blob(_) => (MAX_REFUSAL_BYTES, false),
    };
    if declared.is_some_and(|length| length > limit) {
        // A refusal is still a refusal when its body is too long to read.
        return if reply.is_success() {
            Err(Failure::TooLarge)
        } else {
            Ok(reply)
        };
    }
    if keep_blob {
        let blob: Blob = JsFuture::from(response.blob().map_err(|_| Failure::Network)?)
            .await
            .map_err(|_| Failure::Network)?
            .dyn_into()
            .map_err(|_| Failure::Network)?;
        let size = num::whole(blob.size());
        if size > limit {
            return Err(Failure::TooLarge);
        }
        reply.blob_size = Some(size);
        app.keep_blob(blob);
    } else {
        let body = bytes_of(response.array_buffer()).await?;
        if u64::try_from(body.len()).unwrap_or(u64::MAX) > limit {
            return Err(Failure::TooLarge);
        }
        reply.body = body;
    }
    Ok(reply)
}
