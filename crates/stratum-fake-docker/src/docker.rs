//! The Docker Engine API subset: routing, request checks and answers in
//! the shapes `bollard` 0.22 decodes.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::to_bytes;
use axum::extract::{Query, Request, State};
use axum::http::{header, Method, StatusCode};
use axum::response::{IntoResponse as _, Response};
use rustix::process::Signal;
use serde_json::{json, Map, Value};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::control;
use crate::engine::{
    random_id, status_text, ActError, BindSources, Container, Engine, Force, HoldPoint, Lookup,
    Phase, Release, StartError,
};
use crate::options::ImageSpec;

/// The largest request body read.
const MAX_BODY: usize = 1 << 20;

/// A JSON answer.
pub(crate) fn json_answer(status: StatusCode, value: &Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        value.to_string(),
    )
        .into_response()
}

/// The daemon's error answer: `{"message": ...}`.
pub(crate) fn error(status: StatusCode, message: &str) -> Response {
    json_answer(status, &json!({ "message": message }))
}

/// An answer with no body.
fn empty(status: StatusCode) -> Response {
    status.into_response()
}

/// RFC 3339 text of `at`, or the daemon's zero time.
fn timestamp(at: Option<OffsetDateTime>) -> String {
    at.and_then(|at| at.format(&Rfc3339).ok())
        .unwrap_or_else(|| "0001-01-01T00:00:00Z".to_owned())
}

/// `path` without a leading `/vN.M` version prefix.
pub(crate) fn strip_version(path: &str) -> &str {
    let Some(rest) = path.strip_prefix("/v") else {
        return path;
    };
    let end = rest.find('/').unwrap_or(rest.len());
    let (version, tail) = rest.split_at(end);
    let numeric = version.split_once('.').is_some_and(|(major, minor)| {
        !major.is_empty()
            && !minor.is_empty()
            && major.bytes().all(|b| b.is_ascii_digit())
            && minor.bytes().all(|b| b.is_ascii_digit())
    });
    if numeric && !tail.is_empty() {
        tail
    } else {
        path
    }
}

/// The first value of query parameter `key`.
fn param<'q>(query: &'q [(String, String)], key: &str) -> Option<&'q str> {
    query
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

/// Whether boolean query parameter `key` is set (`1` or `true`).
fn flag(query: &[(String, String)], key: &str) -> bool {
    matches!(param(query, key), Some("1" | "true" | "True"))
}

/// The answer for a container reference that resolved to nothing.
fn lookup_error(lookup: &Lookup, reference: &str) -> Response {
    match lookup {
        Lookup::NoSuch => error(
            StatusCode::NOT_FOUND,
            &format!("No such container: {reference}"),
        ),
        Lookup::Ambiguous => error(
            StatusCode::BAD_REQUEST,
            &format!("multiple IDs found with provided prefix: {reference}"),
        ),
    }
}

/// The signal a `signal` query value names.
fn parse_signal(text: &str) -> Option<Signal> {
    let name = text.strip_prefix("SIG").unwrap_or(text);
    Some(match name {
        "HUP" | "1" => Signal::HUP,
        "INT" | "2" => Signal::INT,
        "QUIT" | "3" => Signal::QUIT,
        "KILL" | "9" => Signal::KILL,
        "USR1" | "10" => Signal::USR1,
        "USR2" | "12" => Signal::USR2,
        "TERM" | "15" => Signal::TERM,
        "CONT" | "18" => Signal::CONT,
        "STOP" | "19" => Signal::STOP,
        _ => return None,
    })
}

/// Every request: control routes go to [`control`]; everything else is
/// recorded, logged by method and path (never its body), and answered.
pub(crate) async fn dispatch(State(engine): State<Arc<Engine>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let Ok(bytes) = to_bytes(body, MAX_BODY).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
    };
    if let Some(rest) = path.strip_prefix(control::PREFIX) {
        return control::handle(&engine, &parts.method, rest, &bytes).await;
    }
    let query: Vec<(String, String)> = match Query::try_from_uri(&parts.uri) {
        Ok(Query(query)) => query,
        Err(_) => return error(StatusCode::BAD_REQUEST, "malformed query string"),
    };
    let body: Option<Value> = if bytes.is_empty() {
        None
    } else {
        match serde_json::from_slice(&bytes) {
            Ok(value) => Some(value),
            Err(err) => {
                return error(
                    StatusCode::BAD_REQUEST,
                    &format!("invalid JSON body: {err}"),
                )
            }
        }
    };
    let route = strip_version(&path).to_owned();
    let seq = engine.record(
        parts.method.as_str(),
        &path,
        &route,
        query.clone(),
        body.as_ref(),
    );
    let answer = route_request(&engine, &parts.method, &route, &query, body).await;
    let status = answer.status().as_u16();
    engine.answered(seq, status);
    let _ = writeln!(
        std::io::stderr(),
        "stratum-fake-docker {} {path} -> {status}",
        parts.method
    );
    answer
}

/// Routes one Docker API request.
async fn route_request(
    engine: &Arc<Engine>,
    method: &Method,
    route: &str,
    query: &[(String, String)],
    body: Option<Value>,
) -> Response {
    let segments: Vec<&str> = route.trim_start_matches('/').split('/').collect();
    match (method.as_str(), segments.as_slice()) {
        ("GET", ["info"]) => info(engine),
        ("GET", ["images", "json"]) => list_images(engine),
        ("GET", ["images", reference @ .., "json"]) if !reference.is_empty() => {
            inspect_image(engine, &reference.join("/"))
        }
        ("POST", ["containers", "create"]) => create(engine, query, body).await,
        ("GET", ["containers", "json"]) => list_containers(engine, query),
        ("GET", ["containers", reference, "json"]) => inspect_container(engine, reference),
        ("POST", ["containers", reference, "start"]) => start(engine, reference).await,
        ("POST", ["containers", reference, "stop"]) => stop(engine, reference, query).await,
        ("POST", ["containers", reference, "kill"]) => kill(engine, reference, query).await,
        ("DELETE", ["containers", reference]) => {
            let force = if flag(query, "force") {
                Force::Yes
            } else {
                Force::No
            };
            match engine.remove(reference, force).await {
                Ok(()) => empty(StatusCode::NO_CONTENT),
                Err(err) => act_error(&err, reference),
            }
        }
        _ => error(
            StatusCode::NOT_IMPLEMENTED,
            &format!("stratum-fake-docker does not implement {method} {route}"),
        ),
    }
}

/// `GET /info`.
fn info(engine: &Engine) -> Response {
    let state = engine.lock();
    let count = |phase: Phase| state.containers.iter().filter(|c| c.phase == phase).count();
    let facts = &state.behaviour.info;
    json_answer(
        StatusCode::OK,
        &json!({
            "ID": state.daemon_id,
            "Containers": state.containers.len(),
            "ContainersRunning": count(Phase::Running),
            "ContainersPaused": 0,
            "ContainersStopped": count(Phase::Exited) + count(Phase::Created),
            "Images": engine.images.len(),
            "Driver": "overlayfs",
            "DockerRootDir": engine.state_dir,
            "LoggingDriver": "json-file",
            "CgroupDriver": facts.cgroup_driver,
            "CgroupVersion": facts.cgroup_version,
            "KernelVersion": "fake",
            "OperatingSystem": "stratum-fake-docker",
            "OSType": "linux",
            "Architecture": std::env::consts::ARCH,
            "Name": "stratum-fake-docker",
            "ServerVersion": facts.server_version,
            "LiveRestoreEnabled": facts.live_restore,
            "SecurityOptions": facts.security_options,
        }),
    )
}

/// An image's configuration as `inspect` shows it.
fn image_config(image: &ImageSpec) -> Value {
    let volumes: Map<String, Value> = image
        .volumes
        .iter()
        .map(|volume| (volume.clone(), json!({})))
        .collect();
    json!({
        "User": "",
        "Env": [],
        "Cmd": image.args,
        "Entrypoint": [image.binary],
        "Volumes": if volumes.is_empty() { Value::Null } else { Value::Object(volumes) },
        "WorkingDir": "",
        "Labels": {},
    })
}

/// `GET /images/json`.
fn list_images(engine: &Engine) -> Response {
    let images: Vec<Value> = engine
        .images
        .values()
        .map(|image| {
            json!({
                "Id": image.id(),
                "ParentId": "",
                "RepoTags": [],
                "RepoDigests": [],
                "Created": 0,
                "Size": 0,
                "SharedSize": -1,
                "Labels": {},
                "Containers": -1,
            })
        })
        .collect();
    json_answer(StatusCode::OK, &Value::Array(images))
}

/// `GET /images/{reference}/json`.
fn inspect_image(engine: &Engine, reference: &str) -> Response {
    let Some(image) = engine.image(reference) else {
        return error(
            StatusCode::NOT_FOUND,
            &format!("No such image: {reference}"),
        );
    };
    json_answer(
        StatusCode::OK,
        &json!({
            "Id": image.id(),
            "RepoTags": [],
            "RepoDigests": [],
            "Created": "1970-01-01T00:00:00Z",
            "Config": image_config(image),
            "Architecture": std::env::consts::ARCH,
            "Os": "linux",
            "Size": 0,
            "RootFS": { "Type": "layers", "Layers": [] },
        }),
    )
}

/// Whether `name` is a container name the daemon accepts.
fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        && name.len() >= 2
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// A checked create: the mounts as `inspect` will show them, and the
/// bind sources the process is told about.
#[derive(Debug)]
struct CheckedMounts {
    mounts: Vec<Value>,
    sources: BindSources,
}

/// Checks `HostConfig` as the rootless daemon would, plus the fake's own
/// refusal of `Binds`: a bind source must exist, whether it is a directory
/// or a file (a `Binds` entry would have the daemon create a missing one
/// as a directory).
fn check_host_config(
    engine: &Engine,
    host: &Value,
    image: &ImageSpec,
) -> Result<CheckedMounts, String> {
    if host
        .get("Binds")
        .and_then(Value::as_array)
        .is_some_and(|binds| !binds.is_empty())
    {
        return Err(
            "stratum-fake-docker refuses HostConfig.Binds: with Binds a rootless daemon creates \
             a missing source directory; use HostConfig.Mounts"
                .to_owned(),
        );
    }
    let memory = host.get("Memory").and_then(Value::as_i64).unwrap_or(0);
    let swap = host.get("MemorySwap").and_then(Value::as_i64).unwrap_or(0);
    if memory > 0 && swap > 0 && swap < memory {
        return Err(
            "Minimum memoryswap limit should be larger than memory limit, see usage".to_owned(),
        );
    }
    let mut checked = CheckedMounts {
        mounts: Vec::new(),
        sources: BindSources::default(),
    };
    let empty = Vec::new();
    let requested = match host.get("Mounts") {
        None | Some(Value::Null) => &empty,
        Some(Value::Array(mounts)) => mounts,
        Some(_) => return Err("HostConfig.Mounts is not an array".to_owned()),
    };
    let mut targets = Vec::new();
    for mount in requested {
        let kind = mount["Type"].as_str().unwrap_or_default();
        let target = mount["Target"]
            .as_str()
            .filter(|target| target.starts_with('/'))
            .ok_or_else(|| "invalid mount config: Target must be an absolute path".to_owned())?;
        let read_only = mount["ReadOnly"].as_bool().unwrap_or(false);
        let shown = match kind {
            "bind" => {
                let source = mount["Source"].as_str().unwrap_or_default();
                if !source.starts_with('/') || !Path::new(source).exists() {
                    return Err(format!(
                        "invalid mount config for type \"bind\": bind source path does not exist: {source}"
                    ));
                }
                checked.sources.note(target, source);
                json!({ "Type": "bind", "Source": source, "Destination": target,
                        "Mode": "", "RW": !read_only, "Propagation": "rprivate" })
            }
            "volume" => volume_mount(
                engine,
                target,
                if read_only {
                    Writable::No
                } else {
                    Writable::Yes
                },
            ),
            "tmpfs" => json!({ "Type": "tmpfs", "Source": "", "Destination": target,
                               "Mode": "", "RW": !read_only, "Propagation": "" }),
            other => {
                return Err(format!(
                    "invalid mount config: mount type unknown: {other:?}"
                ))
            }
        };
        targets.push(target.to_owned());
        checked.mounts.push(shown);
    }
    // A volume the image declares and no mount covers becomes an anonymous,
    // writable volume, as on the daemon.
    for volume in &image.volumes {
        if !targets.contains(volume) {
            checked
                .mounts
                .push(volume_mount(engine, volume, Writable::Yes));
        }
    }
    Ok(checked)
}

/// Whether a volume is mounted writable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Writable {
    Yes,
    No,
}

/// An anonymous volume mounted at `target`.
fn volume_mount(engine: &Engine, target: &str, writable: Writable) -> Value {
    let name = random_id();
    let source = engine.state_dir.join("volumes").join(&name).join("_data");
    let _ = std::fs::create_dir_all(&source);
    json!({ "Type": "volume", "Name": name, "Source": source, "Destination": target,
            "Driver": "local", "Mode": "z", "RW": writable == Writable::Yes, "Propagation": "" })
}

/// `POST /containers/create`. The work runs in its own task, so a delayed
/// or held create still takes effect after its caller has gone.
async fn create(engine: &Arc<Engine>, query: &[(String, String)], body: Option<Value>) -> Response {
    let Some(Value::Object(body)) = body else {
        return error(
            StatusCode::BAD_REQUEST,
            "config cannot be empty in order to create a container",
        );
    };
    let name = match param(query, "name") {
        Some(name) if !name.is_empty() => name.strip_prefix('/').unwrap_or(name).to_owned(),
        _ => format!("fake_{}", &random_id()[..12]),
    };
    let engine = Arc::clone(engine);
    let task = tokio::spawn(async move { create_effect(&engine, name, body).await });
    task.await
        .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "create task failed"))
}

/// The create itself, with its delay and hold points.
async fn create_effect(engine: &Arc<Engine>, name: String, body: Map<String, Value>) -> Response {
    let delay = engine.behaviour().create_delay_ms;
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay)).await;
    }
    if engine.hold(HoldPoint::CreateBefore, &name).await == Release::Abort {
        return error(StatusCode::SERVICE_UNAVAILABLE, "the daemon is restarting");
    }
    if !valid_name(&name) {
        return error(
            StatusCode::BAD_REQUEST,
            &format!("Invalid container name ({name}), only [a-zA-Z0-9][a-zA-Z0-9_.-] are allowed"),
        );
    }
    let reference = body
        .get("Image")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(image) = engine.image(reference) else {
        return error(
            StatusCode::NOT_FOUND,
            &format!("No such image: {reference}"),
        );
    };
    let host = body.get("HostConfig").cloned().unwrap_or(Value::Null);
    let checked = match check_host_config(engine, &host, image) {
        Ok(checked) => checked,
        Err(message) => return error(StatusCode::BAD_REQUEST, &message),
    };
    let id = match engine.insert(&name, image, &body, checked.mounts, checked.sources) {
        Ok(id) => id,
        Err(message) if message.starts_with("Conflict.") => {
            return error(StatusCode::CONFLICT, &message)
        }
        Err(message) => return error(StatusCode::INTERNAL_SERVER_ERROR, &message),
    };
    if engine.hold(HoldPoint::CreateAfter, &name).await == Release::Abort {
        return error(StatusCode::SERVICE_UNAVAILABLE, "the daemon is restarting");
    }
    json_answer(StatusCode::CREATED, &json!({ "Id": id, "Warnings": [] }))
}

/// `POST /containers/{reference}/start`, in its own task like a create.
async fn start(engine: &Arc<Engine>, reference: &str) -> Response {
    let engine = Arc::clone(engine);
    let reference = reference.to_owned();
    let task = tokio::spawn(async move {
        let delay = engine.behaviour().start_delay_ms;
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if engine.hold(HoldPoint::StartBefore, &reference).await == Release::Abort {
            return error(StatusCode::SERVICE_UNAVAILABLE, "the daemon is restarting");
        }
        match engine.start(&reference) {
            Ok(()) => {}
            Err(StartError::AlreadyRunning) => return empty(StatusCode::NOT_MODIFIED),
            Err(StartError::NoSuch(lookup)) => return lookup_error(&lookup, &reference),
            Err(StartError::Refused(message)) => return error(StatusCode::BAD_REQUEST, &message),
        }
        if engine.hold(HoldPoint::StartAfter, &reference).await == Release::Abort {
            return error(StatusCode::SERVICE_UNAVAILABLE, "the daemon is restarting");
        }
        empty(StatusCode::NO_CONTENT)
    });
    task.await
        .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "start task failed"))
}

/// The answer for a refused stop, kill or remove.
fn act_error(err: &ActError, reference: &str) -> Response {
    match err {
        ActError::NoSuch(lookup) => lookup_error(lookup, reference),
        ActError::NotRunning(id) => error(
            StatusCode::CONFLICT,
            &format!("Cannot kill container: {reference}: Container {id} is not running"),
        ),
        ActError::Running(id) => error(
            StatusCode::CONFLICT,
            &format!(
                "cannot remove container \"{reference}\": container is running: \
                 stop the container before removing or force remove ({id})"
            ),
        ),
    }
}

/// `POST /containers/{reference}/stop?t=&signal=`.
async fn stop(engine: &Engine, reference: &str, query: &[(String, String)]) -> Response {
    let signal = match param(query, "signal") {
        Some(text) => match parse_signal(text) {
            Some(signal) => Some(signal),
            None => return error(StatusCode::BAD_REQUEST, &format!("invalid signal: {text}")),
        },
        None => None,
    };
    let grace = param(query, "t")
        .and_then(|t| t.parse::<i64>().ok())
        .map(|t| Duration::from_secs(u64::try_from(t).unwrap_or(u64::MAX / 4)));
    match engine.stop(reference, signal, grace).await {
        Ok(true) => empty(StatusCode::NO_CONTENT),
        Ok(false) => empty(StatusCode::NOT_MODIFIED),
        Err(err) => act_error(&err, reference),
    }
}

/// `POST /containers/{reference}/kill?signal=`.
async fn kill(engine: &Engine, reference: &str, query: &[(String, String)]) -> Response {
    let text = param(query, "signal")
        .filter(|s| !s.is_empty())
        .unwrap_or("SIGKILL");
    let Some(signal) = parse_signal(text) else {
        return error(StatusCode::BAD_REQUEST, &format!("invalid signal: {text}"));
    };
    match engine.kill(reference, signal).await {
        Ok(()) => empty(StatusCode::NO_CONTENT),
        Err(err) => act_error(&err, reference),
    }
}

/// The `filters` of a list: `{"key": ["v", ...]}` or the older
/// `{"key": {"v": true}}`.
fn parse_filters(text: &str) -> Result<BTreeMap<String, Vec<String>>, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|err| format!("invalid filter: {err}"))?;
    let Value::Object(map) = value else {
        return Err("invalid filter: not an object".to_owned());
    };
    let mut filters = BTreeMap::new();
    for (key, values) in map {
        let values: Vec<String> = match values {
            Value::Array(items) => items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            Value::Object(items) => items.keys().cloned().collect(),
            _ => return Err(format!("invalid filter '{key}'")),
        };
        filters.insert(key, values);
    }
    Ok(filters)
}

/// Whether `container` passes every filter (each key ANDs its values,
/// except `name`, `id` and `status`, which OR theirs).
fn passes(container: &Container, filters: &BTreeMap<String, Vec<String>>) -> bool {
    filters.iter().all(|(key, values)| match key.as_str() {
        "label" => values.iter().all(|wanted| match wanted.split_once('=') {
            Some((label, value)) => container.labels.get(label).is_some_and(|v| v == value),
            None => container.labels.contains_key(wanted),
        }),
        "name" => values.iter().any(|name| {
            container
                .name
                .contains(name.strip_prefix('/').unwrap_or(name))
        }),
        "id" => values
            .iter()
            .any(|id| container.id.starts_with(id.as_str())),
        "status" => values
            .iter()
            .any(|status| status == container.phase.as_str()),
        _ => false,
    })
}

/// `GET /containers/json?all=&limit=&filters=`.
fn list_containers(engine: &Engine, query: &[(String, String)]) -> Response {
    let filters = match param(query, "filters") {
        Some(text) if !text.is_empty() => match parse_filters(text) {
            Ok(filters) => filters,
            Err(message) => return error(StatusCode::BAD_REQUEST, &message),
        },
        _ => BTreeMap::new(),
    };
    if let Some(unknown) = filters
        .keys()
        .find(|key| !matches!(key.as_str(), "label" | "name" | "id" | "status"))
    {
        return error(
            StatusCode::BAD_REQUEST,
            &format!("invalid filter '{unknown}'"),
        );
    }
    let all = flag(query, "all");
    let limit = param(query, "limit")
        .and_then(|limit| limit.parse::<usize>().ok())
        .filter(|limit| *limit > 0);
    let now = OffsetDateTime::now_utc();
    let state = engine.lock();
    let mut listed: Vec<Value> = state
        .containers
        .iter()
        .rev()
        .filter(|c| all || c.phase == Phase::Running)
        .filter(|c| passes(c, &filters))
        .map(|c| {
            json!({
                "Id": c.id,
                "Names": [format!("/{}", c.name)],
                "Image": c.image_ref,
                "ImageID": format!("sha256:{}", c.image_hex),
                "Command": "",
                "Created": c.created.unix_timestamp(),
                "Ports": [],
                "Labels": c.labels,
                "State": c.phase.as_str(),
                "Status": status_text(c, now),
                "HostConfig": { "NetworkMode": c.host_config.get("NetworkMode").cloned().unwrap_or(json!("default")) },
                "NetworkSettings": { "Networks": {} },
                "Mounts": c.mounts,
            })
        })
        .collect();
    if let Some(limit) = limit {
        listed.truncate(limit);
    }
    json_answer(StatusCode::OK, &Value::Array(listed))
}

/// `GET /containers/{reference}/json`.
fn inspect_container(engine: &Engine, reference: &str) -> Response {
    let state = engine.lock();
    let index = match state.find(reference) {
        Ok(index) => index,
        Err(lookup) => return lookup_error(&lookup, reference),
    };
    let c = &state.containers[index];
    let image = engine.images.get(&c.image_hex);
    let mut config = c.config.clone();
    config
        .entry("Hostname")
        .or_insert_with(|| json!(&c.id[..12]));
    config.entry("Domainname").or_insert_with(|| json!(""));
    config.entry("User").or_insert_with(|| json!(""));
    config.entry("Env").or_insert_with(|| json!([]));
    config.entry("Labels").or_insert_with(|| json!({}));
    if let Some(image) = image {
        config.entry("Cmd").or_insert_with(|| json!(image.args));
        config
            .entry("Entrypoint")
            .or_insert_with(|| json!([image.binary]));
        if let Value::Object(volumes) = &image_config(image)["Volumes"] {
            config
                .entry("Volumes")
                .or_insert_with(|| Value::Object(volumes.clone()));
        }
    }
    json_answer(
        StatusCode::OK,
        &json!({
            "Id": c.id,
            "Created": timestamp(Some(c.created)),
            "ResolvConfPath": c.dir.join("resolv.conf"),
            "HostnamePath": c.dir.join("hostname"),
            "HostsPath": c.dir.join("hosts"),
            "Path": image.map(|image| image.binary.clone()),
            "Args": config.get("Cmd").cloned().unwrap_or(json!([])),
            "State": {
                "Status": c.phase.as_str(),
                "Running": c.phase == Phase::Running,
                "Paused": false,
                "Restarting": false,
                "OOMKilled": false,
                "Dead": false,
                "Pid": c.pid.unwrap_or(0),
                "ExitCode": c.exit_code,
                "Error": "",
                "StartedAt": timestamp(c.started_at),
                "FinishedAt": timestamp(c.finished_at),
            },
            "Image": format!("sha256:{}", c.image_hex),
            "Name": format!("/{}", c.name),
            "RestartCount": 0,
            "Driver": "overlayfs",
            "Platform": "linux",
            "HostConfig": c.host_config,
            "Mounts": c.mounts,
            "Config": config,
            "NetworkSettings": { "Networks": {} },
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_prefix_is_stripped_only_when_numeric() {
        assert_eq!(
            strip_version("/v1.57/containers/json"),
            "/containers/json",
            "pinned"
        );
        assert_eq!(strip_version("/v1.52/info"), "/info", "negotiated");
        assert_eq!(strip_version("/version"), "/version", "unversioned");
        assert_eq!(strip_version("/v1.x/info"), "/v1.x/info", "not numeric");
        assert_eq!(strip_version("/v1.57"), "/v1.57", "no tail");
    }

    #[test]
    fn e3b_14_label_filters_and_their_values() {
        let filters =
            parse_filters(r#"{"label":["org.stratum.node=did:nostr:ab=c","org.stratum.lease"]}"#)
                .expect("filters");
        assert_eq!(
            filters["label"],
            vec![
                "org.stratum.node=did:nostr:ab=c".to_owned(),
                "org.stratum.lease".to_owned()
            ],
            "array form"
        );
        let old = parse_filters(r#"{"label":{"a=b":true}}"#).expect("old form");
        assert_eq!(old["label"], vec!["a=b".to_owned()], "map form");
        assert!(parse_filters("[1]").is_err(), "not an object");
    }

    #[test]
    fn container_names_follow_the_daemon_grammar() {
        assert!(valid_name("stratum-0123456789abcdef-00ff"), "runner name");
        assert!(!valid_name("-x"), "leading dash");
        assert!(!valid_name("a"), "too short");
        assert!(!valid_name("a/b"), "slash");
    }
}
