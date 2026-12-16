//! Single request per connection. The broker must see only the controller.
//! Do not retry unknown outcomes, log payloads or forward broker diagnostics.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::Value;

fn response_limit(call: &Value) -> u64 {
    if call["request"]["stratum_provider"]["response_type"] == "audio/wav" {
        512 * 1024
    } else {
        16 * 1024
    }
}
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

pub(super) async fn request(path: &Path, value: &Value) -> Option<Value> {
    tokio::time::timeout(Duration::from_secs(4), exchange(path, value))
        .await
        .ok()
        .flatten()
}

async fn exchange(path: &Path, value: &Value) -> Option<Value> {
    let mut socket = UnixStream::connect(path).await.ok()?;
    let input = serde_json::to_vec(value).ok()?;
    socket.write_all(&input).await.ok()?;
    socket.shutdown().await.ok()?;
    let mut bytes = Vec::new();
    let limit = response_limit(value);
    socket.take(limit + 1).read_to_end(&mut bytes).await.ok()?;
    if u64::try_from(bytes.len()).ok()? > limit {
        return None;
    }
    let result: Value = serde_json::from_slice(&bytes).ok()?;
    if result["dispatch"] != value["dispatch"] || !result["output"].is_object() {
        return None;
    }
    let output = result.get("output")?;
    if value["request"]["stratum_provider"]["response_type"] == "audio/wav" {
        if output.as_object()?.len() != 2 || output["mimeType"] != "audio/wav" {
            return None;
        }
        let wav = STANDARD.decode(output["data"].as_str()?).ok()?;
        if !wav.starts_with(b"RIFF") || wav.get(8..12)? != b"WAVE" || wav.len() <= 44 {
            return None;
        }
    }
    Some(output.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::net::UnixListener;

    #[tokio::test]
    async fn larger_audio_requires_signed_opt_in_and_matching_reply() {
        let dir = tempfile::tempdir_in("/tmp").expect("test directory");
        let path = dir.path().join("test.sock");
        let listener = UnixListener::bind(&path).expect("listen");
        let mut wav = b"RIFF....WAVE".to_vec();
        wav.resize(384_044, 0);
        let valid = json!({"mimeType":"audio/wav","data":STANDARD.encode(&wav)});
        for (mime, output, accept) in [
            ("audio/wav", valid.clone(), true),
            ("text/plain", valid, false),
            (
                "audio/wav",
                json!({"mimeType":"audio/wav","data":"!"}),
                false,
            ),
            (
                "audio/wav",
                json!({"mimeType":"audio/wav","data":STANDARD.encode(b"not a wave")}),
                false,
            ),
            (
                "audio/wav",
                json!({"mimeType":"audio/wav","data":STANDARD.encode(vec![0;400_000])}),
                false,
            ),
            ("audio/wav", json!({"text":"other"}), false),
        ] {
            let call =
                json!({"dispatch":"a","request":{"stratum_provider":{"response_type":mime}}});
            let answer = async {
                let (mut peer, _) = listener.accept().await.expect("accept");
                let mut buf = Vec::new();
                peer.read_to_end(&mut buf).await.expect("request");
                let reply = json!({"dispatch":"a","output":output});
                let _ = peer.write_all(reply.to_string().as_bytes()).await;
            };
            let (result, ()) = tokio::join!(request(&path, &call), answer);
            assert_eq!(result.is_some(), accept);
        }
    }

    #[tokio::test]
    async fn rejects_unavailable_malformed_misbound_and_oversized_answers() {
        let dir = tempfile::tempdir_in("/tmp").expect("test directory");
        let path = dir.path().join("test.sock");
        let call = json!({"dispatch":"a"});
        assert!(request(&path, &call).await.is_none(), "absent broker");
        let listener = UnixListener::bind(&path).expect("listen");
        for response in [
            json!({"dispatch":"b","output":{}}),
            json!({"dispatch":"a","output":null}),
            json!({"dispatch":"a","output":{"x":"a".repeat(17000)}}),
        ] {
            let answer = async {
                let (mut peer, _) = listener.accept().await.expect("accept");
                let mut bytes = Vec::new();
                peer.read_to_end(&mut bytes).await.expect("read");
                assert_eq!(bytes, call.to_string().as_bytes(), "request body");
                let _ = peer.write_all(response.to_string().as_bytes()).await;
            };
            let (result, ()) = tokio::join!(request(&path, &call), answer);
            assert!(result.is_none(), "invalid response accepted");
        }
    }
}
