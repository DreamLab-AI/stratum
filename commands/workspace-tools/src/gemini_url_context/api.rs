//! Member-owned Gemini access, deliberately separate from operator credentials.
use crate::network;
use serde_json::{json, Value};

#[derive(Clone, Default, serde::Deserialize)]
pub struct GeminiConfig {
    pub api_key: String,
    pub model: String,
}

impl GeminiConfig {
    pub fn load(path: &str) -> Option<Self> {
        let cfg: Self = crate::member_config::load(path)?;
        let valid = |s: &str| {
            !s.is_empty()
                && s.len() <= 256
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        };
        (valid(&cfg.model) && valid(&cfg.api_key)).then_some(cfg)
    }
}

fn request(
    config: &GeminiConfig,
    prompt: &str,
    urls: &[String],
) -> Option<reqwest::RequestBuilder> {
    if config.api_key.is_empty()
        || !(1..=20).contains(&urls.len())
        || prompt.len() > 65536
        || urls.iter().any(|s| network::public_url(s).is_none())
    {
        return None;
    }
    let mut key = reqwest::header::HeaderValue::from_str(&config.api_key).ok()?;
    key.set_sensitive(true);
    let endpoint = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent",
        config.model
    );
    let text = format!("{prompt}\n\nURLs to analyse:\n{}", urls.join("\n"));
    Some(
        network::client(true)
            .ok()?
            .post(endpoint)
            .header("x-goog-api-key", key)
            .json(&json!({
                "contents":[{"parts":[{"text":text}]}],"tools":[{"url_context":{}}]
            })),
    )
}

pub async fn call_gemini(config: &GeminiConfig, prompt: &str, urls: &[String]) -> Value {
    let Some(request) = request(config, prompt, urls) else {
        return json!({"success":false,"error":"Check member Gemini configuration, prompt size and public HTTPS URLs"});
    };
    let Ok(response) = request.send().await else {
        return json!({"success":false,"error":"Gemini egress failed"});
    };
    let Some(data) = network::read(response)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return json!({"success":false,"error":"Gemini request refused or invalid response"});
    };
    result(config, &data)
}

fn result(config: &GeminiConfig, data: &Value) -> Value {
    let candidate = &data["candidates"][0];
    let text = candidate["content"]["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["thought"] != true)
        .filter_map(|p| p["text"].as_str())
        .collect::<String>();
    if text.trim().is_empty() {
        return json!({"success":false,"error":"No answer from Gemini"});
    }
    let grounding = candidate
        .get("groundingMetadata")
        .cloned()
        .unwrap_or(json!({}));
    let url_metadata = candidate
        .get("urlContextMetadata")
        .cloned()
        .unwrap_or(json!({}));
    let usage = data.get("usageMetadata").cloned().unwrap_or(json!({}));

    json!({
        "success": true,
        "content": text,
        "grounding": grounding,
        "url_metadata": url_metadata,
        "usage": {
            "prompt_tokens": usage.get("promptTokenCount").cloned().unwrap_or(json!(0)),
            "completion_tokens": usage.get("candidatesTokenCount").cloned().unwrap_or(json!(0)),
            "url_content_tokens": usage.get("toolUsePromptTokenCount").cloned().unwrap_or(json!(0)),
            "total_tokens": usage.get("totalTokenCount").cloned().unwrap_or(json!(0)),
        },
        "model": data.get("modelVersion").cloned().unwrap_or(json!(config.model)),
    })
}
/// Format URL retrieval metadata, matching `format_url_metadata()`.
pub fn format_url_metadata(metadata: &Value) -> Vec<Value> {
    metadata
        .get("urlMetadata")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|item| {
            let status = item
                .get("urlRetrievalStatus")
                .and_then(|s| s.as_str())
                .unwrap_or("UNKNOWN")
                .replace("URL_RETRIEVAL_STATUS_", "");
            json!({
                "url": item.get("retrievedUrl").and_then(|u| u.as_str()).unwrap_or(""),
                "status": status,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn member_config_only() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("member");
        let path = file.to_str().unwrap();
        std::fs::write(path, r#"{"api_key":"fake-key","model":"gemini-test"}"#).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(GeminiConfig::load(path).is_none());
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let config = GeminiConfig::load(path).unwrap();
        let link = dir.path().join("link");
        symlink(path, &link).unwrap();
        assert!(GeminiConfig::load(link.to_str().unwrap()).is_none());
        let req = request(&config, "read", &["https://example.org".into()])
            .unwrap()
            .build()
            .unwrap();
        assert!(req.url().query().is_none());
        assert!(req.headers()["x-goog-api-key"].is_sensitive());
        assert!(!format!("{req:?}").contains("fake-key"));
        assert!(request(&config, "read", &["http://localhost".into()]).is_none());
        assert_eq!(
            result(
                &config,
                &json!({"candidates":[{"content":{"parts":[{"thought":true,"text":"hidden"},{"text":"answer"}]}}]})
            )["content"],
            "answer"
        );
    }
    #[test]
    fn format_url_metadata_strips_status_prefix() {
        let metadata = json!({
            "urlMetadata": [
                {"retrievedUrl": "https://example.com", "urlRetrievalStatus": "URL_RETRIEVAL_STATUS_SUCCESS"}
            ]
        });
        assert_eq!(
            format_url_metadata(&metadata),
            vec![json!({"url": "https://example.com", "status": "SUCCESS"})]
        );
    }

    #[test]
    fn format_url_metadata_defaults_when_absent() {
        assert_eq!(format_url_metadata(&json!({})), Vec::<Value>::new());
    }
}
