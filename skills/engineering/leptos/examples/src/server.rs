//! references/fullstack.md: server functions, encodings, errors, extractors.

use leptos::prelude::*;
use serde::{Deserialize, Serialize};
use server_fn::codec::{Cbor, GetUrl, Json, JsonEncoding, PostUrl};

/// The defaults: arguments as a URL-encoded POST body, the result as JSON,
/// at a path made of the prefix `/api`, the function name and a hash.
#[server]
pub async fn add_note(text: String) -> Result<i64, ServerFnError> {
    Ok(text.len() as i64)
}

/// The same defaults written out, with a fixed path: `/api/notes/save`.
#[server(
    name = SaveNote,
    prefix = "/api",
    endpoint = "notes/save",
    input = PostUrl,
    output = Json
)]
pub async fn save_note(text: String) -> Result<(), ServerFnError> {
    let _ = text;
    Ok(())
}

/// Arguments in the query string of a GET request.
#[server(input = GetUrl, output = Json)]
pub async fn search(query: String, page: u32) -> Result<Vec<String>, ServerFnError> {
    Ok(vec![format!("{query} {page}")])
}

/// A binary encoding. Needs the `cbor` feature of `leptos`.
#[server(input = Cbor, output = Cbor)]
pub async fn double_all(numbers: Vec<i64>) -> Result<Vec<i64>, ServerFnError> {
    Ok(numbers.into_iter().map(|n| n * 2).collect())
}

/// An error type of the application's own. From 0.8 a server function may
/// return any error that implements `FromServerFnError`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub enum NoteError {
    NotFound,
    NotAllowed,
    Transport(String),
}

impl FromServerFnError for NoteError {
    type Encoder = JsonEncoding;

    fn from_server_fn_error(value: ServerFnErrorErr) -> Self {
        NoteError::Transport(value.to_string())
    }
}

#[server]
pub async fn read_note(id: i64) -> Result<String, NoteError> {
    if id == 1 {
        Ok(String::from("first"))
    } else {
        Err(NoteError::NotFound)
    }
}

/// Reads the request's headers with an Axum extractor. `extract` returns
/// `ServerFnErrorErr`, which `?` converts to `ServerFnError`.
#[server]
pub async fn user_agent() -> Result<Option<String>, ServerFnError> {
    use axum::http::{header::USER_AGENT, HeaderMap};

    let headers: HeaderMap = leptos_axum::extract().await?;
    Ok(headers
        .get(USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned))
}

/// The same extractor with an error type of the application's own.
#[server]
pub async fn has_user_agent() -> Result<bool, NoteError> {
    use axum::http::{header::USER_AGENT, HeaderMap};

    let headers: HeaderMap = leptos_axum::extract()
        .await
        .map_err(NoteError::from_server_fn_error)?;
    Ok(headers.contains_key(USER_AGENT))
}

/// Sets a redirect on the response. With `<ActionForm>` and no WebAssembly
/// the browser follows it as an ordinary form post.
#[server]
pub async fn add_then_list(text: String) -> Result<(), ServerFnError> {
    let _ = text;
    leptos_axum::redirect("/notes");
    Ok(())
}

/// Code that exists only in the server build.
#[cfg(feature = "ssr")]
pub mod server_only {
    pub fn secret_from_environment() -> Option<String> {
        std::env::var("EXAMPLE_SECRET").ok()
    }
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;

    // Under `ssr` a server function is an ordinary async function.
    #[tokio::test]
    async fn bodies_run_as_plain_functions() {
        assert_eq!(add_note("four".into()).await, Ok(4));
        assert_eq!(double_all(vec![1, 2]).await, Ok(vec![2, 4]));
        assert_eq!(read_note(1).await, Ok("first".into()));
        assert_eq!(read_note(2).await, Err(NoteError::NotFound));
    }

    // `extract` reads the request head that the integration puts in context.
    #[tokio::test]
    async fn the_extractor_reads_the_request_in_context() {
        let owner = Owner::new();
        owner.set();
        let (parts, ()) = axum::http::Request::builder()
            .header("user-agent", "example/1")
            .body(())
            .unwrap()
            .into_parts();
        provide_context(parts);
        assert_eq!(user_agent().await, Ok(Some("example/1".into())));
        assert_eq!(has_user_agent().await, Ok(true));
    }

    // Outside a request there is nothing to extract from.
    #[tokio::test]
    async fn the_extractor_fails_without_a_request() {
        let owner = Owner::new();
        owner.set();
        assert!(user_agent().await.is_err());
        assert!(matches!(has_user_agent().await, Err(NoteError::Transport(_))));
    }

    #[test]
    fn paths() {
        use server_fn::ServerFn;
        assert_eq!(SaveNote::PATH, "/api/notes/save");
        assert!(AddNote::PATH.starts_with("/api/add_note"));
        assert_ne!(AddNote::PATH, "/api/add_note");
    }
}
