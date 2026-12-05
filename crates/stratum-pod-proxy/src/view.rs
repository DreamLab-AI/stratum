//! The lease view the proxy holds: the controller's last applied answer and
//! the monotonic moment until which it may be used.
//!
//! A request looks up only the lease of the socket it arrived on; nothing
//! here searches the view for a matching secret.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::proxy::{LeaseView, ViewLease};
use stratum_work_wire::Epoch;

use crate::MAX_VIEW_LEASE_SECS;

/// A validated lease-view answer.
#[derive(Debug)]
pub(crate) struct HeldView {
    pub(crate) epoch: Epoch,
    pub(crate) rev: u64,
    /// The canonical origin, `scheme://authority`, which the proxy signs
    /// `<origin><path>` under.
    pub(crate) origin: String,
    /// The origin's authority: the `Host` of every forwarded request.
    pub(crate) authority: String,
    pub(crate) leases: HashMap<LeaseId, Arc<ViewLease>>,
}

/// Why an answer was not applied. The text is fixed, never taken from the
/// answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ViewError {
    #[error("the view's canonical origin is not scheme://authority")]
    Origin,
    #[error("the view lists one lease twice")]
    DuplicateLease,
}

impl HeldView {
    /// Validates an answer: an origin of the form `http(s)://authority` and
    /// no lease listed twice. Returns the view and the seconds it is good
    /// for, at most [`MAX_VIEW_LEASE_SECS`].
    pub(crate) fn from_wire(view: LeaseView) -> Result<(Self, u64), ViewError> {
        let authority = authority_of(&view.canonical_origin)
            .ok_or(ViewError::Origin)?
            .to_owned();
        let mut leases = HashMap::with_capacity(view.leases.len());
        for lease in view.leases {
            if leases.insert(lease.lease, Arc::new(lease)).is_some() {
                return Err(ViewError::DuplicateLease);
            }
        }
        Ok((
            Self {
                epoch: view.epoch,
                rev: view.rev,
                origin: view.canonical_origin,
                authority,
                leases,
            },
            view.lease_secs.min(MAX_VIEW_LEASE_SECS),
        ))
    }
}

/// The authority of an origin `http://authority` or `https://authority`:
/// a host name, an IPv4 address or a bracketed IPv6 address, with an
/// optional port, and nothing after it (no path, not even `/`).
pub(crate) fn authority_of(origin: &str) -> Option<&str> {
    let rest = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))?;
    let allowed = |b: u8| b.is_ascii_alphanumeric() || b".-:[]".contains(&b);
    (!rest.is_empty() && rest.bytes().all(allowed)).then_some(rest)
}

/// What a lookup of one lease found.
#[derive(Debug)]
pub(crate) enum Lookup {
    /// No answer is held, or the held answer's lease has run out.
    Expired,
    /// The view does not list this lease (revoked, expired, or gone).
    Absent,
    /// The view lists it.
    Present {
        view: Arc<HeldView>,
        lease: Arc<ViewLease>,
    },
}

#[derive(Debug, Default)]
struct Inner {
    view: Option<Arc<HeldView>>,
    /// The monotonic reading after which `view` must not be used.
    lease_until: Duration,
}

/// The view and its lease, behind one lock held only for a lookup or a
/// swap.
#[derive(Debug, Default)]
pub(crate) struct ViewState {
    inner: Mutex<Inner>,
}

impl ViewState {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Applies an answer to the poll sent at monotonic `sent`, under the
    /// gate's rule: a new epoch, or a revision at or above the one held.
    /// An applied answer renews the lease to `sent + lease_secs`; one that
    /// is not applied renews nothing. Returns whether it was applied.
    pub(crate) fn apply(&self, view: HeldView, lease_secs: u64, sent: Duration) -> bool {
        let mut inner = self.lock();
        let replace = inner
            .view
            .as_ref()
            .is_none_or(|held| held.epoch != view.epoch || view.rev >= held.rev);
        if replace {
            inner.lease_until = sent.saturating_add(Duration::from_secs(lease_secs));
            inner.view = Some(Arc::new(view));
        }
        replace
    }

    /// The view held now, whether or not its lease has run out.
    pub(crate) fn held(&self) -> Option<Arc<HeldView>> {
        self.lock().view.clone()
    }

    /// Looks up `lease` at monotonic reading `now`.
    pub(crate) fn lookup(&self, lease: &LeaseId, now: Duration) -> Lookup {
        let inner = self.lock();
        let Some(view) = inner.view.as_ref().filter(|_| now < inner.lease_until) else {
            return Lookup::Expired;
        };
        match view.leases.get(lease) {
            Some(found) => Lookup::Present {
                view: Arc::clone(view),
                lease: Arc::clone(found),
            },
            None => Lookup::Absent,
        }
    }
}

#[cfg(test)]
mod tests {
    use stratum_work_wire::proxy::LeaseView;

    use super::*;

    fn view(epoch: u8, rev: u64, lease_secs: u64) -> HeldView {
        HeldView::from_wire(LeaseView {
            epoch: Epoch::from_bytes([epoch; 16]),
            rev,
            lease_secs,
            canonical_origin: "https://node.example:8443".to_owned(),
            leases: Vec::new(),
        })
        .expect("valid")
        .0
    }

    #[test]
    fn e3b_12_origin_must_be_scheme_and_authority_only() {
        assert_eq!(
            authority_of("https://node.example"),
            Some("node.example"),
            "https host"
        );
        assert_eq!(
            authority_of("http://127.0.0.1:8080"),
            Some("127.0.0.1:8080"),
            "http with port"
        );
        assert_eq!(authority_of("https://[::1]:1"), Some("[::1]:1"), "ipv6");
        for bad in [
            "https://node.example/",
            "https://node.example/x",
            "ftp://node.example",
            "https://",
            "https://user@node.example",
            "https://node.example?x",
        ] {
            assert_eq!(authority_of(bad), None, "{bad} must be refused");
        }
    }

    #[test]
    fn e3b_12_lease_runs_from_the_sending_and_is_capped_at_300_s() {
        let state = ViewState::default();
        let sent = Duration::from_secs(1000);
        let (held, secs) = HeldView::from_wire(LeaseView {
            epoch: Epoch::from_bytes([1; 16]),
            rev: 1,
            lease_secs: 9999,
            canonical_origin: "https://n".to_owned(),
            leases: Vec::new(),
        })
        .expect("valid");
        assert_eq!(secs, 300, "a longer lease_secs is capped");
        assert!(state.apply(held, secs, sent), "first answer applies");
        let id = LeaseId::from_bytes([9; 16]);
        assert!(
            matches!(state.lookup(&id, Duration::from_secs(1299)), Lookup::Absent),
            "still within the lease"
        );
        assert!(
            matches!(
                state.lookup(&id, Duration::from_secs(1300)),
                Lookup::Expired
            ),
            "300 s after the sending, the lease has run out"
        );
    }

    #[test]
    fn e3b_12_an_older_revision_in_the_same_epoch_renews_nothing() {
        let state = ViewState::default();
        assert!(
            state.apply(view(1, 5, 300), 300, Duration::from_secs(0)),
            "first"
        );
        assert!(
            !state.apply(view(1, 4, 300), 300, Duration::from_secs(200)),
            "an older revision is not applied"
        );
        let id = LeaseId::from_bytes([9; 16]);
        assert!(
            matches!(state.lookup(&id, Duration::from_secs(300)), Lookup::Expired),
            "and it did not renew the lease"
        );
        assert!(
            state.apply(view(2, 1, 300), 300, Duration::from_secs(200)),
            "a new epoch applies whatever its revision"
        );
    }
}
