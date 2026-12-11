//! Step 3b-2 store: applications, installations and the grant record
//! (E3b.24, E3b.25, E3b.26, E3b.27, E3b.30 store half).
//!
//! Every transition is audited with actor, target, generation (where the
//! object has one) and operation ID, and a transition whose guard fails
//! changes no row of any 3b table, the member table or the replay table,
//! and writes no audit record ([`snapshot`] compares all of them).

use std::path::Path;

use rusqlite::types::Value;
use stratum_node_core::{DidNostr, EventId, MemberState, Sha256Digest, UnixTime};
use stratum_store::{
    action, ApplicationError, ApplicationState, ArchivePolicy, AuditRecord, ClaimArgs,
    CleanupReport, Consent, GrantRecord, GrantState, InstallBounds, InstallationError,
    InstallationKey, InstallationState, JobCreate, JobError, JobState, KeyDisableReason,
    LeaseState, Mutation, NewApplication, NewInstallation, NewJob, OfferedContainer, Outcome,
    Removal, Store, StoredResponse, WorkspaceMode,
};

use crate::app_keys::admit_active_member;
use crate::common::{admin, at, bound, did, fixture, op, raw, Fixture};

pub(crate) const ORIGIN: &str = "https://stratum.test";

/// A 32-hex identifier.
pub(crate) fn hex_id(n: u32) -> String {
    format!("{n:032x}")
}

/// A store with a bound administrator, and a counter for event IDs.
pub(crate) struct World {
    pub(crate) store: Store,
    next: u16,
    _fx: Fixture,
}

impl World {
    pub(crate) fn new() -> Self {
        let fx = fixture();
        let (store, _) = bound(&fx.path);
        Self {
            store,
            next: 0,
            _fx: fx,
        }
    }

    /// A fresh signed request: unique event ID, the operation ID, the body
    /// digest.
    pub(crate) fn mutation(
        &mut self,
        signer: DidNostr,
        operation: &str,
        body: &str,
        time: UnixTime,
    ) -> Mutation {
        self.next += 1;
        let mut bytes = [0xab; 32];
        bytes[..2].copy_from_slice(&self.next.to_be_bytes());
        Mutation::new(EventId::from_bytes(bytes), signer, time)
            .with_operation_id(op(operation))
            .with_request_sha256(Sha256Digest::of(body.as_bytes()))
    }

    pub(crate) fn approve(&mut self, id: &str) {
        let mutation = self.mutation(admin(), &format!("approve-{id}"), id, at(100));
        self.store
            .approve_application(&mutation, &new_application(id), ok)
            .expect("approve");
    }

    /// Creates an installation of `application` for `owner`, attaches key
    /// `pk` with two containers, and returns the offered rows.
    pub(crate) fn install(
        &mut self,
        owner: DidNostr,
        id: &str,
        application: &str,
        pk: DidNostr,
    ) -> Vec<OfferedContainer> {
        let mutation = self.mutation(owner, &format!("install-{id}"), id, at(110));
        self.store
            .create_installation(
                &mutation,
                &NewInstallation {
                    id: id.to_owned(),
                    application: application.to_owned(),
                    schedule_secs: 300,
                    workspace_mode: WorkspaceMode::None,
                    calendar: None,
                },
                &InstallBounds::UNBOUNDED,
                ok,
            )
            .expect("create installation");
        let offered = offered(pk);
        self.store
            .attach_installation_key(
                id,
                &InstallationKey {
                    pk,
                    origin: ORIGIN.to_owned(),
                },
                &offered,
                at(111),
            )
            .expect("attach key");
        offered
    }

    pub(crate) fn consent(&mut self, owner: DidNostr, id: &str) {
        let grants = self.store.grant_records(id).expect("grants");
        let mutation = self.mutation(owner, &format!("consent-{id}"), id, at(120));
        self.store
            .consent_installation(
                &mutation,
                id,
                &consent_for(&grants),
                &[],
                combine,
                |_| stratum_store::EgressOffer::none(),
                ok,
            )
            .expect("consent");
    }

    /// A member, an approved application and an `active` installation with
    /// an enabled key.
    pub(crate) fn active_installation(
        &mut self,
        owner: DidNostr,
        tag: u8,
        application: &str,
        installation: &str,
        pk: DidNostr,
    ) {
        if self.store.member(owner).expect("member").is_none() {
            admit_active_member(&mut self.store, owner, tag);
        }
        if self.store.application(application).expect("app").is_none() {
            self.approve(application);
        }
        self.install(owner, installation, application, pk);
        self.consent(owner, installation);
    }
}

pub(crate) fn ok<T>(_: &T) -> StoredResponse {
    StoredResponse::new(200, b"{}".to_vec())
}

pub(crate) fn new_application(id: &str) -> NewApplication {
    NewApplication {
        id: id.to_owned(),
        name: "report".to_owned(),
        version: "1.0.0".to_owned(),
        image_id: format!("sha256:{}", "ab".repeat(32)),
        manifest_json: r#"{"name":"report","max_body_bytes":65536}"#.to_owned(),
        egress: stratum_node_core::EgressApproval::default(),
    }
}

pub(crate) fn offered(pk: DidNostr) -> Vec<OfferedContainer> {
    ["reports-input/", "reports/"]
        .into_iter()
        .map(|path| {
            let turtle = format!("<#{path}> acl:agent <{pk}> ; acl:default <{path}> .\n");
            OfferedContainer {
                path: path.to_owned(),
                sha256: *Sha256Digest::of(turtle.as_bytes()).as_bytes(),
                turtle,
            }
        })
        .collect()
}

/// The test's combined hash: the blocks in order, joined by a blank line.
pub(crate) fn combine(grants: &[GrantRecord]) -> [u8; 32] {
    let joined = grants
        .iter()
        .map(|grant| grant.offered_turtle.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    *Sha256Digest::of(joined.as_bytes()).as_bytes()
}

pub(crate) fn consent_for(grants: &[GrantRecord]) -> Consent {
    Consent {
        grant_sha256: combine(grants),
        request: b"{\"grant_sha256\":\"...\",\"read_back\":true}".to_vec(),
        event: b"{\"kind\":27235}".to_vec(),
        egress_terms_sha256: None,
    }
}

/// Every row of every table a 3b-2 transition may touch, the replay table
/// and the audit length.
pub(crate) fn snapshot(path: &Path) -> Vec<String> {
    let conn = raw(path);
    let mut out = Vec::new();
    for table in [
        "application",
        "installation",
        "grant_record",
        "app_key",
        "job",
        "lease",
        "member",
        "request",
        "audit",
        "installation_secret",
        "secret_release",
        "application_egress",
        "installation_egress",
        "egress_usage",
        "egress_day",
    ] {
        // A file older than the table has none to dump.
        let present: bool = conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
                [table],
                |row| row.get(0),
            )
            .expect("table list");
        if !present {
            continue;
        }
        let mut stmt = conn
            .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
            .expect("prepare dump");
        let columns = stmt.column_count();
        let rows = stmt
            .query_map([], |row| {
                (0..columns)
                    .map(|index| row.get::<_, Value>(index).map(|value| format!("{value:?}")))
                    .collect::<Result<Vec<_>, _>>()
            })
            .expect("dump")
            .collect::<Result<Vec<_>, _>>()
            .expect("rows");
        for row in rows {
            out.push(format!("{table}: {}", row.join(" | ")));
        }
    }
    out
}

/// The audit records with `name`, in order.
pub(crate) fn records(store: &Store, name: &str) -> Vec<AuditRecord> {
    store
        .audit_entries(0, 100_000)
        .expect("audit entries")
        .into_iter()
        .map(|entry| entry.record().clone())
        .filter(|record| record.action() == name)
        .collect()
}

/// Asserts a refusal changed nothing anywhere.
pub(crate) fn assert_unchanged(world: &World, before: &[String], what: &str) {
    assert_eq!(
        snapshot(world.store.path()),
        before,
        "{what} changed the store"
    );
}

fn member_generation(store: &Store, owner: DidNostr) -> u64 {
    store
        .member(owner)
        .expect("read")
        .expect("member")
        .generation()
}

/// E3b.30: every application transition is audited with actor, target and
/// operation ID; every failed guard writes nothing; a resend replays.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "walks every application transition in order"
)]
fn e3b_30_application_transitions_are_audited_and_failed_guards_write_nothing() {
    let mut world = World::new();
    let app = hex_id(1);

    // A non-administrator, a malformed identifier: nothing written.
    let before = snapshot(world.store.path());
    let by_member = world.mutation(did(9), "approve-x", "x", at(100));
    assert_eq!(
        world
            .store
            .approve_application(&by_member, &new_application(&app), ok),
        Err(ApplicationError::NotAdministrator)
    );
    let bad_id = world.mutation(admin(), "approve-bad", "bad", at(100));
    assert_eq!(
        world
            .store
            .approve_application(&bad_id, &new_application("NOT-HEX"), ok),
        Err(ApplicationError::InvalidId)
    );
    assert_unchanged(&world, &before, "a refused approval");

    let approve = world.mutation(admin(), "approve-1", "approve", at(100));
    let first = world
        .store
        .approve_application(&approve, &new_application(&app), ok)
        .expect("approve");
    assert!(matches!(first, Outcome::Fresh { .. }));
    let again = world
        .store
        .approve_application(&approve, &new_application(&hex_id(99)), ok)
        .expect("replay");
    assert!(again.is_replayed(), "a resend replays, even with a new id");
    assert!(world
        .store
        .application(&hex_id(99))
        .expect("read")
        .is_none());

    let approved = records(&world.store, action::APPLICATION_APPROVED);
    assert_eq!(approved.len(), 1);
    assert_eq!(approved[0].actor().to_string(), admin().to_string());
    assert_eq!(approved[0].detail()["target"], app);
    assert_eq!(approved[0].detail()["operation_id"], "approve-1");

    // A duplicate identifier: nothing written.
    let before = snapshot(world.store.path());
    let duplicate = world.mutation(admin(), "approve-2", "dup", at(101));
    assert_eq!(
        world
            .store
            .approve_application(&duplicate, &new_application(&app), ok),
        Err(ApplicationError::AlreadyExists)
    );
    // Re-approving an approved application: nothing written.
    let reapprove = world.mutation(admin(), "reapprove-0", "r0", at(101));
    assert_eq!(
        world.store.reapprove_application(&reapprove, &app, ok),
        Err(ApplicationError::InvalidTransition {
            from: ApplicationState::Approved
        })
    );
    assert_unchanged(&world, &before, "a refused application transition");

    let withdraw = world.mutation(admin(), "withdraw-1", "w", at(102));
    world
        .store
        .withdraw_application(&withdraw, &app, ok)
        .expect("withdraw");
    assert_eq!(
        world
            .store
            .application(&app)
            .expect("read")
            .expect("app")
            .state(),
        ApplicationState::Withdrawn
    );
    let withdrawn = records(&world.store, action::APPLICATION_WITHDRAWN);
    assert_eq!(withdrawn.len(), 1);
    assert_eq!(withdrawn[0].detail()["operation_id"], "withdraw-1");
    assert_eq!(
        world.store.approved_applications().expect("catalogue"),
        vec![]
    );

    let before = snapshot(world.store.path());
    let withdraw_again = world.mutation(admin(), "withdraw-2", "w2", at(103));
    assert_eq!(
        world.store.withdraw_application(&withdraw_again, &app, ok),
        Err(ApplicationError::InvalidTransition {
            from: ApplicationState::Withdrawn
        })
    );
    assert_unchanged(&world, &before, "withdrawing twice");

    let reapprove = world.mutation(admin(), "reapprove-1", "r1", at(104));
    world
        .store
        .reapprove_application(&reapprove, &app, ok)
        .expect("reapprove");
    let approved = records(&world.store, action::APPLICATION_APPROVED);
    assert_eq!(approved.len(), 2);
    assert_eq!(approved[1].detail()["from"], "withdrawn");

    let disable = world.mutation(admin(), "disable-1", "d", at(105));
    world
        .store
        .disable_application(&disable, &app, ok)
        .expect("disable");
    assert_eq!(records(&world.store, action::APPLICATION_DISABLED).len(), 1);

    // Disabled is terminal.
    let before = snapshot(world.store.path());
    let (d2, w3, r3) = (
        world_mutation(&mut world, "d2"),
        world_mutation(&mut world, "w3"),
        world_mutation(&mut world, "r3"),
    );
    let results = [
        (
            "disable",
            world.store.disable_application(&d2, &app, ok).map(|_| ()),
        ),
        (
            "withdraw",
            world.store.withdraw_application(&w3, &app, ok).map(|_| ()),
        ),
        (
            "reapprove",
            world.store.reapprove_application(&r3, &app, ok).map(|_| ()),
        ),
    ];
    for (name, result) in results {
        assert_eq!(
            result,
            Err(ApplicationError::InvalidTransition {
                from: ApplicationState::Disabled
            }),
            "{name} from disabled"
        );
    }
    assert_unchanged(&world, &before, "a transition from disabled");
    let listing = world.store.applications().expect("list");
    assert_eq!(listing.len(), 1);
    assert_eq!(listing[0].installations, 0);
}

fn world_mutation(world: &mut World, operation: &str) -> Mutation {
    world.mutation(admin(), operation, operation, at(106))
}

/// E3b.30 and the Application table: disabling gives every installation's
/// key the `application` reason, revokes live leases and cancels jobs, in
/// one transaction, each record naming the operation; the reason is never
/// cleared.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "sets up a lease and checks every effect of one disable"
)]
fn e3b_30_application_disable_disables_keys_revokes_leases_and_cancels_jobs() {
    let mut world = World::new();
    let owner = did(20);
    let app = hex_id(1);
    let inst = hex_id(2);
    let pk = did(40);
    world.active_installation(owner, 20, &app, &inst, pk);
    let generation = member_generation(&world.store, owner);

    for (job, period) in [(hex_id(10), 1), (hex_id(11), 2)] {
        world
            .store
            .create_job(
                &NewJob {
                    id: job,
                    installation: inst.clone(),
                    period,
                },
                generation,
                stratum_store::Actor::System,
                at(200),
            )
            .expect("job");
    }
    let lease = world
        .store
        .claim_lease(&hex_id(10), &claim(hex_id(50), at(210)))
        .expect("claim");

    let disable = world.mutation(admin(), "disable-app", "d", at(220));
    let Outcome::Fresh { value, .. } = world
        .store
        .disable_application(&disable, &app, ok)
        .expect("disable")
    else {
        panic!("fresh");
    };
    assert_eq!(value.keys.len(), 1);
    assert!(value.keys[0].has_reason(KeyDisableReason::Application));
    assert!(!value.keys[0].is_enabled());
    assert_eq!(value.revoked.len(), 1);
    assert_eq!(value.revoked[0].lease, lease.id());
    assert_eq!(value.cancelled.len(), 2);
    assert_eq!(
        world
            .store
            .lease(lease.id())
            .expect("read")
            .expect("lease")
            .state(),
        LeaseState::Revoked
    );
    for job in [hex_id(10), hex_id(11)] {
        assert_eq!(
            world.store.job(&job).expect("read").expect("job").state(),
            JobState::Cancelled
        );
    }
    for name in [
        action::KEY_DISABLED,
        action::LEASE_REVOKED,
        action::APPLICATION_DISABLED,
    ] {
        let found = records(&world.store, name);
        let last = found.last().expect("record");
        assert_eq!(last.detail()["operation_id"], "disable-app", "{name}");
        assert_eq!(last.actor().to_string(), admin().to_string(), "{name}");
    }
    let cancelled = records(&world.store, action::JOB_CANCELLED);
    assert_eq!(cancelled.len(), 2);
    assert!(cancelled.iter().all(
        |record| record.detail()["generation"] == generation.to_string()
            && record.detail()["cause"] == "application"
    ));
    assert_eq!(
        world.store.directory_app_keys().expect("directory"),
        vec![],
        "the key leaves the directory"
    );

    // The `application` reason is never cleared.
    let before = snapshot(world.store.path());
    let key = world.store.app_key(pk).expect("read").expect("key");
    assert!(world
        .store
        .clear_app_key_disable_reason(
            stratum_store::Actor::System,
            pk,
            key.generation(),
            KeyDisableReason::Application,
            None,
            at(230),
        )
        .is_err());
    // A disabled application cannot be installed.
    let install = world.mutation(owner, "install-again", "i", at(231));
    assert_eq!(
        world.store.create_installation(
            &install,
            &NewInstallation {
                id: hex_id(3),
                application: app.clone(),
                schedule_secs: 0,
                workspace_mode: WorkspaceMode::None,
                calendar: None,
            },
            &InstallBounds::UNBOUNDED,
            ok,
        ),
        Err(InstallationError::ApplicationUnavailable {
            state: ApplicationState::Disabled
        })
    );
    assert_unchanged(&world, &before, "clearing `application` or installing");
}

pub(crate) fn claim(lease: String, now: UnixTime) -> ClaimArgs {
    ClaimArgs {
        lease,
        secret_sha256: [7; 32],
        deadline: UnixTime::from_secs(now.as_secs() + 600),
        now,
        max_current: 4,
        max_current_per_member: 4,
    }
}

/// E3b.30: installation creation, key attachment and consent are guarded
/// and audited; consent enables the key, stores the request verbatim and
/// refuses a grant hash the node did not offer.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "walks every installation guard in order"
)]
fn e3b_30_installation_create_attach_consent_are_guarded_and_audited() {
    let mut world = World::new();
    let owner = did(20);
    let app = hex_id(1);
    let inst = hex_id(2);
    let pk = did(40);
    admit_active_member(&mut world.store, owner, 20);
    world.approve(&app);

    let before = snapshot(world.store.path());
    let create = |id: &str, application: &str, schedule_secs| NewInstallation {
        id: id.to_owned(),
        application: application.to_owned(),
        schedule_secs,
        workspace_mode: WorkspaceMode::None,
        calendar: None,
    };
    // Not a member; an unknown application; a bad schedule; a bad id.
    let stranger = world.mutation(did(21), "i-1", "a", at(110));
    assert_eq!(
        world.store.create_installation(
            &stranger,
            &create(&inst, &app, 300),
            &InstallBounds::UNBOUNDED,
            ok
        ),
        Err(InstallationError::MemberNotActive)
    );
    let unknown = world.mutation(owner, "i-2", "b", at(110));
    assert_eq!(
        world.store.create_installation(
            &unknown,
            &create(&inst, &hex_id(9), 300),
            &InstallBounds::UNBOUNDED,
            ok
        ),
        Err(InstallationError::UnknownApplication)
    );
    for (n, schedule) in [(3, 1), (4, 299), (5, 604_801)] {
        let bad = world.mutation(owner, &format!("i-{n}"), &format!("{n}"), at(110));
        assert_eq!(
            world.store.create_installation(
                &bad,
                &create(&inst, &app, schedule),
                &InstallBounds::UNBOUNDED,
                ok
            ),
            Err(InstallationError::InvalidSchedule)
        );
    }
    let bad_id = world.mutation(owner, "i-6", "c", at(110));
    assert_eq!(
        world.store.create_installation(
            &bad_id,
            &create("short", &app, 0),
            &InstallBounds::UNBOUNDED,
            ok
        ),
        Err(InstallationError::InvalidId)
    );
    assert_unchanged(&world, &before, "a refused create");

    let mutation = world.mutation(owner, "install-1", "install", at(110));
    world
        .store
        .create_installation(
            &mutation,
            &create(&inst, &app, 604_800),
            &InstallBounds::UNBOUNDED,
            ok,
        )
        .expect("create");
    let created = world.store.installation(&inst).expect("read").expect("row");
    assert_eq!(created.state(), InstallationState::PendingConsent);
    assert_eq!(created.app_pk(), None);
    assert_eq!(created.generation(), member_generation(&world.store, owner));
    assert_eq!(
        world
            .store
            .installations_without_key()
            .expect("without key")
            .len(),
        1
    );
    let record = records(&world.store, action::INSTALLATION_CREATED).remove(0);
    assert_eq!(record.actor().to_string(), owner.to_string());
    assert_eq!(record.detail()["target"], inst);
    assert_eq!(record.detail()["operation_id"], "install-1");
    assert_eq!(
        record.detail()["generation"],
        created.generation().to_string()
    );

    // A resend with a new id replays rather than creating a second row.
    let replay = world
        .store
        .create_installation(
            &mutation,
            &create(&hex_id(77), &app, 0),
            &InstallBounds::UNBOUNDED,
            ok,
        )
        .expect("replay");
    assert!(replay.is_replayed());
    assert_eq!(world.store.installations().expect("all").len(), 1);

    // Consent before the key exists; attach with a bad grant.
    let before = snapshot(world.store.path());
    let early = world.mutation(owner, "consent-early", "e", at(111));
    assert_eq!(
        world.store.consent_installation(
            &early,
            &inst,
            &consent_for(&[]),
            &[],
            combine,
            |_| stratum_store::EgressOffer::none(),
            ok
        ),
        Err(InstallationError::KeyMissing)
    );
    let key = InstallationKey {
        pk,
        origin: ORIGIN.to_owned(),
    };
    let mut doubled = offered(pk);
    doubled.push(doubled[0].clone());
    for grant in [Vec::new(), doubled] {
        assert_eq!(
            world
                .store
                .attach_installation_key(&inst, &key, &grant, at(111)),
            Err(InstallationError::InvalidGrant)
        );
    }
    assert_unchanged(&world, &before, "a refused attach or early consent");

    let attached = world
        .store
        .attach_installation_key(&inst, &key, &offered(pk), at(111))
        .expect("attach");
    assert_eq!(attached.installation.app_pk(), Some(pk));
    assert!(!attached.key.is_enabled());
    assert_eq!(attached.key.key_rev(), 1);
    assert_eq!(
        attached
            .grants
            .iter()
            .map(|grant| grant.container_path.as_str())
            .collect::<Vec<_>>(),
        ["reports-input/", "reports/"],
        "manifest order is kept"
    );
    assert!(attached
        .grants
        .iter()
        .all(|grant| grant.state == GrantState::Offered));
    let created_key = records(&world.store, action::KEY_CREATED).remove(0);
    assert_eq!(
        created_key.detail()["grant_offered"],
        "reports-input/,reports/"
    );

    let before = snapshot(world.store.path());
    assert_eq!(
        world
            .store
            .attach_installation_key(&inst, &key, &offered(pk), at(112)),
        Err(InstallationError::KeyAlreadyAttached)
    );
    // The administrator is not the owner; a wrong grant hash.
    let grants = world.store.grant_records(&inst).expect("grants");
    let by_admin = world.mutation(admin(), "consent-admin", "a", at(120));
    assert_eq!(
        world.store.consent_installation(
            &by_admin,
            &inst,
            &consent_for(&grants),
            &[],
            combine,
            |_| stratum_store::EgressOffer::none(),
            ok
        ),
        Err(InstallationError::NotOwner)
    );
    let mut wrong = consent_for(&grants);
    wrong.grant_sha256[0] ^= 1;
    let mismatch = world.mutation(owner, "consent-wrong", "w", at(120));
    assert_eq!(
        world.store.consent_installation(
            &mismatch,
            &inst,
            &wrong,
            &[],
            combine,
            |_| stratum_store::EgressOffer::none(),
            ok
        ),
        Err(InstallationError::GrantMismatch)
    );
    assert_unchanged(&world, &before, "a refused consent");

    let consent = world.mutation(owner, "consent-1", "consent", at(120));
    let Outcome::Fresh { value, .. } = world
        .store
        .consent_installation(
            &consent,
            &inst,
            &consent_for(&grants),
            &[],
            combine,
            |_| stratum_store::EgressOffer::none(),
            ok,
        )
        .expect("consent")
    else {
        panic!("fresh");
    };
    assert_eq!(value.installation.state(), InstallationState::Active);
    assert_eq!(value.installation.activated_at(), Some(at(120)));
    assert!(value.key.is_enabled());
    assert_eq!(value.key.key_rev(), 2);
    let stored = world
        .store
        .consent_record(&inst)
        .expect("read")
        .expect("consent stored");
    assert_eq!(stored.request, consent_for(&grants).request);
    assert_eq!(stored.event, consent_for(&grants).event);
    assert!(world
        .store
        .grant_records(&inst)
        .expect("grants")
        .iter()
        .all(|grant| grant.state == GrantState::Consented));
    let recorded = records(&world.store, action::CONSENT_RECORDED).remove(0);
    assert_eq!(recorded.detail()["operation_id"], "consent-1");
    let enabled = records(&world.store, action::KEY_ENABLED).remove(0);
    assert_eq!(enabled.detail()["operation_id"], "consent-1");

    let before = snapshot(world.store.path());
    let twice = world.mutation(owner, "consent-2", "c2", at(121));
    assert_eq!(
        world.store.consent_installation(
            &twice,
            &inst,
            &consent_for(&grants),
            &[],
            combine,
            |_| stratum_store::EgressOffer::none(),
            ok
        ),
        Err(InstallationError::InvalidTransition {
            from: InstallationState::Active
        })
    );
    assert_unchanged(&world, &before, "consenting twice");

    let summaries = world.store.installation_summaries().expect("summaries");
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].grant_state(), Some(GrantState::Consented));
    assert_eq!(summaries[0].application_name, "report");
    assert!(summaries[0]
        .key
        .as_ref()
        .is_some_and(stratum_store::AppKey::is_enabled));
}

/// "Withdrawal, step by step" step 1 and E3b.24: withdrawal commits the
/// installation, the `withdrawal` reason, revoked leases, cancelled jobs
/// and the per-container cleanup list in one transaction; cleanup is
/// pending per container until reported, refused while the owner is
/// suspended and accepted again after resume.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "walks withdrawal and cleanup in order"
)]
fn e3b_24_withdrawal_records_cleanup_pending_until_reported() {
    let mut world = World::new();
    let owner = did(20);
    let app = hex_id(1);
    let inst = hex_id(2);
    let pk = did(40);
    world.active_installation(owner, 20, &app, &inst, pk);
    let generation = member_generation(&world.store, owner);
    for (job, period) in [(hex_id(10), 1), (hex_id(11), 2)] {
        world
            .store
            .create_job(
                &NewJob {
                    id: job,
                    installation: inst.clone(),
                    period,
                },
                generation,
                stratum_store::Actor::System,
                at(200),
            )
            .expect("job");
    }
    let lease = world
        .store
        .claim_lease(&hex_id(10), &claim(hex_id(50), at(210)))
        .expect("claim");
    world
        .store
        .start_lease(lease.id(), "stratum-x", at(211))
        .expect("start");

    // Only the owner withdraws.
    let before = snapshot(world.store.path());
    let by_admin = world.mutation(admin(), "withdraw-admin", "a", at(220));
    assert_eq!(
        world.store.withdraw_installation(&by_admin, &inst, ok),
        Err(InstallationError::NotOwner)
    );
    assert_unchanged(&world, &before, "a withdrawal by another key");

    let withdraw = world.mutation(owner, "withdraw-1", "w", at(220));
    let Outcome::Fresh { value, .. } = world
        .store
        .withdraw_installation(&withdraw, &inst, ok)
        .expect("withdraw")
    else {
        panic!("fresh");
    };
    assert_eq!(value.installation.state(), InstallationState::Withdrawn);
    assert_eq!(value.cleanup_pending, ["reports-input/", "reports/"]);
    assert_eq!(value.revoked.len(), 1);
    assert_eq!(value.cancelled.len(), 2);
    let key = value.key.expect("key");
    assert!(key.has_reason(KeyDisableReason::Withdrawal));
    assert!(!key.is_enabled());
    for name in [
        action::INSTALLATION_WITHDRAWN,
        action::KEY_DISABLED,
        action::LEASE_REVOKED,
        action::JOB_CANCELLED,
    ] {
        let last = records(&world.store, name).pop().expect("record");
        assert_eq!(last.detail()["operation_id"], "withdraw-1", "{name}");
        assert_eq!(last.actor().to_string(), owner.to_string(), "{name}");
    }
    assert_eq!(
        records(&world.store, action::INSTALLATION_WITHDRAWN)[0].detail()["cleanup_pending"],
        "reports-input/,reports/"
    );

    // Terminal; the withdrawal reason is never cleared; late callbacks for
    // the revoked lease change nothing.
    let before = snapshot(world.store.path());
    let again = world.mutation(owner, "withdraw-2", "w2", at(221));
    assert_eq!(
        world.store.withdraw_installation(&again, &inst, ok),
        Err(InstallationError::InvalidTransition {
            from: InstallationState::Withdrawn
        })
    );
    assert!(world
        .store
        .clear_app_key_disable_reason(
            stratum_store::Actor::System,
            pk,
            generation,
            KeyDisableReason::Withdrawal,
            None,
            at(221),
        )
        .is_err());
    assert_eq!(
        world
            .store
            .end_lease_without_result(lease.id(), Some(0), at(222)),
        Err(JobError::LeaseNotCurrent {
            state: LeaseState::Revoked
        })
    );
    // Cleanup naming a container the installation does not grant.
    let unknown = world.mutation(owner, "cleanup-x", "x", at(223));
    assert_eq!(
        world.store.report_cleanup(
            &unknown,
            &inst,
            &CleanupReport {
                containers: vec!["other/".to_owned()],
                event: b"e".to_vec(),
            },
            ok,
        ),
        Err(InstallationError::UnknownContainer {
            path: "other/".to_owned()
        })
    );
    assert_unchanged(&world, &before, "a refused withdrawal or cleanup");

    // One container cleaned: the other stays pending, across a reopen.
    let first = world.mutation(owner, "cleanup-1", "c1", at(224));
    let Outcome::Fresh { value, .. } = world
        .store
        .report_cleanup(
            &first,
            &inst,
            &CleanupReport {
                containers: vec!["reports-input/".to_owned()],
                event: b"event-1".to_vec(),
            },
            ok,
        )
        .expect("cleanup")
    else {
        panic!("fresh");
    };
    assert_eq!(value.reported, ["reports-input/"]);
    assert_eq!(value.cleanup_pending, ["reports/"]);
    let path = world.store.path().to_owned();
    let reopened = Store::open(&path).expect("reopen");
    let summary = reopened
        .installation_summary(&inst)
        .expect("summary")
        .expect("row");
    assert_eq!(summary.cleanup_pending(), ["reports/"]);
    assert_eq!(summary.grant_state(), Some(GrantState::Withdrawn));
    drop(reopened);

    // While the owner is suspended cleanup is refused; after resume it is
    // accepted.
    suspend(&mut world, owner, "suspend-1", at(230));
    let before = snapshot(world.store.path());
    let suspended = world.mutation(owner, "cleanup-2", "c2", at(231));
    let report = CleanupReport {
        containers: vec!["reports/".to_owned()],
        event: b"event-2".to_vec(),
    };
    assert_eq!(
        world.store.report_cleanup(&suspended, &inst, &report, ok),
        Err(InstallationError::MemberNotActive)
    );
    assert_unchanged(&world, &before, "cleanup while suspended");
    resume(&mut world, owner, "resume-1", at(240));
    let after = world.mutation(owner, "cleanup-3", "c3", at(241));
    let Outcome::Fresh { value, .. } = world
        .store
        .report_cleanup(&after, &inst, &report, ok)
        .expect("cleanup after resume")
    else {
        panic!("fresh");
    };
    assert!(value.cleanup_pending.is_empty(), "must be empty");
    let summary = world
        .store
        .installation_summary(&inst)
        .expect("summary")
        .expect("row");
    assert_eq!(summary.grant_state(), Some(GrantState::CleanupReported));
    let reported = records(&world.store, action::GRANT_CLEANUP_REPORTED);
    assert_eq!(reported.len(), 2);
    assert_eq!(reported[1].detail()["operation_id"], "cleanup-3");

    let before = snapshot(world.store.path());
    let nothing = world.mutation(owner, "cleanup-4", "c4", at(242));
    assert_eq!(
        world.store.report_cleanup(&nothing, &inst, &report, ok),
        Err(InstallationError::NothingToReport)
    );
    assert_unchanged(&world, &before, "a cleanup with nothing pending");
    // The resume left the withdrawn key disabled.
    assert!(!world
        .store
        .app_key(pk)
        .expect("read")
        .expect("key")
        .is_enabled());
}

/// A `pending_consent` installation withdraws with no key, and the key a
/// later attach would record is refused.
#[test]
fn e3b_30_withdrawal_before_the_key_is_attached() {
    let mut world = World::new();
    let owner = did(20);
    let app = hex_id(1);
    let inst = hex_id(2);
    admit_active_member(&mut world.store, owner, 20);
    world.approve(&app);
    let mutation = world.mutation(owner, "install-1", "i", at(110));
    world
        .store
        .create_installation(
            &mutation,
            &NewInstallation {
                id: inst.clone(),
                application: app,
                schedule_secs: 0,
                workspace_mode: WorkspaceMode::None,
                calendar: None,
            },
            &InstallBounds::UNBOUNDED,
            ok,
        )
        .expect("create");
    let withdraw = world.mutation(owner, "withdraw-1", "w", at(111));
    let Outcome::Fresh { value, .. } = world
        .store
        .withdraw_installation(&withdraw, &inst, ok)
        .expect("withdraw")
    else {
        panic!("fresh");
    };
    assert_eq!(value.key, None);
    assert!(value.cleanup_pending.is_empty(), "must be empty");
    assert!(
        world
            .store
            .installations_without_key()
            .expect("rows")
            .is_empty(),
        "must be empty"
    );

    let before = snapshot(world.store.path());
    assert_eq!(
        world.store.attach_installation_key(
            &inst,
            &InstallationKey {
                pk: did(40),
                origin: ORIGIN.to_owned(),
            },
            &offered(did(40)),
            at(112),
        ),
        Err(InstallationError::InvalidTransition {
            from: InstallationState::Withdrawn
        })
    );
    assert_unchanged(&world, &before, "attaching to a withdrawn installation");
}

pub(crate) fn suspend(world: &mut World, owner: DidNostr, operation: &str, time: UnixTime) {
    let mutation = world.mutation(admin(), operation, operation, time);
    world
        .store
        .suspend_member(&mutation, owner, |_| ok(&()))
        .expect("suspend");
}

pub(crate) fn resume(world: &mut World, owner: DidNostr, operation: &str, time: UnixTime) {
    let mutation = world.mutation(admin(), operation, operation, time);
    world
        .store
        .resume_member(&mutation, owner, |_| ok(&()))
        .expect("resume");
}

/// E3b.25 (store half): suspension revokes the member's live leases and
/// cancels their pending jobs in its own transaction, with the operation
/// on each record; another member's work is untouched.
#[test]
fn e3b_25_suspension_revokes_leases_and_cancels_pending_jobs() {
    let mut world = World::new();
    let (a, b) = (did(20), did(21));
    let app = hex_id(1);
    world.active_installation(a, 20, &app, &hex_id(2), did(40));
    world.active_installation(b, 21, &app, &hex_id(3), did(41));
    for (job, inst, owner) in [(hex_id(10), hex_id(2), a), (hex_id(11), hex_id(3), b)] {
        let generation = member_generation(&world.store, owner);
        world
            .store
            .create_job(
                &NewJob {
                    id: job,
                    installation: inst,
                    period: 1,
                },
                generation,
                stratum_store::Actor::System,
                at(200),
            )
            .expect("job");
    }
    let generation_b = member_generation(&world.store, b);
    world
        .store
        .create_job(
            &NewJob {
                id: hex_id(12),
                installation: hex_id(3),
                period: 2,
            },
            generation_b,
            stratum_store::Actor::System,
            at(200),
        )
        .expect("pending job");
    let lease_a = world
        .store
        .claim_lease(&hex_id(10), &claim(hex_id(50), at(210)))
        .expect("claim a");
    let lease_b = world
        .store
        .claim_lease(&hex_id(11), &claim(hex_id(51), at(210)))
        .expect("claim b");
    assert!(world.store.lease_launchable(lease_b.id()).expect("check"));

    suspend(&mut world, b, "suspend-b", at(220));
    assert_eq!(
        world
            .store
            .lease(lease_b.id())
            .expect("read")
            .expect("lease")
            .state(),
        LeaseState::Revoked
    );
    assert!(!world.store.lease_launchable(lease_b.id()).expect("check"));
    for job in [hex_id(11), hex_id(12)] {
        assert_eq!(
            world.store.job(&job).expect("read").expect("job").state(),
            JobState::Cancelled
        );
    }
    assert!(world
        .store
        .app_key(did(41))
        .expect("read")
        .expect("key")
        .has_reason(KeyDisableReason::Suspension));
    let revoked = records(&world.store, action::LEASE_REVOKED);
    assert_eq!(revoked.len(), 1);
    assert_eq!(revoked[0].detail()["operation_id"], "suspend-b");
    assert_eq!(revoked[0].detail()["cause"], "suspension");
    assert_eq!(records(&world.store, action::JOB_CANCELLED).len(), 2);

    // A's lease and job are untouched; B's installation keeps its state.
    assert_eq!(
        world
            .store
            .lease(lease_a.id())
            .expect("read")
            .expect("lease")
            .state(),
        LeaseState::Claimed
    );
    assert!(world.store.lease_launchable(lease_a.id()).expect("check"));
    assert_eq!(
        world
            .store
            .installation(&hex_id(3))
            .expect("read")
            .expect("row")
            .state(),
        InstallationState::Active
    );
    assert_eq!(world.store.current_leases_of(b).expect("leases").len(), 0);
    assert_eq!(world.store.current_lease_count().expect("count"), 1);
}

/// E3b.26: resume enables only the keys the suspension alone disabled. A
/// never-consented installation's key stays disabled, an application
/// disabled during the suspension keeps its key disabled, and cancelled
/// jobs stay cancelled.
#[test]
fn e3b_26_resume_enables_only_keys_disabled_only_by_the_suspension() {
    let mut world = World::new();
    let owner = did(20);
    let (app_live, app_dead) = (hex_id(1), hex_id(4));
    world.active_installation(owner, 20, &app_live, &hex_id(2), did(40));
    world.active_installation(owner, 20, &app_dead, &hex_id(3), did(41));
    world.install(owner, &hex_id(5), &app_live, did(42));
    let generation = member_generation(&world.store, owner);
    world
        .store
        .create_job(
            &NewJob {
                id: hex_id(10),
                installation: hex_id(2),
                period: 1,
            },
            generation,
            stratum_store::Actor::System,
            at(200),
        )
        .expect("job");

    suspend(&mut world, owner, "suspend-1", at(210));
    let disable = world.mutation(admin(), "disable-dead", "d", at(215));
    world
        .store
        .disable_application(&disable, &app_dead, ok)
        .expect("disable");
    resume(&mut world, owner, "resume-1", at(220));

    let key = |pk| world.store.app_key(pk).expect("read").expect("key");
    assert!(key(did(40)).is_enabled(), "suspension alone: enabled again");
    assert!(!key(did(41)).is_enabled(), "application disabled meanwhile");
    assert!(
        !key(did(42)).is_enabled(),
        "a pending_consent key was never enabled and stays disabled"
    );
    assert!(!key(did(42)).has_reason(KeyDisableReason::Suspension));
    assert_eq!(
        world
            .store
            .job(&hex_id(10))
            .expect("read")
            .expect("job")
            .state(),
        JobState::Cancelled
    );
    let enabled = records(&world.store, action::KEY_ENABLED);
    let by_resume: Vec<_> = enabled
        .iter()
        .filter(|record| {
            record.detail().get("operation_id").map(String::as_str) == Some("resume-1")
        })
        .collect();
    assert_eq!(by_resume.len(), 1);
    assert_eq!(by_resume[0].detail()["target"], did(40).to_string());
}

/// E3b.27 (store half): removal marks the member's `pending_consent` and
/// `active` installations `removed` and their keys for destruction; a
/// `withdrawn` installation stays `withdrawn`; the next generation starts
/// with no installations; the earlier generation's job cannot be claimed.
#[test]
fn e3b_27_removal_marks_installations_removed() {
    let mut world = World::new();
    let owner = did(20);
    let app = hex_id(1);
    world.active_installation(owner, 20, &app, &hex_id(2), did(40));
    world.install(owner, &hex_id(3), &app, did(41));
    world.active_installation(owner, 20, &app, &hex_id(4), did(42));
    let withdraw = world.mutation(owner, "withdraw-4", "w", at(150));
    world
        .store
        .withdraw_installation(&withdraw, &hex_id(4), ok)
        .expect("withdraw");
    let generation = member_generation(&world.store, owner);
    world
        .store
        .create_job(
            &NewJob {
                id: hex_id(10),
                installation: hex_id(2),
                period: 1,
            },
            generation,
            stratum_store::Actor::System,
            at(200),
        )
        .expect("job");

    suspend(&mut world, owner, "suspend-1", at(210));
    let remove = world.mutation(admin(), "remove-1", "r", at(220));
    world
        .store
        .remove_member(
            &remove,
            owner,
            &Removal {
                archive: ArchivePolicy::Waived,
                grace: std::time::Duration::from_secs(120),
            },
            |_| ok(&()),
        )
        .expect("remove");
    assert_eq!(
        world
            .store
            .member(owner)
            .expect("read")
            .expect("member")
            .state(),
        MemberState::Removed
    );
    let state = |id: u32| {
        world
            .store
            .installation(&hex_id(id))
            .expect("read")
            .expect("row")
            .state()
    };
    assert_eq!(state(2), InstallationState::Removed);
    assert_eq!(state(3), InstallationState::Removed);
    assert_eq!(state(4), InstallationState::Withdrawn);
    let removed = records(&world.store, action::INSTALLATION_REMOVED);
    assert_eq!(removed.len(), 2);
    assert!(removed.iter().all(|record| {
        record.detail()["operation_id"] == "remove-1"
            && record.detail()["generation"] == generation.to_string()
            && record.actor().to_string() == admin().to_string()
    }));
    for pk in [did(40), did(41), did(42)] {
        let key = world.store.app_key(pk).expect("read").expect("key");
        assert!(key.is_destroy_pending() && !key.is_enabled());
    }
    assert!(
        world
            .store
            .installations_of(owner, generation + 1)
            .expect("next generation")
            .is_empty(),
        "must be empty"
    );

    let before = snapshot(world.store.path());
    assert_eq!(
        world
            .store
            .claim_lease(&hex_id(10), &claim(hex_id(50), at(230))),
        Err(JobError::JobNotPending {
            state: JobState::Cancelled
        })
    );
    assert_unchanged(&world, &before, "a claim for the removed generation");
}

/// E3b.4a (store half): the owner's resume removes `restore` only, only for an
/// `active` installation; a second resume writes nothing.
#[test]
fn e3b_4a_resume_after_restore_removes_restore_only() {
    let mut world = World::new();
    let owner = did(20);
    let app = hex_id(1);
    world.active_installation(owner, 20, &app, &hex_id(2), did(40));
    world.active_installation(owner, 20, &app, &hex_id(3), did(41));
    let withdraw = world.mutation(owner, "withdraw-3", "w", at(150));
    world
        .store
        .withdraw_installation(&withdraw, &hex_id(3), ok)
        .expect("withdraw");
    world
        .store
        .mark_all_app_keys_restored_with_operation(at(160), "restore-1")
        .expect("restore keys");

    let before = snapshot(world.store.path());
    let by_admin = world.mutation(admin(), "resume-admin", "a", at(170));
    assert_eq!(
        world
            .store
            .resume_installation_after_restore(&by_admin, &hex_id(2), ok),
        Err(InstallationError::NotOwner)
    );
    let withdrawn = world.mutation(owner, "resume-3", "r3", at(170));
    assert_eq!(
        world
            .store
            .resume_installation_after_restore(&withdrawn, &hex_id(3), ok),
        Err(InstallationError::InvalidTransition {
            from: InstallationState::Withdrawn
        })
    );
    assert_unchanged(&world, &before, "a refused resume");

    let resume = world.mutation(owner, "resume-2", "r2", at(171));
    let Outcome::Fresh { value, .. } = world
        .store
        .resume_installation_after_restore(&resume, &hex_id(2), ok)
        .expect("resume")
    else {
        panic!("fresh");
    };
    assert!(value.key.is_enabled());
    assert!(!value.key.has_reason(KeyDisableReason::Restore));
    let resumed = records(&world.store, action::INSTALLATION_RESUMED).remove(0);
    assert_eq!(resumed.detail()["operation_id"], "resume-2");
    assert_eq!(resumed.actor().to_string(), owner.to_string());

    let before = snapshot(world.store.path());
    let twice = world.mutation(owner, "resume-2b", "r2b", at(172));
    assert_eq!(
        world
            .store
            .resume_installation_after_restore(&twice, &hex_id(2), ok),
        Err(InstallationError::NotRestored)
    );
    assert_unchanged(&world, &before, "a second resume");
    let run = world_mutation_for(&mut world, owner, "run-1");
    let job = world
        .store
        .run_installation(
            &run,
            &NewJob {
                id: hex_id(10),
                installation: hex_id(2),
                period: 7,
            },
            ok,
        )
        .expect("run");
    assert!(matches!(
        job,
        Outcome::Fresh {
            value: JobCreate::Created(_),
            ..
        }
    ));
}

fn world_mutation_for(world: &mut World, signer: DidNostr, operation: &str) -> Mutation {
    world.mutation(signer, operation, operation, at(180))
}
