//! Single request per connection. The broker must see only the controller.
//! Do not retry unknown outcomes, log payloads or forward broker diagnostics.
use serde_json::Value;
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
    socket.take(16385).read_to_end(&mut bytes).await.ok()?;
    if bytes.len() > 16384 {
        return None;
    }
    let result: Value = serde_json::from_slice(&bytes).ok()?;
    if result["dispatch"] != value["dispatch"] || !result["output"].is_object() {
        return None;
    }
    result.get("output").cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::net::UnixListener;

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
