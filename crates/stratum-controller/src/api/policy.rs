//! The loopback request policy (E1.1), applied to every request before
//! routing, and the security headers added to every response.

use axum::body::{to_bytes, Body};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use zeroize::Zeroizing;

use super::context::RequestCtx;
use super::error::ApiError;
use crate::listener::Connection;
use crate::server::App;

/// The `Content-Security-Policy` every response carries.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; frame-ancestors 'none'";

/// The header carrying the bootstrap token on a claim.
pub const BOOTSTRAP_TOKEN_HEADER: &str = "stratum-bootstrap-token";

/// Checks `authority` is a loopback literal with an optional port: any
/// IPv4 address in 127.0.0.0/8 in dotted-decimal form, `[::1]` or
/// `localhost`.
pub(crate) fn is_loopback_authority(authority: &str) -> bool {
    let (host, port) = if let Some(rest) = authority.strip_prefix("[::1]") {
        ("[::1]", rest)
    } else {
        match authority.split_once(':') {
            Some((host, _)) => (host, &authority[host.len()..]),
            None => (authority, ""),
        }
    };
    let port_ok = port.is_empty()
        || port.strip_prefix(':').is_some_and(|p| {
            !p.is_empty()
                && p.len() <= 5
                && p.bytes().all(|b| b.is_ascii_digit())
                && p.parse::<u16>().is_ok()
        });
    let host_ok = host == "[::1]"
        || host == "localhost"
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback());
    port_ok && host_ok
}

fn single_header<'h>(
    headers: &'h HeaderMap,
    name: &HeaderName,
) -> Result<Option<&'h HeaderValue>, ()> {
    let mut values = headers.get_all(name).iter();
    let first = values.next();
    if values.next().is_some() {
        return Err(());
    }
    Ok(first)
}

fn is_json(headers: &HeaderMap) -> bool {
    let Ok(Some(value)) = single_header(headers, &header::CONTENT_TYPE) else {
        return false;
    };
    let Ok(text) = value.to_str() else {
        return false;
    };
    let essence = text.split(';').next().unwrap_or_default().trim();
    essence.eq_ignore_ascii_case("application/json")
}

fn carries_body(method: &Method) -> bool {
    !matches!(*method, Method::GET | Method::HEAD)
}

async fn admit(app: &App, request: Request) -> Result<Request, ApiError> {
    let (mut parts, body) = request.into_parts();
    let host = match single_header(&parts.headers, &header::HOST) {
        Ok(Some(value)) => value
            .to_str()
            .map_err(|_| ApiError::forbidden("host is not a loopback address"))?
            .to_owned(),
        Ok(None) => return Err(ApiError::bad_request("host header is required")),
        Err(()) => return Err(ApiError::bad_request("more than one host header")),
    };
    if !is_loopback_authority(&host) {
        return Err(ApiError::forbidden("host is not a loopback address"));
    }
    match single_header(&parts.headers, &header::ORIGIN) {
        Ok(None) => {}
        Ok(Some(origin)) if origin.as_bytes() == format!("http://{host}").as_bytes() => {}
        Ok(Some(_)) | Err(()) => {
            return Err(ApiError::forbidden("origin does not match the host"));
        }
    }
    let authorization = match single_header(&parts.headers, &header::AUTHORIZATION) {
        Ok(value) => value
            .map(|v| v.to_str().map(str::to_owned))
            .transpose()
            .map_err(|_| ApiError::unauthorized("authorization header is not valid text"))?,
        Err(()) => return Err(ApiError::bad_request("more than one authorization header")),
    };
    let token_header = HeaderName::from_static(BOOTSTRAP_TOKEN_HEADER);
    let bootstrap_token = match single_header(&parts.headers, &token_header) {
        Ok(value) => value.map(|v| Zeroizing::new(v.as_bytes().to_vec())),
        Err(()) => {
            return Err(ApiError::bad_request(
                "more than one bootstrap token header",
            ))
        }
    };

    let body = if carries_body(&parts.method) {
        if !is_json(&parts.headers) {
            return Err(ApiError::unsupported_media_type());
        }
        let declared = parts
            .headers
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        if declared.is_some_and(|len| len > u64::try_from(app.max_body).unwrap_or(u64::MAX)) {
            return Err(ApiError::payload_too_large());
        }
        // Before authentication: the read is bounded in size (above) and in
        // time, and the listener bounds how many run at once.
        match tokio::time::timeout(app.body_timeout, to_bytes(body, app.max_body)).await {
            Ok(Ok(bytes)) => Some(bytes),
            Ok(Err(_)) => return Err(ApiError::payload_too_large()),
            Err(_) => return Err(ApiError::request_timeout()),
        }
    } else {
        None
    };

    let ctx = RequestCtx {
        origin: format!("http://{host}"),
        host,
        method: parts.method.clone(),
        path: parts.uri.path().to_owned(),
        query: parts.uri.query().map(str::to_owned),
        body,
        authorization,
        bootstrap_token,
    };
    parts.extensions.insert(std::sync::Arc::new(ctx));
    Ok(Request::from_parts(parts, Body::empty()))
}

/// Adds the security headers every response carries.
pub(crate) fn secure(response: &mut Response) {
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
}

/// The middleware: admit or refuse, then secure the response.
///
/// A request reaching it has a complete head, so the connection's head
/// deadline is stopped while the request is handled and restarted once the
/// response is ready (see [`crate::listener`]).
pub(crate) async fn enforce(State(app): State<App>, request: Request, next: Next) -> Response {
    let gate = request
        .extensions()
        .get::<ConnectInfo<Connection>>()
        .map(|info| std::sync::Arc::clone(&info.0 .0));
    if let Some(gate) = &gate {
        gate.disarm();
    }
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let mut response = match admit(&app, request).await {
        Ok(request) => next.run(request).await,
        Err(err) => {
            tracing::info!(%method, %path, status = err.status().as_u16(), "request refused by loopback policy");
            err.into_response()
        }
    };
    secure(&mut response);
    tracing::info!(%method, %path, status = response.status().as_u16(), "request");
    if let Some(gate) = &gate {
        gate.arm();
    }
    response
}
