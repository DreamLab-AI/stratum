//! Fixed workspace bridges. The egress proxy enforces destination grants and DNS policy.
use reqwest::{Client, Response, Url};
use std::time::Duration;

pub fn public_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    let host = url.domain()?;
    (raw.len() <= 8192
        && !raw.chars().any(char::is_whitespace)
        && url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.fragment().is_none()
        && host.contains('.')
        && ![".local", ".localhost", ".internal", "."]
            .iter()
            .any(|suffix| host.ends_with(suffix)))
    .then_some(url)
}
pub fn client(external: bool) -> reqwest::Result<Client> {
    let mut builder = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(90))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never());
    if external {
        builder = builder.proxy(reqwest::Proxy::all("http://127.0.0.1:8118")?);
    }
    builder.build()
}
pub async fn read(mut response: Response) -> Result<Vec<u8>, &'static str> {
    if !response.status().is_success() {
        return Err("Request refused or redirected");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "Response interrupted")? {
        if bytes.len() + chunk.len() > 4 * 1024 * 1024 {
            return Err("Response exceeds 4 MiB");
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_unsafe_urls() {
        for raw in [
            "http://example.org",
            "https://localhost",
            "https://127.0.0.1",
            "https://[::1]",
            "https://key@example.org",
            "https://host.local",
            "https://example.org:8443",
            "https://example.org/\nsecond",
        ] {
            assert!(public_url(raw).is_none());
        }
        assert!(public_url("https://www.example.org/page").is_some());
    }
    #[tokio::test]
    async fn local_fixture_rejects_redirect_and_large_body() {
        use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        for (route, response) in [
            (
                "/redirect",
                ResponseTemplate::new(302).insert_header("Location", "/ok"),
            ),
            (
                "/large",
                ResponseTemplate::new(200).set_body_bytes(vec![0; 4194305]),
            ),
            ("/ok", ResponseTemplate::new(200).set_body_string("ok")),
        ] {
            Mock::given(path(route))
                .respond_with(response)
                .mount(&server)
                .await;
            let response = client(false)
                .unwrap()
                .get(format!("{}{route}", server.uri()))
                .send()
                .await
                .unwrap();
            assert_eq!(read(response).await.is_ok(), route == "/ok");
        }
    }
}
