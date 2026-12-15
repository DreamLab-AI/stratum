//! The service's state: the leases it serves, their limits and counters,
//! and the usage it reports.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use std::net::IpAddr;

use stratum_node_core::{lan_address_allowed, Cidr};
use stratum_work_wire::egress::{
    EgressView, UsageReport, IDLE_SECS, MAX_CONNECTS_PER_MINUTE, MAX_TUNNELS_PER_LEASE,
    MAX_TUNNELS_PER_NODE,
};
use stratum_work_wire::lease::LeaseId;
use tokio::sync::watch;
use tokio::time::Instant;

use super::tunnel::{Connector, Resolver};

/// The reason that stands for every refusal past the eighth distinct one
/// of a lease.
pub const REASON_OTHER: &str = "other";

/// The most distinct refused destinations one lease reports before the
/// rest are counted together.
const MAX_DISTINCT_REFUSALS: usize = 8;

/// The most distinct destinations one lease reports bytes for.
const MAX_DISTINCT_USED: usize = 16;

/// How long a lease's final figures are reported after it leaves the view.
const FINISHED_KEPT: Duration = Duration::from_secs(600);

/// The most finished leases kept for reporting.
const FINISHED_MAX: usize = 256;

/// The limits the service enforces. The defaults are the contract's;
/// tests may use smaller ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Tunnels one lease may have open at once.
    pub tunnels_per_lease: u32,
    /// `CONNECT` requests one lease may make in any `connect_window`.
    pub connects_per_window: u32,
    /// The window of the rate limit.
    pub connect_window: Duration,
    /// Tunnels the whole node may have open at once.
    pub tunnels_per_node: u32,
    /// How long a tunnel may carry no byte in either direction.
    pub idle: Duration,
    /// How long a connection may take to send its `CONNECT`.
    pub handshake: Duration,
    /// How long one connect attempt may take.
    pub connect: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            tunnels_per_lease: MAX_TUNNELS_PER_LEASE,
            connects_per_window: MAX_CONNECTS_PER_MINUTE,
            connect_window: Duration::from_secs(60),
            tunnels_per_node: MAX_TUNNELS_PER_NODE,
            idle: Duration::from_secs(IDLE_SECS),
            handshake: Duration::from_secs(10),
            connect: Duration::from_secs(15),
        }
    }
}

/// Why a `CONNECT` was refused, with the HTTP status it is answered with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    /// The status line.
    pub status: u16,
    /// The reason, as it is reported to the controller: lower-case letters
    /// and underscores.
    pub reason: &'static str,
}

impl Refusal {
    pub(crate) const NOT_LISTED: Self = Self::new(403, "not_listed");
    pub(crate) const STALE_VIEW: Self = Self::new(403, "stale_view");
    pub(crate) const LEASE_GONE: Self = Self::new(403, "lease_gone");
    pub(crate) const LEASE_EXPIRED: Self = Self::new(403, "lease_expired");
    pub(crate) const BYTE_CAP: Self = Self::new(403, "byte_cap");
    pub(crate) const ADDRESS_CLASS: Self = Self::new(403, "address_class");
    /// An address of an external destination that is one of the node
    /// host's own addresses (a name whose DNS points at the host).
    pub(crate) const HOST_ADDRESS: Self = Self::new(403, "host_address");
    /// A LAN address that is one of the node host's own addresses.
    pub(crate) const LAN_HOST_ADDRESS: Self = Self::new(403, "lan_host_address");
    /// LAN ranges are configured but no host address was supplied, so the
    /// service cannot tell the host from a device: no LAN tunnel is made.
    pub(crate) const HOST_ADDRESSES_UNSET: Self = Self::new(403, "host_addresses_unset");
    /// The first bytes of an external tunnel did not name the destination
    /// (or were not a TLS hello at all). Recorded as a refusal; the tunnel
    /// is closed with no byte sent on, so there is no status to give.
    pub(crate) const SERVER_NAME: Self = Self::new(403, "server_name");
    pub(crate) const RATE: Self = Self::new(429, "rate");
    pub(crate) const LEASE_TUNNELS: Self = Self::new(429, "lease_tunnels");
    pub(crate) const NODE_TUNNELS: Self = Self::new(503, "node_tunnels");
    pub(crate) const RESOLVE: Self = Self::new(502, "resolve");
    pub(crate) const CONNECT: Self = Self::new(502, "connect");

    const fn new(status: u16, reason: &'static str) -> Self {
        Self { status, reason }
    }

    /// The reason returned to the job on the HTTP response. Host-address
    /// refusals are reported as generic `address_class` so a job cannot
    /// sweep a LAN range to learn which addresses belong to the host (#58);
    /// the operator's usage/audit record keeps the specific `self.reason`.
    pub(crate) const fn client_reason(self) -> &'static str {
        match self.reason.as_bytes() {
            b"host_address" | b"lan_host_address" => Self::ADDRESS_CLASS.reason,
            _ => self.reason,
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct Counts {
    tunnels: u64,
    up: u64,
    down: u64,
}

/// One open tunnel's handle: its destination and its kill switch.
#[derive(Debug)]
struct TunnelHandle {
    destination: (String, u16),
    class: Class,
    /// The address the tunnel was connected to, once it is.
    addr: Option<IpAddr>,
    kill: watch::Sender<bool>,
}

/// Which class of destination a tunnel was admitted to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    /// An external destination: a name that must resolve to public addresses.
    External,
    /// A LAN destination: a name or an IP literal inside the node's ranges.
    Lan,
}

#[derive(Debug, Default)]
struct Inner {
    destinations: HashSet<(String, u16)>,
    /// The LAN destinations, hosts in canonical text.
    lan: HashSet<(String, u16)>,
    expires: Option<Instant>,
    tunnels: HashMap<u64, TunnelHandle>,
    next_tunnel: u64,
    connects: VecDeque<Instant>,
    /// Bytes carried, per destination.
    used: HashMap<(String, u16), Counts>,
    /// Refusals, per destination and reason.
    refused: HashMap<(String, u16, &'static str), u64>,
    refused_other: u64,
    closed: bool,
}

/// One lease the service serves.
#[derive(Debug)]
pub(crate) struct LeaseEntry {
    /// Bytes carried so far, both ways and every tunnel together.
    pub(crate) bytes: AtomicU64,
    /// The cap on `bytes`, as the latest view says.
    pub(crate) max_bytes: AtomicU64,
    inner: Mutex<Inner>,
}

impl LeaseEntry {
    fn new() -> Self {
        Self {
            bytes: AtomicU64::new(0),
            max_bytes: AtomicU64::new(0),
            inner: Mutex::new(Inner::default()),
        }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes up to `n` bytes of the lease's budget; returns how many were
    /// taken (0 when the cap is reached).
    pub(crate) fn reserve(&self, n: u64) -> u64 {
        let cap = self.max_bytes.load(Ordering::SeqCst);
        let mut current = self.bytes.load(Ordering::SeqCst);
        loop {
            let allowed = n.min(cap.saturating_sub(current));
            if allowed == 0 {
                return 0;
            }
            match self.bytes.compare_exchange(
                current,
                current + allowed,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return allowed,
                Err(seen) => current = seen,
            }
        }
    }

    /// Counts bytes carried to or from `destination`.
    pub(crate) fn count(&self, destination: &(String, u16), up: u64, down: u64) {
        let mut inner = self.inner();
        let known = inner.used.contains_key(destination);
        if known || inner.used.len() < MAX_DISTINCT_USED {
            let counts = inner.used.entry(destination.clone()).or_default();
            counts.up = counts.up.saturating_add(up);
            counts.down = counts.down.saturating_add(down);
        }
    }
}

/// An open tunnel's registration: dropping it releases the lease's and the
/// node's slot.
#[derive(Debug)]
pub(crate) struct TunnelSlot {
    pub(crate) entry: Arc<LeaseEntry>,
    pub(crate) kill: watch::Receiver<bool>,
    pub(crate) expires: Instant,
    pub(crate) class: Class,
    id: u64,
    node: Arc<AtomicU32>,
}

impl TunnelSlot {
    /// Why a tunnel's kill switch was thrown, for the refusal it is recorded
    /// and answered with before any 200: the lease left the view, the
    /// destination is no longer listed, or else, for a LAN tunnel only, the
    /// address it connected to no longer passes the LAN policy.
    ///
    /// A kill comes from one of three places: the lease leaving the view
    /// (its entry closed), a narrowing of the lease's list, or the LAN
    /// policy judging a LAN tunnel's address again. So an external tunnel
    /// whose entry is not closed was cut by a narrowing, and is
    /// `not_listed` even when its destination was listed again before this
    /// check; only a LAN tunnel can be `address_class`.
    pub(crate) fn kill_refusal(&self, destination: &(String, u16)) -> Refusal {
        let inner = self.entry.inner();
        if inner.closed {
            Refusal::LEASE_GONE
        } else if self.class == Class::External
            || (!inner.destinations.contains(destination) && !inner.lan.contains(destination))
        {
            Refusal::NOT_LISTED
        } else {
            Refusal::ADDRESS_CLASS
        }
    }

    /// Counts a refusal made after admission (resolution, class, connect,
    /// a kill, the server name) for `destination`, on the entry this
    /// tunnel was admitted under. When that entry left the view its final
    /// figures were already taken, so nothing more is reported for it; a
    /// later entry for the same lease (the lease listed again) is never
    /// charged with this tunnel's refusal.
    pub(crate) fn refuse(&self, destination: &(String, u16), reason: &'static str) {
        self.entry.refuse(destination, reason);
    }
}

impl Drop for TunnelSlot {
    fn drop(&mut self) {
        self.entry.inner().tunnels.remove(&self.id);
        self.node.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Debug, Default)]
struct Leases {
    live: HashMap<LeaseId, Arc<LeaseEntry>>,
    finished: VecDeque<(LeaseId, Instant, Vec<UsageReport>)>,
}

/// The service: its limits, the leases it serves and its resolver and
/// connector.
#[derive(Debug)]
pub struct Egress<R, C> {
    pub(crate) resolver: R,
    pub(crate) connector: C,
    pub(crate) limits: Limits,
    leases: Mutex<Leases>,
    /// When the last view arrived and how long it may be relied on.
    view: Mutex<Option<(Instant, Duration)>>,
    node_tunnels: Arc<AtomicU32>,
    /// The ranges the LAN class may reach, as the last view gave them and
    /// after this service's own rules dropped any that do not pass.
    lan_ranges: Mutex<Vec<Cidr>>,
    /// The networks this service is itself attached to: no address in them
    /// is ever LAN, whatever the ranges say (they hold the bridge's
    /// gateway, which is the host). `None` until they have been read, and
    /// then the LAN class reaches nothing: it fails closed.
    own_networks: Mutex<Option<Vec<Cidr>>>,
    /// The node host's own addresses, as the operator supplied them
    /// (`--host-address`). Empty means none were supplied, and then the LAN
    /// class reaches nothing while ranges are configured: it fails closed.
    host_addresses: Mutex<Vec<Cidr>>,
}

/// What the LAN class is judged against at one moment.
#[derive(Debug, Clone)]
pub(crate) struct LanPolicy {
    ranges: Vec<Cidr>,
    own: Option<Vec<Cidr>>,
    host: Vec<Cidr>,
}

impl LanPolicy {
    /// Whether `ip` is one of the node host's own addresses, whatever the
    /// class.
    pub(crate) fn is_host(&self, ip: IpAddr) -> bool {
        self.host.iter().any(|host| host.contains(ip))
    }

    /// Why `ip` may not be reached as a LAN address, or `None` when it may.
    ///
    /// Without a reading of the service's own networks it reaches nothing.
    /// An address the node host holds is refused even inside an allowed
    /// range, and with ranges set but no host address supplied every LAN
    /// address is refused. (An IPv4-mapped form of any address never gets
    /// this far: the table of addresses no class may reach refuses it.)
    pub(crate) fn refusal(&self, ip: IpAddr) -> Option<Refusal> {
        let Some(own) = self.own.as_deref() else {
            return Some(Refusal::ADDRESS_CLASS);
        };
        if !lan_address_allowed(ip, &self.ranges, own) {
            return Some(Refusal::ADDRESS_CLASS);
        }
        if self.host.is_empty() {
            return Some(Refusal::HOST_ADDRESSES_UNSET);
        }
        if self.is_host(ip) {
            return Some(Refusal::LAN_HOST_ADDRESS);
        }
        None
    }
}

impl<R: Resolver, C: Connector> Egress<R, C> {
    /// Makes a service with no leases: it refuses every `CONNECT` until a
    /// view arrives.
    pub fn new(resolver: R, connector: C, limits: Limits) -> Arc<Self> {
        Arc::new(Self {
            resolver,
            connector,
            limits,
            leases: Mutex::new(Leases::default()),
            view: Mutex::new(None),
            node_tunnels: Arc::new(AtomicU32::new(0)),
            lan_ranges: Mutex::new(Vec::new()),
            own_networks: Mutex::new(None),
            host_addresses: Mutex::new(Vec::new()),
        })
    }

    fn leases(&self) -> MutexGuard<'_, Leases> {
        self.leases.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells the service which networks it is itself attached to. Called
    /// at start and again at each poll: an address in one of them is never
    /// reached as a LAN address.
    pub fn set_own_networks(&self, networks: Vec<Cidr>) {
        self.set_own_networks_reading(Some(networks));
    }

    /// Like [`set_own_networks`](Self::set_own_networks), with the result of
    /// a reading that may have failed: `None` is "no reading", which
    /// **replaces** an earlier one, so that the LAN class reaches nothing
    /// until the next good reading. Open LAN tunnels are judged again.
    pub fn set_own_networks_reading(&self, networks: Option<Vec<Cidr>>) {
        *self
            .own_networks
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = networks;
        self.recheck_lan();
    }

    /// Closes every open LAN tunnel whose connected address no longer
    /// passes the LAN rules against the ranges and own networks now held
    /// (or all of them when the own networks are unread).
    fn recheck_lan(&self) {
        let policy = self.lan_policy();
        let leases = self.leases();
        for entry in leases.live.values() {
            let inner = entry.inner();
            for tunnel in inner.tunnels.values() {
                let holds = match (tunnel.class, tunnel.addr) {
                    (Class::Lan, Some(addr)) => policy.refusal(addr).is_none(),
                    (Class::External, Some(addr)) => !policy.is_host(addr),
                    (_, None) => true,
                };
                if !holds {
                    let _ = tunnel.kill.send(true);
                }
            }
        }
    }

    /// Records the address a tunnel was connected to, so that it can be
    /// judged again when the ranges or the own networks change. A tunnel
    /// whose address no longer passes is closed at once.
    pub(crate) fn record_address(&self, slot: &TunnelSlot, addr: IpAddr) {
        if let Some(handle) = slot.entry.inner().tunnels.get_mut(&slot.id) {
            handle.addr = Some(addr);
        }
        self.recheck_lan();
    }

    /// Tells the service the node host's own addresses (`/32` and `/128`
    /// entries, or wider). An address in one is never dialled as a LAN
    /// address, and an empty list while LAN ranges are configured refuses
    /// every LAN tunnel. Open LAN tunnels are judged again.
    pub fn set_host_addresses(&self, addresses: Vec<Cidr>) {
        *self
            .host_addresses
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = addresses;
        self.recheck_lan();
    }

    /// The ranges, the own networks and the host addresses the LAN class is
    /// judged against; the own networks are `None` until they were read.
    pub(crate) fn lan_policy(&self) -> LanPolicy {
        LanPolicy {
            ranges: self
                .lan_ranges
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            own: self
                .own_networks
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            host: self
                .host_addresses
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        }
    }

    /// The real cause of a kill: [`TunnelSlot::kill_refusal`], refined for
    /// a LAN tunnel killed on its address to the reason the policy gives
    /// for that address now.
    pub(crate) fn kill_cause(&self, slot: &TunnelSlot, destination: &(String, u16)) -> Refusal {
        let base = slot.kill_refusal(destination);
        if base != Refusal::ADDRESS_CLASS {
            return base;
        }
        let addr = slot
            .entry
            .inner()
            .tunnels
            .get(&slot.id)
            .and_then(|t| t.addr);
        let policy = self.lan_policy();
        let class = slot.entry.inner().tunnels.get(&slot.id).map(|t| t.class);
        addr.and_then(|addr| match class {
            Some(Class::External) => policy.is_host(addr).then_some(Refusal::HOST_ADDRESS),
            _ => policy.refusal(addr),
        })
        .unwrap_or(base)
    }

    /// Applies a view: serves each lease it lists with its destinations,
    /// deadline and cap; narrows a lease whose list shrank, closing its
    /// tunnels to a destination no longer listed; and **drops every lease
    /// the view does not list**, closing its tunnels at once.
    pub fn apply_view(&self, view: &EgressView) {
        let now = Instant::now();
        *self.view.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((now, Duration::from_secs(view.fresh_secs)));
        // The ranges are taken only if this service's own rules pass them:
        // inside private space, clear of every address no class may reach.
        *self
            .lan_ranges
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = view
            .lan_cidrs
            .iter()
            .copied()
            .filter(|range| range.lan_refusal().is_none())
            .collect();
        let mut leases = self.leases();
        let listed: HashSet<LeaseId> = view.leases.iter().map(|l| l.lease).collect();
        let gone: Vec<LeaseId> = leases
            .live
            .keys()
            .filter(|lease| !listed.contains(lease))
            .copied()
            .collect();
        for lease in gone {
            if let Some(entry) = leases.live.remove(&lease) {
                let reports = close_entry(&lease, &entry);
                leases.finished.push_back((lease, now, reports));
            }
        }
        for item in &view.leases {
            let entry = Arc::clone(
                leases
                    .live
                    .entry(item.lease)
                    .or_insert_with(|| Arc::new(LeaseEntry::new())),
            );
            entry.max_bytes.store(item.max_bytes, Ordering::SeqCst);
            // A service that restarted counts from what the controller
            // already has, so the cap holds across the restart.
            entry.bytes.fetch_max(item.carried, Ordering::SeqCst);
            let mut inner = entry.inner();
            inner.closed = false;
            inner.expires = Some(now + Duration::from_secs(item.expires_in_secs));
            inner.destinations = item
                .destinations
                .iter()
                .map(|d| (d.host().to_ascii_lowercase(), d.port()))
                .collect();
            inner.lan = item
                .lan_destinations
                .iter()
                .map(|d| (d.host().to_ascii_lowercase(), d.port()))
                .collect();
            // Narrowing: a tunnel to a destination no longer listed, in
            // either class, is closed now.
            let narrowed: Vec<u64> = inner
                .tunnels
                .iter()
                .filter(|(_, tunnel)| {
                    !inner.destinations.contains(&tunnel.destination)
                        && !inner.lan.contains(&tunnel.destination)
                })
                .map(|(id, _)| *id)
                .collect();
            for id in narrowed {
                if let Some(tunnel) = inner.tunnels.get(&id) {
                    let _ = tunnel.kill.send(true);
                }
            }
        }
        drop(leases);
        self.recheck_lan();
        let mut leases = self.leases();
        while leases.finished.len() > FINISHED_MAX {
            leases.finished.pop_front();
        }
        leases
            .finished
            .retain(|(_, at, _)| now.saturating_duration_since(*at) < FINISHED_KEPT);
    }

    /// Closes every lease and refuses everything until the next view: what
    /// a service does when the controller says a newer service took over.
    pub fn close_all(&self) {
        let now = Instant::now();
        *self.view.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let mut leases = self.leases();
        let all: Vec<LeaseId> = leases.live.keys().copied().collect();
        for lease in all {
            if let Some(entry) = leases.live.remove(&lease) {
                let reports = close_entry(&lease, &entry);
                leases.finished.push_back((lease, now, reports));
            }
        }
    }

    /// The leases the service serves now.
    pub fn leases_served(&self) -> Vec<LeaseId> {
        let mut served: Vec<LeaseId> = self.leases().live.keys().copied().collect();
        served.sort_by_key(|lease| *lease.as_bytes());
        served
    }

    /// Whether the last view is still fresh.
    pub fn view_is_fresh(&self) -> bool {
        self.view
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|(at, fresh)| at.elapsed() <= fresh)
    }

    /// Resolves when the view is stale, missing or closed: at once if it
    /// already is, else when it next could be, looked at again each time a
    /// fresh view moves it. Open tunnels end on it, so that "no answer from
    /// the controller for the view's freshness" closes them, not only
    /// refuses new ones.
    pub(crate) async fn view_gone(&self) {
        loop {
            let expiry = self
                .view
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .map(|(at, fresh)| at + fresh);
            match expiry {
                Some(expiry) if self.view_is_fresh() => {
                    tokio::time::sleep_until(expiry + Duration::from_millis(1)).await;
                }
                _ => return,
            }
        }
    }

    /// The cumulative figures for every lease served, and for those that
    /// left the view within the last ten minutes.
    pub fn usage_reports(&self) -> Vec<UsageReport> {
        let leases = self.leases();
        let mut reports: Vec<UsageReport> = leases
            .live
            .iter()
            .flat_map(|(lease, entry)| entry_reports(lease, entry))
            .collect();
        for (_, _, finished) in &leases.finished {
            reports.extend(finished.iter().cloned());
        }
        reports
    }

    pub(crate) fn entry(&self, lease: &LeaseId) -> Option<Arc<LeaseEntry>> {
        self.leases().live.get(lease).cloned()
    }

    /// Admits a `CONNECT` for `destination` on `lease`: everything that is
    /// decided before the name is resolved. On success the tunnel's slot
    /// is held until it is dropped.
    pub(crate) fn admit(
        &self,
        lease: &LeaseId,
        destination: &(String, u16),
        record_as: &(String, u16),
    ) -> Result<TunnelSlot, Refusal> {
        let outcome = self.admit_inner(lease, destination);
        if let (Err(refusal), Some(entry)) = (&outcome, self.entry(lease)) {
            entry.refuse(record_as, refusal.reason);
        }
        outcome
    }

    fn admit_inner(
        &self,
        lease: &LeaseId,
        destination: &(String, u16),
    ) -> Result<TunnelSlot, Refusal> {
        let now = Instant::now();
        let entry = self.entry(lease).ok_or(Refusal::LEASE_GONE)?;
        if !self.view_is_fresh() {
            return Err(Refusal::STALE_VIEW);
        }
        let mut inner = entry.inner();
        if inner.closed {
            return Err(Refusal::LEASE_GONE);
        }
        let expires = inner.expires.ok_or(Refusal::LEASE_GONE)?;
        if now >= expires {
            return Err(Refusal::LEASE_EXPIRED);
        }
        // The rate limit counts every attempt, refused ones too.
        while inner
            .connects
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) >= self.limits.connect_window)
        {
            inner.connects.pop_front();
        }
        let window = usize::try_from(self.limits.connects_per_window).unwrap_or(usize::MAX);
        if inner.connects.len() >= window {
            return Err(Refusal::RATE);
        }
        inner.connects.push_back(now);
        // The allowlist, before anything is resolved: exact host and port,
        // in either class. An external destination is a DNS name by
        // construction; a LAN one may be an IP literal in canonical text,
        // and then it is matched as that text and never resolved.
        let class = if inner.destinations.contains(destination) {
            Class::External
        } else if inner.lan.contains(destination) {
            Class::Lan
        } else {
            return Err(Refusal::NOT_LISTED);
        };
        if entry.bytes.load(Ordering::SeqCst) >= entry.max_bytes.load(Ordering::SeqCst) {
            return Err(Refusal::BYTE_CAP);
        }
        let open = u32::try_from(inner.tunnels.len()).unwrap_or(u32::MAX);
        if open >= self.limits.tunnels_per_lease {
            return Err(Refusal::LEASE_TUNNELS);
        }
        if self.node_tunnels.fetch_add(1, Ordering::SeqCst) >= self.limits.tunnels_per_node {
            self.node_tunnels.fetch_sub(1, Ordering::SeqCst);
            return Err(Refusal::NODE_TUNNELS);
        }
        let id = inner.next_tunnel;
        inner.next_tunnel += 1;
        let (kill, receiver) = watch::channel(false);
        inner.tunnels.insert(
            id,
            TunnelHandle {
                destination: destination.clone(),
                class,
                addr: None,
                kill,
            },
        );
        inner.used.entry(destination.clone()).or_default().tunnels += 1;
        drop(inner);
        Ok(TunnelSlot {
            entry,
            kill: receiver,
            expires,
            class,
            id,
            node: Arc::clone(&self.node_tunnels),
        })
    }

    /// Tunnels open now, node-wide.
    pub fn open_tunnels(&self) -> u32 {
        self.node_tunnels.load(Ordering::SeqCst)
    }
}

impl LeaseEntry {
    /// Counts a refusal for `destination`: the first eight distinct ones
    /// by name, then together as `other`.
    pub(crate) fn refuse(&self, destination: &(String, u16), reason: &'static str) {
        let mut inner = self.inner();
        let key = (destination.0.clone(), destination.1, reason);
        if inner.refused.contains_key(&key) || inner.refused.len() < MAX_DISTINCT_REFUSALS {
            *inner.refused.entry(key).or_insert(0) += 1;
        } else {
            inner.refused_other += 1;
        }
    }
}

/// Closes every tunnel of an entry that left the view and returns its
/// final figures.
fn close_entry(lease: &LeaseId, entry: &LeaseEntry) -> Vec<UsageReport> {
    {
        let mut inner = entry.inner();
        inner.closed = true;
        for tunnel in inner.tunnels.values() {
            let _ = tunnel.kill.send(true);
        }
        inner.destinations.clear();
        inner.lan.clear();
    }
    entry_reports(lease, entry)
}

fn entry_reports(lease: &LeaseId, entry: &LeaseEntry) -> Vec<UsageReport> {
    let inner = entry.inner();
    let mut reports: Vec<UsageReport> = inner
        .used
        .iter()
        .map(|((host, port), counts)| UsageReport {
            lease: *lease,
            host: host.clone(),
            port: *port,
            reason: String::new(),
            tunnels: counts.tunnels,
            bytes_up: counts.up,
            bytes_down: counts.down,
        })
        .collect();
    reports.extend(
        inner
            .refused
            .iter()
            .map(|((host, port, reason), count)| UsageReport {
                lease: *lease,
                host: host.clone(),
                port: *port,
                reason: (*reason).to_owned(),
                tunnels: *count,
                bytes_up: 0,
                bytes_down: 0,
            }),
    );
    if inner.refused_other > 0 {
        reports.push(UsageReport {
            lease: *lease,
            host: "-".to_owned(),
            port: 1,
            reason: REASON_OTHER.to_owned(),
            tunnels: inner.refused_other,
            bytes_up: 0,
            bytes_down: 0,
        });
    }
    reports
}
