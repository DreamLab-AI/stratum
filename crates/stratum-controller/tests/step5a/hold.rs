//! The hold on the wrap path (FR2), the release route (FR4), and a hold
//! that a configuration apply and a restart leave in place.

use std::path::PathBuf;

use serde_json::{json, Value};
use stratum_controller::RESTORED_ACTION;
use stratum_node_core::{DidNostr, DEFAULT_FEDERATION_KIND};
use stratum_store::{Actor, AuditDetail};

use crate::common::{admin, bind, op, stranger, Node, PodStandIn, Req, Resp, Start, Volume};
use crate::peer::{deliver, PeerSigner};

/// The relay every peer here names. Nothing connects to it.
const RELAY: &str = "wss://relay.stratum.example";

/// The real time, which a node's clock is set to: a peer's signer dates its
/// wraps by the real clock.
pub(crate) fn real_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time")
        .as_secs()
}

/// Which restore a node was restored by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Restore {
    /// Before Step 5: no `hold` key; an apply also ends the hold.
    Earlier,
    /// Step 5 on: held until the administrator's release.
    Step5,
}

/// Whether a node's `federation.egress_enabled` is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Egress {
    On,
    Off,
}

/// A bound node with federation egress as given, on a volume it can be stopped
/// and started again on.
pub(crate) struct Held {
    pub(crate) node: Node,
    pub(crate) volume: Volume,
    pod: PodStandIn,
    ca: Option<PathBuf>,
}

impl Held {
    /// A bound node, not restored, with `federation.egress_enabled` as
    /// given and the federation CA file `ca` when there is one.
    pub(crate) fn start(egress: Egress, ca: Option<PathBuf>) -> Self {
        Self::start_with(egress, ca, &[])
    }

    /// As [`Held::start`], with `extra` configuration changes in the claim.
    pub(crate) fn start_with(egress: Egress, ca: Option<PathBuf>, extra: &[Value]) -> Self {
        let volume = Volume::new();
        let pod = PodStandIn::start(volume.pods.clone());
        let node = boot(&volume, &pod, ca.as_ref());
        let mut changes =
            vec![json!({"path": "federation.egress_enabled", "value": egress == Egress::On})];
        changes.extend_from_slice(extra);
        bind(&node, &volume, &changes);
        Self {
            node,
            volume,
            pod,
            ca,
        }
    }

    /// Stops the node and starts it again on the same volume.
    pub(crate) fn restart(self) -> Self {
        let Self {
            node,
            volume,
            pod,
            ca,
        } = self;
        node.stop();
        let node = boot(&volume, &pod, ca.as_ref());
        Self {
            node,
            volume,
            pod,
            ca,
        }
    }

    /// Stops the node, appends the record `stratumd restore` writes, and
    /// starts it again: the node as a restore leaves it.
    pub(crate) fn restart_restored(self, restore: Restore) -> Self {
        self.restart_restored_then(restore, || ())
    }

    /// As [`restart_restored`](Self::restart_restored), running `before_boot`
    /// once the old node is stopped and the restore recorded, and before the
    /// restored node boots: a test that counts relay dials zeroes its counter
    /// there, so a dial made at start-up is counted.
    pub(crate) fn restart_restored_then(
        self,
        restore: Restore,
        before_boot: impl FnOnce(),
    ) -> Self {
        self.restart_with(restore, Checked::Passed, before_boot)
    }

    /// The restored node on which `verify-restore` has not passed.
    pub(crate) fn restart_restored_unverified(self, restore: Restore) -> Self {
        self.restart_with(restore, Checked::Never, || ())
    }

    fn restart_with(self, restore: Restore, checked: Checked, before_boot: impl FnOnce()) -> Self {
        let Self {
            node,
            volume,
            pod,
            ca,
        } = self;
        node.stop();
        let mut store = stratum_store::Store::open(volume.state.join("stratum.db")).expect("store");
        let now = stratum_node_core::UnixTime::from_secs(real_now());
        match restore {
            Restore::Step5 => store.record_restore(now, Actor::Operator, &AuditDetail::new()),
            Restore::Earlier => store.record_restore_before_step_5(now, Actor::Operator),
        }
        .expect("a restore record");
        if matches!(checked, Checked::Passed) {
            record_verified(&mut store);
        }
        drop(store);
        before_boot();
        let node = boot(&volume, &pod, ca.as_ref());
        Self {
            node,
            volume,
            pod,
            ca,
        }
    }
}

/// Whether `verify-restore` has passed on the restored node.
#[derive(Clone, Copy)]
enum Checked {
    Passed,
    Never,
}

/// Records a pass of `verify-restore` for the restore that holds the node,
/// as `stratumd verify-restore` does once its checks pass.
pub(crate) fn record_verified(store: &mut stratum_store::Store) {
    let restore = store.held_restore().expect("hold").expect("held");
    store
        .record_restore_verified(stratum_node_core::UnixTime::from_secs(real_now()), &restore)
        .expect("a verified record");
}

pub(crate) fn boot(volume: &Volume, pod: &PodStandIn, ca: Option<&PathBuf>) -> Node {
    let ca = ca.cloned();
    let node = Start::new(volume, pod)
        .tune(move |options| match ca {
            Some(path) => options.with_federation_ca_file(path),
            None => options,
        })
        .run();
    node.clock.set(real_now());
    node
}

/// What `/readyz` says of the hold.
pub(crate) fn restored(node: &Node) -> bool {
    node.admin(Req::get("/readyz")).json()["restored"]
        .as_bool()
        .expect("readyz reports restored")
}

/// The administrator's signed release, with operation ID `operation`.
pub(crate) fn release(node: &Node, operation: &str) -> Resp {
    node.admin_post(
        &admin(),
        "/api/v1/restore/release",
        json!({"node": node.did.to_string(), "operation_id": operation})
            .to_string()
            .as_bytes(),
    )
}

/// An administrator's configuration apply of `changes`.
pub(crate) fn apply(node: &Node, changes: &[Value]) {
    let head = node.admin_get(&admin(), "/api/v1/config").json()["head_revision"]
        .as_u64()
        .expect("head");
    let body = json!({
        "node": node.did.to_string(),
        "operation_id": op("apply"),
        "base_revision": head,
        "changes": changes,
    });
    let applied = node.admin_post(
        &admin(),
        "/api/v1/config/apply",
        body.to_string().as_bytes(),
    );
    assert_eq!(applied.status, 200, "apply: {}", applied.text());
}

/// Adds `peer` as trusted both ways for the default federation kind.
pub(crate) fn trust(node: &Node, peer: DidNostr, relay: &str) {
    trust_kinds(node, peer, relay, &[DEFAULT_FEDERATION_KIND]);
}

/// Adds `peer` as trusted both ways for `kinds`.
pub(crate) fn trust_kinds(node: &Node, peer: DidNostr, relay: &str, kinds: &[u16]) {
    let added = node.admin_post(
        &admin(),
        "/api/v1/federation/peers",
        json!({
            "node": node.did.to_string(),
            "peer": peer.to_string(),
            "relay_url": relay,
            "directions": "both",
            "allowed_kinds": kinds,
            "operation_id": op("peer"),
        })
        .to_string()
        .as_bytes(),
    );
    assert_eq!(added.status, 200, "add peer: {}", added.text());
}

/// The audit records of `action`, oldest first.
pub(crate) fn audited(
    node: &Node,
    action: &str,
) -> Vec<(u64, std::collections::BTreeMap<String, String>)> {
    node.store()
        .audit_entries(0, 1_000_000)
        .expect("audit")
        .into_iter()
        .filter(|entry| entry.record().action() == action)
        .map(|entry| (entry.sequence(), entry.record().detail().clone()))
        .collect()
}

/// How many inbox rows the node holds.
pub(crate) fn inbox_rows(node: &Node) -> usize {
    node.store().federation_inbox(1_000).expect("inbox").len()
}

/// FR4: a restore of Step 5 holds the node past a configuration apply and
/// past a restart; only the release ends it.
#[test]
fn fr4_an_apply_and_a_restart_leave_the_hold_in_place() {
    let s = Held::start(Egress::On, None).restart_restored(Restore::Step5);
    assert!(restored(&s.node), "held after the restore");
    apply(
        &s.node,
        &[json!({"path": "federation.egress_enabled", "value": false})],
    );
    assert!(restored(&s.node), "an apply does not release it");
    let s = s.restart();
    assert!(restored(&s.node), "a restart does not release it");
}

/// FR4: the release is the administrator's, signed, one audit record
/// naming the restore it ends; a resend of the same operation answers from
/// the store and writes nothing; the node stays released after a restart;
/// a node that is not held refuses a new release with 409.
#[test]
fn fr4_the_release_is_signed_audited_replayable_and_lasting() {
    let s = Held::start(Egress::On, None).restart_restored(Restore::Step5);
    let node = &s.node;
    let restore_seq = audited(node, RESTORED_ACTION).pop().expect("restore").0;

    let outsider = node.admin_post(
        &stranger(),
        "/api/v1/restore/release",
        json!({"node": node.did.to_string(), "operation_id": op("release")})
            .to_string()
            .as_bytes(),
    );
    assert_eq!(
        outsider.status,
        403,
        "not the administrator: {}",
        outsider.text()
    );
    let elsewhere = node.admin_post(
        &admin(),
        "/api/v1/restore/release",
        json!({"node": stranger().public().to_string(), "operation_id": op("release")})
            .to_string()
            .as_bytes(),
    );
    assert_eq!(elsewhere.status, 403, "another node: {}", elsewhere.text());
    assert!(restored(node), "refusals leave it held");
    assert_eq!(
        audited(node, "node.restore_released").len(),
        0,
        "refusals write no release record"
    );

    let operation = op("release");
    let first = release(node, &operation);
    assert_eq!(first.status, 200, "release: {}", first.text());
    assert_eq!(first.json()["released"], json!(true));
    assert!(!restored(node), "released");
    let records = audited(node, "node.restore_released");
    assert_eq!(records.len(), 1, "one audit record");
    assert_eq!(
        records[0].1.get("restore_sequence"),
        Some(&restore_seq.to_string()),
        "it names the restore it ends"
    );
    assert_eq!(first.json()["audit_sequence"], json!(records[0].0));

    node.clock.advance(1);
    let again = release(node, &operation);
    assert_eq!(again.status, 200, "a resend: {}", again.text());
    assert_eq!(again.body, first.body, "the stored answer, byte for byte");
    assert_eq!(
        audited(node, "node.restore_released").len(),
        1,
        "nothing written"
    );

    node.clock.advance(1);
    let next = release(node, &op("release"));
    assert_eq!(next.status, 409, "nothing to release: {}", next.text());

    let s = s.restart();
    assert!(!restored(&s.node), "released after a restart");
}

/// FR4: the signed release event itself, resent after a second restore, is
/// not answered with the stored 200. The stored answer is found by event ID
/// before the release's binding to a restore is checked, so the handler
/// must refuse it while the node is held again.
#[test]
fn fr4_a_release_resent_after_a_second_restore_is_refused_not_replayed() {
    let s = Held::start(Egress::On, None).restart_restored(Restore::Step5);
    let body = json!({"node": s.node.did.to_string(), "operation_id": op("release")}).to_string();
    let req = s
        .node
        .admin_post_req(&admin(), "/api/v1/restore/release", body.as_bytes());
    let first = s.node.admin(req.clone());
    assert_eq!(first.status, 200, "release: {}", first.text());
    assert!(!restored(&s.node));
    let again = s.node.admin(req.clone());
    assert_eq!(
        again.status, 200,
        "a resend while released is the stored answer"
    );
    assert_eq!(again.body, first.body);

    // Backed up after the release and restored again: held once more. A real
    // restore is offline and the node restarts on a new address, which a
    // signed request's URL would not match, so the record is written to the
    // running node's store; the handler reads the hold from the audit chain.
    s.node
        .store()
        .record_restore(
            stratum_node_core::UnixTime::from_secs(real_now()),
            Actor::Operator,
            &AuditDetail::new(),
        )
        .expect("a second restore record");
    assert!(s.node.store().restore_hold().expect("hold").is_held());
    let resent = s.node.admin(req);
    assert_eq!(resent.status, 409, "the old event: {}", resent.text());
    assert!(
        resent.text().contains("earlier restore"),
        "it says why: {}",
        resent.text()
    );
    assert!(s.node.store().restore_hold().expect("hold").is_held());
    assert_eq!(
        audited(&s.node, "node.restore_released").len(),
        1,
        "nothing new written"
    );
    // The pass recorded for the first restore does not count for this one.
    let unverified = release(&s.node, &op("release"));
    assert_eq!(unverified.status, 409, "old pass: {}", unverified.text());
    assert!(
        unverified.text().contains("verify-restore"),
        "it says why: {}",
        unverified.text()
    );
    assert!(s.node.store().restore_hold().expect("hold").is_held());
    record_verified(&mut s.node.store());
    s.node.clock.advance(1);
    let fresh = release(&s.node, &op("release"));
    assert_eq!(fresh.status, 200, "a new release works: {}", fresh.text());
    assert!(!s.node.store().restore_hold().expect("hold").is_held());
}

/// D08: a restore recorded before Step 5 (no `hold` key) is held like any
/// other: an apply no longer ends it, before or after a restart, and the
/// release needs a pass of `verify-restore`.
#[test]
fn d08_a_restore_from_before_step_5_is_ended_only_by_a_verified_release() {
    let s = Held::start(Egress::On, None).restart_restored_unverified(Restore::Earlier);
    assert!(restored(&s.node), "held until it is released");
    apply(
        &s.node,
        &[json!({"path": "federation.egress_enabled", "value": true})],
    );
    assert!(restored(&s.node), "an apply does not end it");
    let s = s.restart();
    assert!(restored(&s.node), "nor does an apply and a restart");
    let refused = release(&s.node, &op("release"));
    assert_eq!(refused.status, 409, "unverified: {}", refused.text());
    assert!(restored(&s.node));

    record_verified(&mut s.node.store());
    s.node.clock.advance(1);
    let released = release(&s.node, &op("release"));
    assert_eq!(released.status, 200, "release: {}", released.text());
    assert!(!restored(&s.node));
}

/// FR2: while the node is held, a wrap that reaches it is dropped before
/// the signer unwraps it: no inbox row, no audit row, and nothing seen, so
/// the same wrap delivered after the release is committed once.
#[test]
fn fr2_a_wrap_is_dropped_while_held_and_taken_once_after_the_release() {
    let s = Held::start(Egress::On, None);
    let peer = PeerSigner::start();
    trust(&s.node, peer.did, RELAY);
    let s = s.restart_restored(Restore::Step5);
    let node = &s.node;
    let (wrap, rumor_id) = peer.wrap(
        node.did,
        DEFAULT_FEDERATION_KIND,
        Vec::new(),
        "while held".to_owned(),
        node.now(),
    );
    let before = node.audit_len();
    deliver(node, &wrap);
    assert_eq!(inbox_rows(node), 0, "no inbox row while held");
    assert_eq!(node.audit_len(), before, "no audit row while held");

    let released = release(node, &op("release"));
    assert_eq!(released.status, 200, "release: {}", released.text());
    deliver(node, &wrap);
    let rows = node.store().federation_inbox(10).expect("inbox");
    assert_eq!(rows.len(), 1, "taken once released");
    assert_eq!(rows[0].rumor_id, rumor_id);
    assert_eq!(rows[0].sender, peer.did);
    deliver(node, &wrap);
    assert_eq!(inbox_rows(node), 1, "and deduplicated as before");
}
