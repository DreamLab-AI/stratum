//! The request log (E2.16): one JSON line per request on standard output.
//!
//! A line holds the time, the method, the route class, the owner key in the
//! path, the verified requester key, the decision, the status and the byte
//! counts. The requester is set only once the gate has verified the
//! request's signature, on a pod route and on a tenant route alike: a
//! request refused before that, or one whose signature fails, logs none,
//! whatever key its `Authorization` names. Admission routes log none: the
//! gate verifies no signature on them. The steward route logs the steward
//! once its signature verifies. It never holds an `Authorization` value, a path beyond the owner
//! key, a query string or a body: the [`Entry`] type has no field that could
//! carry one.
//!
//! A request whose `Origin` is one of the directory's listed browser
//! origins (forum tier) also records that `Origin`: one of at most eight
//! values the administrator configured, never text the caller chose
//! freely. Without such an `Origin` the line has no `origin` key, so it is
//! the line alpha.13 wrote.

use std::io::Write;
use std::sync::{Mutex, PoisonError};

use serde::Serialize;

/// Which family of route a request addressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RouteClass {
    /// The head could not be parsed far enough to tell.
    Unparsed,
    /// `/pods/…`.
    Pod,
    /// `/api/v1/admission/…`.
    Admission,
    /// `/api/v1/steward/invitations` (forum tier): a listed steward's
    /// verified request, forwarded to `tenant.sock`, which authenticates it
    /// again; the steward is logged as the requester.
    Steward,
    /// A tenant route path (`/api/v1/catalogue`, `/api/v1/installations…`),
    /// forwarded to `tenant.sock` for active members whose signature the
    /// gate verified (Step 3b-2). Application keys are refused 403
    /// `app_forbidden`; suspended members are refused 403 `suspended`.
    Tenant,
    /// The front page, `/`, and every path at or under `/_stratum`: answered
    /// from what is embedded in the binary, or 404. Unsigned, so such a
    /// line never names a requester, and never forwarded.
    Web,
    /// Anything else (refused with 404).
    Other,
}

/// One log line.
#[derive(Debug, Serialize)]
pub(crate) struct Entry {
    pub(crate) time: u64,
    pub(crate) method: Option<String>,
    pub(crate) route: RouteClass,
    pub(crate) owner: Option<String>,
    /// The key that signed the request, once the signature is verified;
    /// never a key the request only claims.
    pub(crate) requester: Option<String>,
    pub(crate) decision: &'static str,
    /// `None` when the connection was closed without a response.
    pub(crate) status: Option<u16>,
    pub(crate) bytes_in: u64,
    pub(crate) bytes_out: u64,
    /// The request's `Origin`, only when it is a listed browser origin.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) origin: Option<String>,
}

impl Entry {
    pub(crate) fn new(time: u64) -> Self {
        Self {
            time,
            method: None,
            route: RouteClass::Unparsed,
            owner: None,
            requester: None,
            decision: "",
            status: None,
            bytes_in: 0,
            bytes_out: 0,
            origin: None,
        }
    }
}

/// Where log lines go: standard output in the binary, a buffer in tests.
pub(crate) struct RequestLog {
    out: Mutex<Box<dyn Write + Send>>,
}

impl std::fmt::Debug for RequestLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestLog").finish_non_exhaustive()
    }
}

impl RequestLog {
    pub(crate) fn new(out: Box<dyn Write + Send>) -> Self {
        Self {
            out: Mutex::new(out),
        }
    }

    /// Writes `entry` as one line. A failed write is dropped: losing a log
    /// line must not stop the gate from answering.
    pub(crate) fn write(&self, entry: &Entry) {
        let Ok(mut line) = serde_json::to_vec(entry) else {
            return;
        };
        line.push(b'\n');
        let mut out = self.out.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = out.write_all(&line);
        let _ = out.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("lock").extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn writes_one_json_line() {
        let sink = Shared::default();
        let log = RequestLog::new(Box::new(sink.clone()));
        let mut entry = Entry::new(5);
        entry.route = RouteClass::Pod;
        entry.decision = "forwarded";
        entry.status = Some(200);
        log.write(&entry);
        let text = String::from_utf8(sink.0.lock().expect("lock").clone()).expect("utf-8");
        assert_eq!(
            text,
            "{\"time\":5,\"method\":null,\"route\":\"pod\",\"owner\":null,\"requester\":null,\"decision\":\"forwarded\",\"status\":200,\"bytes_in\":0,\"bytes_out\":0}\n",
            "line"
        );
    }
}
