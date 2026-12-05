//! The control routes under `/_fake/v1/`, for tests. They are not part of
//! the Docker API, are never recorded, and are not version-prefixed.

use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::docker::{error, json_answer};
use crate::engine::{Behaviour, Engine, HoldPoint, Injection, Release};

/// The prefix of every control route.
pub(crate) const PREFIX: &str = "/_fake/v1/";

/// The body of `POST /_fake/v1/release`.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ReleaseRequest {
    /// The point to release; every point if absent.
    point: Option<HoldPoint>,
    /// Let the requests go without their effect (503).
    abort: bool,
}

/// One control request; `rest` is the path after [`PREFIX`].
pub(crate) async fn handle(engine: &Engine, method: &Method, rest: &str, body: &[u8]) -> Response {
    match (method.as_str(), rest) {
        ("GET", "requests") => {
            let requests = engine.lock().requests.clone();
            json_answer(StatusCode::OK, &json!({ "requests": requests }))
        }
        ("DELETE", "requests") => {
            engine.lock().requests.clear();
            json_answer(StatusCode::OK, &json!({}))
        }
        ("GET", "behaviour") => json_answer(StatusCode::OK, &json!(engine.behaviour())),
        ("PUT", "behaviour") => match serde_json::from_slice::<Behaviour>(body) {
            Ok(behaviour) => {
                engine.set_behaviour(behaviour);
                json_answer(StatusCode::OK, &json!(engine.behaviour()))
            }
            Err(err) => error(StatusCode::BAD_REQUEST, &format!("behaviour: {err}")),
        },
        ("GET", "containers") => json_answer(
            StatusCode::OK,
            &json!({ "containers": engine.container_views() }),
        ),
        ("GET", "held") => json_answer(StatusCode::OK, &json!({ "held": engine.held() })),
        ("POST", "release") => {
            let request = if body.is_empty() {
                Ok(ReleaseRequest::default())
            } else {
                serde_json::from_slice::<ReleaseRequest>(body)
            };
            match request {
                Ok(request) => {
                    let how = if request.abort {
                        Release::Abort
                    } else {
                        Release::Proceed
                    };
                    let released = engine.release(request.point, how);
                    json_answer(StatusCode::OK, &json!({ "released": released }))
                }
                Err(err) => error(StatusCode::BAD_REQUEST, &format!("release: {err}")),
            }
        }
        ("POST", "inject-env") => match serde_json::from_slice::<Injection>(body) {
            Ok(injection) => match injection.problem() {
                None => {
                    let waiting = engine.inject_env(injection);
                    json_answer(StatusCode::OK, &json!({ "waiting": waiting }))
                }
                Some(problem) => error(StatusCode::BAD_REQUEST, &format!("inject-env: {problem}")),
            },
            Err(err) => error(StatusCode::BAD_REQUEST, &format!("inject-env: {err}")),
        },
        ("POST", "daemon-restart") => {
            let ended: Vec<Value> = engine
                .daemon_restart()
                .await
                .into_iter()
                .map(Value::String)
                .collect();
            json_answer(StatusCode::OK, &json!({ "ended": ended }))
        }
        _ => error(
            StatusCode::NOT_FOUND,
            &format!("no control route {method} {PREFIX}{rest}"),
        ),
    }
}
