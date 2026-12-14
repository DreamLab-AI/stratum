//! The pod side of a vault: the five operations the sync needs, over the
//! gate, signed with the member's own key.
//!
//! Every write is conditional: a blob is created with `If-None-Match: *`,
//! the manifest with `If-None-Match: *` the first time and `If-Match: <tag>`
//! after, a blob is deleted with `If-Match: <tag>`.
//!
//! Reads go through a client that waits out a busy gate and asks again. A
//! write never does: a relayed 503 may follow a write the pod applied, and
//! sending it again would turn a success into a 412 or a 404. A write whose
//! outcome is unknown is reported as such, and the caller reads the pod to
//! find out (see the manifest write in `push`).

use std::cell::RefCell;
use std::time::{Duration, Instant};

use stratum_node_core::{NostrSecretKey, PodPath};

use super::manifest::MAX_MANIFEST_BYTES;
use crate::client::MAX_RESPONSE_BYTES;
use crate::error::CliError;
use crate::gate::{GateClient, Precondition, Request, Route, ANY};
use crate::output::sanitize;

/// The longest wait on a gate's 429 that a blob delete will honour.
const MAX_RATE_LIMIT_WAIT: Duration = Duration::from_secs(30);

/// The content type of a blob.
const OCTET_STREAM: &str = "application/octet-stream";

/// The content type of the manifest.
const JSON: &str = "application/json";

/// The least time between two requests: 8 a second at most, under the
/// gate's default of 10 a second sustained for one member.
pub(crate) const REQUEST_GAP: Duration = Duration::from_millis(120);

/// The manifest as read from the pod.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fetched {
    pub(crate) bytes: Vec<u8>,
    pub(crate) etag: Option<String>,
}

/// What a `HEAD` of the manifest found: it is there, with this tag (none
/// when the pod answered none).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Head {
    pub(crate) etag: Option<String>,
}

/// What an attempt to delete a blob came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeleteOutcome {
    /// The blob is deleted, or was already gone.
    Deleted,
    /// The blob was spared: the caller's last look said it may not go.
    Spared,
    /// The gate rate-limited the request before it reached the pod; nothing
    /// was deleted. The caller waits `wait` and starts the delete again from
    /// its first look, never resending the `DELETE` on an old look.
    Busy {
        /// How long the gate asked to wait (at most 30 seconds).
        wait: Duration,
    },
}

/// How a manifest is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ManifestCondition<'a> {
    /// `If-None-Match: *`: only if there is no manifest.
    Create,
    /// `If-Match: <tag>`: only if the manifest is the one last read.
    IfMatch(&'a str),
}

/// What creating a blob found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlobPut {
    /// The blob was written.
    Created,
    /// The blob was already there (412 on `If-None-Match: *`).
    Existed,
}

/// Why a write did not happen.
#[derive(Debug)]
pub(crate) enum WriteFailure {
    /// The node refused the body as too large (413).
    TooLarge,
    /// The precondition did not hold (412).
    Precondition,
    /// Anything else.
    Failed(CliError),
}

impl From<CliError> for WriteFailure {
    fn from(err: CliError) -> Self {
        Self::Failed(err)
    }
}

/// The operations a vault sync needs from a pod.
pub(crate) trait Pod {
    /// Reads the manifest; `None` when there is none.
    fn get_manifest(&self) -> Result<Option<Fetched>, CliError>;

    /// `HEAD` of the manifest: `None` when there is none. Far cheaper than
    /// [`Pod::get_manifest`] for a manifest of megabytes.
    fn head_manifest(&self) -> Result<Option<Head>, CliError>;

    /// Writes the manifest under `condition`; returns the new entity tag
    /// when the pod answered one. `WriteFailure::Failed` means the outcome
    /// is not known: the write may have been applied.
    fn put_manifest(
        &self,
        bytes: &[u8],
        condition: ManifestCondition<'_>,
    ) -> Result<Option<String>, WriteFailure>;

    /// Creates the blob named `sha256` with `If-None-Match: *`.
    fn put_blob(&self, sha256: &str, bytes: &[u8]) -> Result<BlobPut, WriteFailure>;

    /// `HEAD`: whether the blob is there.
    fn has_blob(&self, sha256: &str) -> Result<bool, CliError>;

    /// Reads a blob, at most `limit` bytes; `None` when it is not there.
    fn get_blob(&self, sha256: &str, limit: u64) -> Result<Option<Vec<u8>>, CliError>;

    /// Deletes a blob with `If-Match` of the tag a `HEAD` just returned. A
    /// blob that is gone (404, which after a request that may have been
    /// applied also means done), or whose tag changed, is left alone.
    ///
    /// `still_free` is called once the blob's `HEAD` has answered and
    /// immediately before the `DELETE`, and returns whether the blob may
    /// still be deleted: no `DELETE` is sent when it returns `false`. The
    /// `DELETE` is sent once, with no retry inside the call: a gate that
    /// rate-limits it is answered with [`DeleteOutcome::Busy`], and the
    /// caller starts again from the first look.
    fn delete_blob(
        &self,
        sha256: &str,
        still_free: &mut dyn FnMut() -> Result<bool, CliError>,
    ) -> Result<DeleteOutcome, CliError>;
}

/// Spaces requests out.
#[derive(Debug)]
pub(crate) struct Pacer {
    gap: Duration,
    next: Option<Instant>,
}

impl Pacer {
    pub(crate) fn new(gap: Duration) -> Self {
        Self { gap, next: None }
    }

    /// How long to wait before a request made at `now`; the request is then
    /// counted as made at `now` plus that wait.
    pub(crate) fn delay(&mut self, now: Instant) -> Duration {
        let at = self.next.map_or(now, |next| next.max(now));
        self.next = Some(at + self.gap);
        at.saturating_duration_since(now)
    }
}

/// The pod path of vault `name` in the pod of `owner`: `/pods/<pk>/vault/<name>/`.
/// There is no way to name another member's pod: the prefix is built from the
/// signing key.
///
/// # Errors
///
/// [`CliError::Usage`] for a name outside `a-z 0-9 -` or over 64 characters.
pub(crate) fn vault_root(
    owner: &stratum_node_core::DidNostr,
    name: &str,
) -> Result<PodPath, CliError> {
    let fine = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !fine {
        return Err(CliError::Usage(format!(
            "the vault name {:?} is refused: use a-z 0-9 - only, at most 64 characters",
            sanitize(name)
        )));
    }
    PodPath::pod_root(owner)
        .join(&format!("vault/{name}/"))
        .map_err(|err| CliError::Usage(format!("the vault name {name:?} is refused: {err}")))
}

/// A pod reached through the gate.
pub(crate) struct GatePod {
    /// For reads: retries a busy gate.
    gate: GateClient,
    /// For writes: never sends a write again after an answer that may
    /// follow an applied one.
    writer: GateClient,
    key: NostrSecretKey,
    root: PodPath,
    pacer: RefCell<Pacer>,
}

impl GatePod {
    /// A pod client for vault `name` in the pod of `key`'s owner.
    pub(crate) fn new(
        gate: GateClient,
        writer: GateClient,
        key: NostrSecretKey,
        name: &str,
    ) -> Result<Self, CliError> {
        let root = vault_root(&key.public(), name)?;
        Ok(Self {
            gate,
            writer,
            key,
            root,
            pacer: RefCell::new(Pacer::new(REQUEST_GAP)),
        })
    }

    fn path(&self, rest: &str) -> Result<PodPath, CliError> {
        self.root
            .join(rest)
            .map_err(|err| CliError::Local(format!("a vault path is refused: {err}")))
    }

    fn pace(&self) {
        let wait = self.pacer.borrow_mut().delay(Instant::now());
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
    }

    fn send(&self, request: &Request<'_>, limit: u64) -> Result<crate::gate::Buffered, CliError> {
        self.pace();
        self.gate.fetch(request, Some(&self.key), limit)
    }

    /// Sends a write: no resend after a 503 the pod may have followed.
    fn send_write(
        &self,
        request: &Request<'_>,
        limit: u64,
    ) -> Result<crate::gate::Buffered, CliError> {
        self.pace();
        self.writer.fetch(request, Some(&self.key), limit)
    }
}

impl Pod for GatePod {
    fn get_manifest(&self) -> Result<Option<Fetched>, CliError> {
        let path = self.path("manifest.json")?;
        let response = self.send(
            &Request::new("GET", path.as_str(), ANY),
            MAX_MANIFEST_BYTES + 1,
        )?;
        if response.head.status == 404 {
            return Ok(None);
        }
        if !response.head.is_success() {
            return Err(response.into_error(Route::Pod));
        }
        Ok(Some(Fetched {
            etag: response.head.etag.clone(),
            bytes: response.body,
        }))
    }

    fn head_manifest(&self) -> Result<Option<Head>, CliError> {
        let path = self.path("manifest.json")?;
        let response = self.send(
            &Request::new("HEAD", path.as_str(), ANY),
            MAX_RESPONSE_BYTES,
        )?;
        if response.head.status == 404 {
            return Ok(None);
        }
        if !response.head.is_success() {
            return Err(response.into_error(Route::Pod));
        }
        Ok(Some(Head {
            etag: response.head.etag,
        }))
    }

    fn put_manifest(
        &self,
        bytes: &[u8],
        condition: ManifestCondition<'_>,
    ) -> Result<Option<String>, WriteFailure> {
        let path = self.path("manifest.json")?;
        let precondition = match condition {
            ManifestCondition::Create => Precondition::CreateOnly,
            ManifestCondition::IfMatch(tag) => Precondition::IfMatch(tag),
        };
        let request = Request::new("PUT", path.as_str(), ANY)
            .with_body(bytes, JSON)
            .with_precondition(precondition);
        let response = self.send_write(&request, MAX_RESPONSE_BYTES)?;
        match response.head.status {
            412 => return Err(WriteFailure::Precondition),
            413 => return Err(WriteFailure::TooLarge),
            _ => {}
        }
        if !response.head.is_success() {
            return Err(response.into_error(Route::Pod).into());
        }
        // No tag answered: the caller reads the manifest back.
        Ok(response.head.etag)
    }

    fn put_blob(&self, sha256: &str, bytes: &[u8]) -> Result<BlobPut, WriteFailure> {
        let path = self.path(&format!("blobs/{sha256}"))?;
        let request = Request::new("PUT", path.as_str(), ANY)
            .with_body(bytes, OCTET_STREAM)
            .with_precondition(Precondition::CreateOnly);
        let response = self.send_write(&request, MAX_RESPONSE_BYTES)?;
        match response.head.status {
            412 => Ok(BlobPut::Existed),
            413 => Err(WriteFailure::TooLarge),
            _ if response.head.is_success() => Ok(BlobPut::Created),
            _ => Err(response.into_error(Route::Pod).into()),
        }
    }

    fn has_blob(&self, sha256: &str) -> Result<bool, CliError> {
        let path = self.path(&format!("blobs/{sha256}"))?;
        let response = self.send(
            &Request::new("HEAD", path.as_str(), ANY),
            MAX_RESPONSE_BYTES,
        )?;
        match response.head.status {
            404 => Ok(false),
            _ if response.head.is_success() => Ok(true),
            _ => Err(response.into_error(Route::Pod)),
        }
    }

    fn get_blob(&self, sha256: &str, limit: u64) -> Result<Option<Vec<u8>>, CliError> {
        let path = self.path(&format!("blobs/{sha256}"))?;
        let response = self.send(&Request::new("GET", path.as_str(), ANY), limit)?;
        match response.head.status {
            404 => Ok(None),
            _ if response.head.is_success() => Ok(Some(response.body)),
            _ => Err(response.into_error(Route::Pod)),
        }
    }

    fn delete_blob(
        &self,
        sha256: &str,
        still_free: &mut dyn FnMut() -> Result<bool, CliError>,
    ) -> Result<DeleteOutcome, CliError> {
        let path = self.path(&format!("blobs/{sha256}"))?;
        let head = self.send(
            &Request::new("HEAD", path.as_str(), ANY),
            MAX_RESPONSE_BYTES,
        )?;
        if head.head.status == 404 {
            return Ok(DeleteOutcome::Deleted);
        }
        if !head.head.is_success() {
            return Err(head.into_error(Route::Pod));
        }
        let Some(tag) = head.head.etag else {
            return Err(CliError::Protocol(format!(
                "the pod answered no entity tag for {}, so it cannot be deleted conditionally",
                sanitize(path.as_str())
            )));
        };
        // The last look at the manifest comes after the blob's HEAD, so a
        // wait or a retry in that HEAD cannot widen the window.
        if !still_free()? {
            return Ok(DeleteOutcome::Spared);
        }
        let request = Request::new("DELETE", path.as_str(), ANY)
            .with_precondition(Precondition::IfMatch(&tag));
        self.pace();
        // Sent once: a retry inside the client could land minutes after the
        // look above (a 429 is waited out for up to 30 seconds, five times).
        let response = self
            .writer
            .fetch_once(&request, Some(&self.key), MAX_RESPONSE_BYTES)?;
        match response.head.status {
            404 | 412 => Ok(DeleteOutcome::Deleted),
            429 => {
                let wait = response
                    .head
                    .retry_after
                    .as_deref()
                    .and_then(|value| value.trim().parse::<u64>().ok())
                    .map_or(Duration::from_secs(1), Duration::from_secs)
                    .min(MAX_RATE_LIMIT_WAIT);
                Ok(DeleteOutcome::Busy { wait })
            }
            _ if response.head.is_success() => Ok(DeleteOutcome::Deleted),
            _ => Err(response.into_error(Route::Pod)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// VS23: 2,000 requests asked for at once are spread under the gate's
    /// sustained rate of 10 a second, and the first needs no wait.
    #[test]
    fn vs23_requests_are_paced_under_the_gate_rate() {
        let start = Instant::now();
        let mut pacer = Pacer::new(REQUEST_GAP);
        assert_eq!(
            pacer.delay(start),
            Duration::ZERO,
            "the first is not delayed"
        );
        let mut last = start;
        let mut times = vec![start];
        for _ in 1..2_000 {
            let wait = pacer.delay(start);
            last = start + wait;
            times.push(last);
        }
        // Any window of one second holds at most 9 requests (10 a second is
        // the gate's sustained rate).
        for window in times.windows(10) {
            assert!(
                window[9].duration_since(window[0]) >= Duration::from_secs(1),
                "ten requests inside one second"
            );
        }
        assert!(last.duration_since(start) >= Duration::from_secs(239));
        // After a long quiet spell the next request is not delayed.
        assert_eq!(pacer.delay(last + Duration::from_secs(60)), Duration::ZERO);
    }
}
