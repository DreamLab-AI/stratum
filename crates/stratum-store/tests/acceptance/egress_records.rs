//! Step 4f, slice 3, the store half: SJ84 (the approval), SJ87 to SJ89
//! (the consent binds the node's own computation), SJ92 (which leases the
//! view may list), SJ104 to SJ106 (usage, audit, the day), SJ108 (the
//! migration from schema 8) and SJ109 (the reserved names).

use stratum_node_core::{EgressApproval, EgressDestination, EgressTerms, LanDestination, UnixTime};

const ON: EgressApproval = EgressApproval {
    external: true,
    lan: false,
    actuation: false,
};
const OFF: EgressApproval = EgressApproval {
    external: false,
    lan: false,
    actuation: false,
};
use stratum_store::{
    action, Actor, AppendAuditError, AuditDetail, EgressOffer, EgressUsageRow, InstallationError,
    InvalidActionError, JobCreate, NewJob, Outcome, Store, MAX_REFUSALS_PER_LEASE,
    MAX_USAGE_DESTINATIONS_PER_LEASE, SECS_PER_DAY,
};

use crate::catalogue::{
    assert_unchanged, claim, combine, consent_for, hex_id, new_application, ok, records, snapshot,
    suspend, World,
};
use crate::common::{admin, at, back_to_schema_8, back_to_schema_9, did, raw};

const OWNER: u8 = 20;
const APPLICATION: u32 = 1;
const INSTALLATION: u32 = 2;

fn dest(host: &str, port: u16) -> EgressDestination {
    EgressDestination::new(host, port).expect("destination")
}

/// The terms the node would compute for the installation: what the
/// consent's closure returns in these tests.
fn terms(destinations: Vec<EgressDestination>) -> EgressTerms {
    EgressTerms::new(
        installation_id(),
        application_id(),
        destinations,
        vec!["api_token".to_owned()],
    )
}

fn installation_id() -> stratum_node_core::InstallationId {
    let mut bytes = [0; 16];
    bytes[12..].copy_from_slice(&INSTALLATION.to_be_bytes());
    stratum_node_core::InstallationId::from_bytes(bytes)
}

fn application_id() -> stratum_node_core::ApplicationId {
    let mut bytes = [0; 16];
    bytes[12..].copy_from_slice(&APPLICATION.to_be_bytes());
    stratum_node_core::ApplicationId::from_bytes(bytes)
}

fn offer_of(terms: &EgressTerms) -> EgressOffer {
    EgressOffer {
        destinations: terms.destinations().to_vec(),
        lan: terms.lan().to_vec(),
        actuates: terms.actuates(),
        secrets: terms.secrets().to_vec(),
        terms_sha256: *terms.sha256().as_bytes(),
    }
}

/// A member, an application (approved for egress as asked) and an
/// installation that is `pending_consent`, with its key attached.
fn pending(approval: EgressApproval) -> World {
    let mut world = World::new();
    crate::app_keys::admit_active_member(&mut world.store, did(OWNER), OWNER);
    let mutation = world.mutation(admin(), "approve-app", "app", at(100));
    let mut new = new_application(&hex_id(APPLICATION));
    new.egress = approval;
    world
        .store
        .approve_application(&mutation, &new, ok)
        .expect("approve");
    world.install(
        did(OWNER),
        &hex_id(INSTALLATION),
        &hex_id(APPLICATION),
        did(40),
    );
    world
}

fn consent(
    world: &mut World,
    operation: &str,
    presented: Option<[u8; 32]>,
    offer: EgressOffer,
) -> Result<Outcome<stratum_store::Consented>, InstallationError> {
    let grants = world
        .store
        .grant_records(&hex_id(INSTALLATION))
        .expect("grants");
    let mutation = world.mutation(did(OWNER), operation, operation, at(120));
    let mut body = consent_for(&grants);
    body.egress_terms_sha256 = presented;
    world.store.consent_installation(
        &mutation,
        &hex_id(INSTALLATION),
        &body,
        &[],
        combine,
        move |_| offer,
        ok,
    )
}

fn active_with_egress(destinations: Vec<EgressDestination>) -> World {
    let mut world = pending(ON);
    let terms = terms(destinations);
    consent(
        &mut world,
        "consent-1",
        Some(*terms.sha256().as_bytes()),
        offer_of(&terms),
    )
    .expect("consent with egress");
    world
}

fn lease_of(world: &mut World, job: u32, lease: u32, now: UnixTime) -> String {
    let generation = world
        .store
        .member(did(OWNER))
        .expect("read")
        .expect("member")
        .generation();
    let made = world
        .store
        .create_job(
            &NewJob {
                id: hex_id(job),
                installation: hex_id(INSTALLATION),
                period: u64::from(job),
            },
            generation,
            Actor::System,
            now,
        )
        .expect("create job");
    assert!(matches!(made, JobCreate::Created(_)), "the job is created");
    world
        .store
        .claim_lease(&hex_id(job), &claim(hex_id(lease), now))
        .expect("claim")
        .id()
        .to_owned()
}

fn row(lease: &str, host: &str, reason: &str, tunnels: u64, up: u64, down: u64) -> EgressUsageRow {
    EgressUsageRow {
        lease: lease.to_owned(),
        host: host.to_owned(),
        port: 443,
        reason: reason.to_owned(),
        tunnels,
        bytes_up: up,
        bytes_down: down,
    }
}

#[test]
fn sj84_the_approval_is_the_administrators_audited_and_replayed() {
    let mut world = pending(OFF);
    let app = hex_id(APPLICATION);
    assert!(
        !world
            .store
            .application_egress_approval(&app)
            .expect("read")
            .external
    );

    // A member may not; an unknown application is unknown; neither writes.
    let before = snapshot(world.store.path());
    let mutation = world.mutation(did(OWNER), "m-1", "m-1", at(130));
    assert_eq!(
        world
            .store
            .set_application_egress(&mutation, &app, ON, |_| ok(&())),
        Err(stratum_store::ApplicationError::NotAdministrator)
    );
    let mutation = world.mutation(admin(), "a-0", "a-0", at(130));
    assert_eq!(
        world
            .store
            .set_application_egress(&mutation, &hex_id(99), ON, |_| ok(&())),
        Err(stratum_store::ApplicationError::UnknownApplication)
    );
    assert_unchanged(&world, &before, "a refused approval");

    let mutation = world.mutation(admin(), "a-1", "a-1", at(131));
    let fresh = world
        .store
        .set_application_egress(&mutation, &app, ON, |_| ok(&()))
        .expect("set");
    assert!(matches!(fresh, Outcome::Fresh { value: ON, .. }));
    assert!(
        world
            .store
            .application_egress_approval(&app)
            .expect("read")
            .external
    );
    let written = records(&world.store, action::APPLICATION_EGRESS_CHANGED);
    assert_eq!(written.len(), 1);
    assert_eq!(written[0].actor(), Actor::Principal(admin()));
    assert_eq!(written[0].detail()["from_external"], "false");
    assert_eq!(written[0].detail()["to_external"], "true");
    assert_eq!(written[0].detail()["target"], app);

    // A resend answers the stored answer and writes nothing.
    let audit_before = world.store.audit_entries(0, 10_000).expect("audit").len();
    let mutation = world.mutation(admin(), "a-1", "a-1", at(132));
    let replay = world
        .store
        .set_application_egress(&mutation, &app, ON, |_| ok(&()))
        .expect("replay");
    assert!(matches!(replay, Outcome::Replayed(_)));
    assert_eq!(
        world.store.audit_entries(0, 10_000).expect("audit").len(),
        audit_before,
        "a resend writes no record"
    );

    // Setting what is set is accepted and writes no record; turning it off
    // writes one.
    let mutation = world.mutation(admin(), "a-2", "a-2", at(133));
    world
        .store
        .set_application_egress(&mutation, &app, ON, |_| ok(&()))
        .expect("no change");
    assert_eq!(
        records(&world.store, action::APPLICATION_EGRESS_CHANGED).len(),
        1
    );
    let mutation = world.mutation(admin(), "a-3", "a-3", at(134));
    world
        .store
        .set_application_egress(&mutation, &app, OFF, |_| ok(&()))
        .expect("off");
    assert!(
        !world
            .store
            .application_egress_approval(&app)
            .expect("read")
            .external
    );
    assert_eq!(
        records(&world.store, action::APPLICATION_EGRESS_CHANGED).len(),
        2
    );
}

#[test]
fn sj84_an_application_is_approved_with_egress_only_when_asked() {
    let mut world = World::new();
    let mutation = world.mutation(admin(), "approve-a", "a", at(100));
    let mut new = new_application(&hex_id(1));
    new.egress = ON;
    world
        .store
        .approve_application(&mutation, &new, ok)
        .expect("approve");
    let mutation = world.mutation(admin(), "approve-b", "b", at(101));
    world
        .store
        .approve_application(&mutation, &new_application(&hex_id(2)), ok)
        .expect("approve");
    assert!(
        world
            .store
            .application_egress_approval(&hex_id(1))
            .expect("on")
            .external
    );
    assert!(
        !world
            .store
            .application_egress_approval(&hex_id(2))
            .expect("off")
            .external
    );
    let approved = records(&world.store, action::APPLICATION_APPROVED);
    assert_eq!(approved[0].detail()["egress_external"], "true");
    assert!(!approved[1].detail().contains_key("egress_external"));
}

#[test]
fn sj87_a_consent_without_the_hash_or_with_another_is_refused_and_commits_nothing() {
    let t = terms(vec![dest("api.example.org", 443)]);
    for presented in [
        None,
        Some([0u8; 32]),
        // The hash of a wider set the member might have been shown.
        Some(
            *terms(vec![
                dest("api.example.org", 443),
                dest("evil.example.org", 443),
            ])
            .sha256()
            .as_bytes(),
        ),
    ] {
        let mut world = pending(ON);
        let before = snapshot(world.store.path());
        assert_eq!(
            consent(&mut world, "c-1", presented, offer_of(&t)).map(|_| ()),
            Err(InstallationError::TermsChanged)
        );
        assert_unchanged(&world, &before, "a refused consent");
        let installation = world
            .store
            .installation(&hex_id(INSTALLATION))
            .expect("read")
            .expect("installation");
        assert_eq!(
            installation.state(),
            stratum_store::InstallationState::PendingConsent
        );
        assert!(world
            .store
            .installation_egress(&hex_id(INSTALLATION))
            .expect("read")
            .is_none());
        assert_eq!(
            records(&world.store, action::INSTALLATION_EGRESS_CONSENTED).len(),
            0
        );
    }
}

#[test]
fn sj88_what_is_stored_is_the_nodes_computation_never_the_requests() {
    let mut world = pending(ON);
    let t = terms(vec![
        dest("api.example.org", 443),
        dest("files.example.org", 8443),
    ]);
    consent(
        &mut world,
        "c-1",
        Some(*t.sha256().as_bytes()),
        offer_of(&t),
    )
    .expect("consent");
    let stored = world
        .store
        .installation_egress(&hex_id(INSTALLATION))
        .expect("read")
        .expect("a consent to egress");
    assert_eq!(stored.destinations, t.destinations());
    assert_eq!(stored.secrets, ["api_token"]);
    assert_eq!(stored.terms_sha256, *t.sha256().as_bytes());
    let written = records(&world.store, action::INSTALLATION_EGRESS_CONSENTED);
    assert_eq!(written.len(), 1);
    assert_eq!(
        written[0].detail()["destinations"],
        "api.example.org:443,files.example.org:8443"
    );
    assert_eq!(written[0].detail()["secrets"], "api_token");
}

#[test]
fn sj88_the_closure_sees_the_approval_the_transaction_reads() {
    // The node's computation reads the approval row in the consent's own
    // transaction: approved or not is what the closure is told.
    for approval in [ON, OFF] {
        let mut world = pending(approval);
        let grants = world
            .store
            .grant_records(&hex_id(INSTALLATION))
            .expect("grants");
        let mutation = world.mutation(did(OWNER), "c-seen", "c", at(120));
        let seen = std::cell::Cell::new(None);
        world
            .store
            .consent_installation(
                &mutation,
                &hex_id(INSTALLATION),
                &consent_for(&grants),
                &[],
                combine,
                |inputs| {
                    seen.set(Some(inputs.approval.external));
                    assert!(inputs.manifest_json.contains("report"));
                    EgressOffer::none()
                },
                ok,
            )
            .expect("consent");
        assert_eq!(seen.get(), Some(approval.external));
    }
}

#[test]
fn sj82_an_empty_offer_asks_no_hash_and_stores_nothing() {
    let mut world = pending(ON);
    consent(&mut world, "c-1", None, EgressOffer::none()).expect("consent");
    assert!(world
        .store
        .installation_egress(&hex_id(INSTALLATION))
        .expect("read")
        .is_none());
    assert_eq!(
        records(&world.store, action::INSTALLATION_EGRESS_CONSENTED).len(),
        0
    );
}

#[test]
fn sj89_the_consent_stays_what_it_was_when_the_approval_moves() {
    let mut world = active_with_egress(vec![dest("api.example.org", 443)]);
    let before = world
        .store
        .installation_egress(&hex_id(INSTALLATION))
        .expect("read");
    let app = hex_id(APPLICATION);
    for (n, on) in [false, true].into_iter().enumerate() {
        let mutation = world.mutation(
            admin(),
            &format!("flip-{n}"),
            "f",
            at(140 + u64::try_from(n).expect("small")),
        );
        world
            .store
            .set_application_egress(
                &mutation,
                &app,
                EgressApproval {
                    external: on,
                    ..EgressApproval::default()
                },
                |_| ok(&()),
            )
            .expect("flip");
        assert_eq!(
            world
                .store
                .installation_egress(&hex_id(INSTALLATION))
                .expect("read"),
            before,
            "the consented set does not move with the approval"
        );
    }
}

#[test]
fn sj92_only_a_current_lease_of_an_active_member_with_a_consent_is_listed() {
    let mut world = active_with_egress(vec![dest("api.example.org", 443)]);
    assert_eq!(
        world.store.egress_lease_inputs().expect("inputs"),
        Vec::<stratum_store::EgressLeaseInput>::new()
    );
    let lease = lease_of(&mut world, 10, 50, at(200));
    let inputs = world.store.egress_lease_inputs().expect("inputs");
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].lease, lease);
    assert_eq!(inputs[0].installation, hex_id(INSTALLATION));
    assert_eq!(inputs[0].owner, did(OWNER));
    assert!(inputs[0].approval.external);
    assert_eq!(inputs[0].consented, [dest("api.example.org", 443)]);
    assert!(inputs[0].manifest_json.contains("report"));
    assert!(world
        .store
        .egress_lease_input(&lease)
        .expect("one")
        .is_some());
    assert!(world
        .store
        .egress_lease_input(&hex_id(99))
        .expect("one")
        .is_none());

    // The approval is read now, not as it was at the consent.
    let mutation = world.mutation(admin(), "off", "off", at(210));
    world
        .store
        .set_application_egress(&mutation, &hex_id(APPLICATION), OFF, |_| ok(&()))
        .expect("off");
    assert!(
        !world.store.egress_lease_inputs().expect("inputs")[0]
            .approval
            .external
    );

    // A suspended member's lease is not listed; a started lease still is;
    // an ended one is not.
    suspend(&mut world, did(OWNER), "susp", at(220));
    assert_eq!(
        world.store.egress_lease_inputs().expect("inputs"),
        Vec::<stratum_store::EgressLeaseInput>::new()
    );
}

#[test]
fn sj92_an_installation_that_consented_to_nothing_has_no_listed_lease() {
    let mut world = pending(ON);
    consent(&mut world, "c-1", None, EgressOffer::none()).expect("consent");
    let lease = lease_of(&mut world, 10, 50, at(200));
    assert_eq!(
        world.store.egress_lease_inputs().expect("inputs"),
        Vec::<stratum_store::EgressLeaseInput>::new()
    );
    // Such a lease can be given no usage either: a service that reports
    // for it is not believed.
    let done = world
        .store
        .record_egress_usage(at(300), &[row(&lease, "api.example.org", "", 1, 500, 500)])
        .expect("record");
    assert_eq!((done.taken, done.left_out, done.day_bytes_added), (0, 1, 0));
    assert_eq!(
        world
            .store
            .egress_day_bytes(did(OWNER), at(300).as_secs() / SECS_PER_DAY)
            .expect("day"),
        0
    );
}

#[test]
fn sj104_a_report_only_grows_and_names_only_leases_that_exist() {
    let mut world = active_with_egress(vec![dest("api.example.org", 443)]);
    let lease = lease_of(&mut world, 10, 50, at(200));
    let day = at(300).as_secs() / SECS_PER_DAY;
    let done = world
        .store
        .record_egress_usage(
            at(300),
            &[
                row(&lease, "api.example.org", "", 2, 100, 400),
                row(&hex_id(77), "api.example.org", "", 1, 5, 5),
            ],
        )
        .expect("record");
    assert_eq!(
        (done.taken, done.left_out, done.day_bytes_added),
        (1, 1, 500)
    );
    assert_eq!(
        world.store.egress_day_bytes(did(OWNER), day).expect("day"),
        500
    );

    // A lower figure changes nothing; a higher one adds only the growth.
    let done = world
        .store
        .record_egress_usage(at(301), &[row(&lease, "api.example.org", "", 1, 10, 10)])
        .expect("record");
    assert_eq!(done.day_bytes_added, 0);
    assert_eq!(
        world.store.egress_day_bytes(did(OWNER), day).expect("day"),
        500
    );
    let done = world
        .store
        .record_egress_usage(at(302), &[row(&lease, "api.example.org", "", 3, 150, 400)])
        .expect("record");
    assert_eq!(done.day_bytes_added, 50);
    assert_eq!(
        world.store.egress_day_bytes(did(OWNER), day).expect("day"),
        550
    );

    // A report on the next UTC day counts on that day.
    let next = UnixTime::from_secs(at(300).as_secs() + SECS_PER_DAY);
    world
        .store
        .record_egress_usage(next, &[row(&lease, "api.example.org", "", 3, 250, 400)])
        .expect("record");
    assert_eq!(
        world.store.egress_day_bytes(did(OWNER), day).expect("day"),
        550
    );
    assert_eq!(
        world
            .store
            .egress_day_bytes(did(OWNER), day + 1)
            .expect("day"),
        100
    );
}

/// SJ123: a counter beyond the ceiling is left out, row by row, and the
/// lease still lists, with the caps computed from what was kept.
#[test]
fn sj123_a_counter_beyond_the_ceiling_is_left_out_and_the_node_still_lists_the_lease() {
    use stratum_store::MAX_REPORTED_COUNTER;
    let mut world = active_with_egress(vec![dest("api.example.org", 443)]);
    let lease = lease_of(&mut world, 10, 50, at(200));
    let done = world
        .store
        .record_egress_usage(
            at(300),
            &[
                row(&lease, "api.example.org", "", 1, u64::MAX, u64::MAX),
                row(&lease, "b.example.org", "", 1, MAX_REPORTED_COUNTER + 1, 0),
                row(&lease, "c.example.org", "", u64::MAX, 1, 1),
                row(&lease, "d.example.org", "", 1, 7, 8),
            ],
        )
        .expect("a bad row does not fail the call");
    assert_eq!((done.taken, done.left_out), (1, 3));
    assert_eq!(done.day_bytes_added, 15);
    // At the ceiling itself, twice over: kept, and the sum still reads.
    let done = world
        .store
        .record_egress_usage(
            at(301),
            &[
                row(
                    &lease,
                    "e.example.org",
                    "",
                    1,
                    MAX_REPORTED_COUNTER,
                    MAX_REPORTED_COUNTER,
                ),
                row(
                    &lease,
                    "f.example.org",
                    "",
                    1,
                    MAX_REPORTED_COUNTER,
                    MAX_REPORTED_COUNTER,
                ),
            ],
        )
        .expect("record");
    assert_eq!(done.taken, 2);
    let inputs = world
        .store
        .egress_lease_inputs()
        .expect("the node still lists");
    assert_eq!(inputs.len(), 1, "the lease is still listed");
}

#[test]
fn sj104_one_lease_cannot_hold_more_rows_than_the_bounds() {
    let mut world = active_with_egress(vec![dest("api.example.org", 443)]);
    let lease = lease_of(&mut world, 10, 50, at(200));
    let used: Vec<EgressUsageRow> = (0..MAX_USAGE_DESTINATIONS_PER_LEASE + 4)
        .map(|n| row(&lease, &format!("h{n}.example.org"), "", 1, 1, 1))
        .collect();
    let refused: Vec<EgressUsageRow> = (0..MAX_REFUSALS_PER_LEASE + 4)
        .map(|n| row(&lease, &format!("r{n}.example.org"), "not_listed", 1, 0, 0))
        .collect();
    let done = world
        .store
        .record_egress_usage(at(300), &[used, refused].concat())
        .expect("record");
    assert_eq!(
        done.taken,
        MAX_USAGE_DESTINATIONS_PER_LEASE + MAX_REFUSALS_PER_LEASE
    );
    assert_eq!(done.left_out, 8);
    // A row already held still grows past the bound.
    let done = world
        .store
        .record_egress_usage(at(301), &[row(&lease, "h0.example.org", "", 2, 9, 9)])
        .expect("record");
    assert_eq!(done.taken, 1);
}

#[test]
fn sj105_the_audit_records_are_written_once_when_the_lease_has_ended() {
    let mut world = active_with_egress(vec![dest("api.example.org", 443)]);
    let lease = lease_of(&mut world, 10, 50, at(200));
    world
        .store
        .start_lease(&lease, "stratum-node-lease", at(201))
        .expect("start");
    world
        .store
        .record_egress_usage(
            at(300),
            &[
                row(&lease, "api.example.org", "", 3, 1000, 2000),
                row(&lease, "evil.example.org", "not_listed", 2, 0, 0),
            ],
        )
        .expect("record");
    // While the lease runs nothing is written.
    assert_eq!(
        records(&world.store, action::EGRESS_USED).len(),
        0,
        "nothing is written while the lease runs"
    );
    assert_eq!(records(&world.store, action::EGRESS_REFUSED).len(), 0);

    world
        .store
        .end_lease_without_result(&lease, Some(0), at(310))
        .expect("end");
    let done = world
        .store
        .record_egress_usage(at(320), &[])
        .expect("record");
    assert_eq!(done.audited, 2);
    let used = records(&world.store, action::EGRESS_USED);
    assert_eq!(used.len(), 1);
    assert_eq!(used[0].actor(), Actor::System);
    assert_eq!(used[0].detail()["lease"], lease);
    assert_eq!(used[0].detail()["installation"], hex_id(INSTALLATION));
    assert_eq!(used[0].detail()["host"], "api.example.org");
    assert_eq!(used[0].detail()["port"], "443");
    assert_eq!(used[0].detail()["tunnels"], "3");
    assert_eq!(used[0].detail()["bytes_up"], "1000");
    assert_eq!(used[0].detail()["bytes_down"], "2000");
    let refused = records(&world.store, action::EGRESS_REFUSED);
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].detail()["reason"], "not_listed");
    assert_eq!(refused[0].detail()["count"], "2");

    // Written once: a later report, even a larger one, adds none.
    let done = world
        .store
        .record_egress_usage(
            at(330),
            &[row(&lease, "api.example.org", "", 9, 5000, 5000)],
        )
        .expect("record");
    assert_eq!(done.audited, 0);
    assert_eq!(records(&world.store, action::EGRESS_USED).len(), 1);
    // No record carries content: the detail keys are the fixed ones.
    for record in used.iter().chain(refused.iter()) {
        for key in record.detail().keys() {
            assert!(
                [
                    "lease",
                    "installation",
                    "host",
                    "port",
                    "tunnels",
                    "bytes_up",
                    "bytes_down",
                    "reason",
                    "count"
                ]
                .contains(&key.as_str()),
                "{key}"
            );
        }
    }
}

#[test]
fn sj108_a_schema_8_database_opens_at_schema_9_in_one_transaction() {
    let mut world = World::new();
    world.active_installation(did(20), 20, &hex_id(1), &hex_id(2), did(40));
    let path = world.store.path().to_path_buf();
    back_to_schema_8(&raw(&path));
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
        .expect("mode");
    let before = Store::open_read_only(&path).expect("read-only open of a schema 8 file");
    assert_eq!(before.schema_version(), 8);
    // A schema 8 file has no egress to show, and the secrets still work.
    assert!(
        !before
            .application_egress_approval(&hex_id(1))
            .expect("off")
            .external
    );
    assert!(before
        .installation_egress(&hex_id(2))
        .expect("none")
        .is_none());
    assert_eq!(
        before.egress_lease_inputs().expect("none"),
        Vec::<stratum_store::EgressLeaseInput>::new()
    );
    assert_eq!(
        before
            .installation_secrets(&hex_id(2))
            .expect("secrets")
            .len(),
        0
    );
    let audit_before = before.audit_entries(0, 10_000).expect("audit").len();
    drop(before);

    let store = Store::open(&path).expect("migrates");
    assert_eq!(store.schema_version(), 10);
    store.verify_audit().expect("the chain is whole");
    let migrated: Vec<_> = store
        .audit_entries(0, 10_000)
        .expect("entries")
        .into_iter()
        .map(|e| e.record().clone())
        .filter(|r| r.action() == action::STORE_MIGRATED)
        .collect();
    let last = migrated.last().expect("a migration record");
    assert_eq!(last.detail()["from"], "8");
    assert_eq!(last.detail()["to"], "10");
    assert_eq!(
        store.audit_entries(0, 10_000).expect("audit").len(),
        audit_before + 1,
        "one record"
    );
    for table in [
        "application_egress",
        "installation_egress",
        "egress_usage",
        "egress_day",
    ] {
        let n: i64 = raw(&path)
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .expect("table exists");
        assert_eq!(n, 0, "{table} is empty");
    }
}

#[test]
fn sj109_the_egress_records_cannot_be_written_through_append_audit() {
    let mut world = World::new();
    for name in [
        action::APPLICATION_EGRESS_CHANGED,
        action::INSTALLATION_EGRESS_CONSENTED,
        action::EGRESS_USED,
        action::EGRESS_REFUSED,
    ] {
        assert_eq!(
            world
                .store
                .append_audit(at(0), Actor::Operator, name, &AuditDetail::new()),
            Err(AppendAuditError::InvalidAction(InvalidActionError)),
            "{name} is reserved"
        );
    }
}

/// SJ92: a lease of a withdrawn installation, of a disabled application and
/// a lease that has ended are not listed; a started one is.
#[test]
fn sj92_a_withdrawn_installation_a_disabled_application_and_an_ended_lease_are_not_listed() {
    let none = Vec::<stratum_store::EgressLeaseInput>::new;
    // A withdrawn installation.
    let mut world = active_with_egress(vec![dest("api.example.org", 443)]);
    lease_of(&mut world, 10, 50, at(200));
    assert_eq!(world.store.egress_lease_inputs().expect("inputs").len(), 1);
    let mutation = world.mutation(did(OWNER), "withdraw", "withdraw", at(210));
    world
        .store
        .withdraw_installation(&mutation, &hex_id(INSTALLATION), |_| ok(&()))
        .expect("withdraw");
    assert_eq!(
        world.store.egress_lease_inputs().expect("inputs"),
        none(),
        "a withdrawn installation"
    );

    // A disabled application.
    let mut world = active_with_egress(vec![dest("api.example.org", 443)]);
    lease_of(&mut world, 10, 50, at(200));
    let mutation = world.mutation(admin(), "disable", "disable", at(210));
    world
        .store
        .disable_application(&mutation, &hex_id(APPLICATION), |_| ok(&()))
        .expect("disable");
    assert_eq!(
        world.store.egress_lease_inputs().expect("inputs"),
        none(),
        "a disabled application"
    );

    // An ended lease; a started one is listed.
    let mut world = active_with_egress(vec![dest("api.example.org", 443)]);
    let lease = lease_of(&mut world, 10, 50, at(200));
    world
        .store
        .start_lease(&lease, "stratum-node-lease", at(201))
        .expect("start");
    assert_eq!(
        world.store.egress_lease_inputs().expect("inputs").len(),
        1,
        "a started lease is listed"
    );
    world
        .store
        .end_lease_without_result(&lease, Some(0), at(210))
        .expect("end");
    assert_eq!(
        world.store.egress_lease_inputs().expect("inputs"),
        none(),
        "an ended lease"
    );
}

/// SJ92: the view also asks the rows themselves, not only the lease's state:
/// a lease still `claimed` whose member is suspended, whose installation is
/// withdrawn or whose application is disabled in the store (as a crash or a
/// restore could leave it) is not listed. Written straight into the file,
/// because the store's own transitions revoke the lease first.
#[test]
fn sj92_the_rows_of_the_member_the_installation_and_the_application_are_asked_too() {
    for (statement, what) in [
        (
            "UPDATE member SET state = 'suspended', suspended_from = 'active', suspended_at = 1",
            "a suspended member",
        ),
        (
            "UPDATE installation SET state = 'withdrawn'",
            "a withdrawn installation",
        ),
        (
            "UPDATE application SET state = 'disabled'",
            "a disabled application",
        ),
        (
            "UPDATE installation SET generation = generation + 1",
            "another generation",
        ),
    ] {
        let mut world = active_with_egress(vec![dest("api.example.org", 443)]);
        lease_of(&mut world, 10, 50, at(200));
        assert_eq!(world.store.egress_lease_inputs().expect("inputs").len(), 1);
        raw(world.store.path())
            .execute_batch(statement)
            .expect("the file is changed");
        assert_eq!(
            world.store.egress_lease_inputs().expect("inputs"),
            Vec::<stratum_store::EgressLeaseInput>::new(),
            "{what}"
        );
    }
}

// ------------------------------------------------------------ slice 4

fn lan(host: &str, port: u16) -> LanDestination {
    LanDestination::new(host, port).expect("lan destination")
}

const ALL: EgressApproval = EgressApproval {
    external: true,
    lan: true,
    actuation: true,
};

/// The terms of an installation that has the LAN class and acts.
fn wide_terms() -> EgressTerms {
    terms(vec![dest("api.example.org", 443)])
        .with_lan(vec![
            lan("192.168.10.7", 8080),
            lan("nas.home.example", 445),
        ])
        .with_actuation()
}

/// SJ136: the administrator's approval has three parts, each changed and
/// audited on its own; setting what is set writes nothing; an approval given
/// with the application is stored and audited by class.
#[test]
fn sj136_the_approval_has_three_parts_each_audited_by_class() {
    let mut world = pending(OFF);
    let app = hex_id(APPLICATION);
    assert_eq!(
        world.store.application_egress_approval(&app).expect("read"),
        OFF
    );
    let mutation = world.mutation(admin(), "set-1", "set-1", at(110));
    let fresh = world
        .store
        .set_application_egress(&mutation, &app, ALL, |_| ok(&()))
        .expect("set");
    assert!(matches!(fresh, Outcome::Fresh { value: ALL, .. }));
    assert_eq!(
        world.store.application_egress_approval(&app).expect("read"),
        ALL
    );
    let written = records(&world.store, action::APPLICATION_EGRESS_CHANGED);
    assert_eq!(written.len(), 1);
    for class in ["external", "lan", "actuation"] {
        assert_eq!(written[0].detail()[&format!("from_{class}")], "false");
        assert_eq!(written[0].detail()[&format!("to_{class}")], "true");
    }
    // One class off: only that class is in the record.
    let mutation = world.mutation(admin(), "set-2", "set-2", at(111));
    let only_lan_off = EgressApproval { lan: false, ..ALL };
    world
        .store
        .set_application_egress(&mutation, &app, only_lan_off, |_| ok(&()))
        .expect("set");
    let written = records(&world.store, action::APPLICATION_EGRESS_CHANGED);
    assert_eq!(written.len(), 2);
    assert_eq!(written[1].detail()["from_lan"], "true");
    assert_eq!(written[1].detail()["to_lan"], "false");
    assert!(!written[1].detail().contains_key("from_external"));
    assert!(!written[1].detail().contains_key("from_actuation"));
    // The same again writes nothing.
    let before = records(&world.store, action::APPLICATION_EGRESS_CHANGED).len();
    let mutation = world.mutation(admin(), "set-3", "set-3", at(112));
    world
        .store
        .set_application_egress(&mutation, &app, only_lan_off, |_| ok(&()))
        .expect("set");
    assert_eq!(
        records(&world.store, action::APPLICATION_EGRESS_CHANGED).len(),
        before
    );
    // Given with the application.
    let mut world = World::new();
    let mutation = world.mutation(admin(), "approve-app", "app", at(100));
    let mut new = new_application(&hex_id(APPLICATION));
    new.egress = EgressApproval {
        lan: true,
        actuation: true,
        ..EgressApproval::default()
    };
    world
        .store
        .approve_application(&mutation, &new, ok)
        .expect("approve");
    let got = world
        .store
        .application_egress_approval(&hex_id(APPLICATION))
        .expect("read");
    assert_eq!((got.external, got.lan, got.actuation), (false, true, true));
    let approved = records(&world.store, action::APPLICATION_APPROVED);
    assert_eq!(approved[0].detail()["egress_lan"], "true");
    assert_eq!(approved[0].detail()["egress_actuation"], "true");
    assert!(!approved[0].detail().contains_key("egress_external"));
}

/// SJ137: a consent to the LAN class and to actuation stores the node's own
/// computation of both, the hash must cover them, and the record names them.
#[test]
fn sj137_the_consent_stores_the_lan_set_and_the_actuation_the_node_computed() {
    let mut world = pending(ALL);
    let t = wide_terms();
    // A hash of the same terms without the LAN class, or without the
    // actuation line, is not the node's hash.
    for narrower in [
        terms(vec![dest("api.example.org", 443)]),
        terms(vec![dest("api.example.org", 443)]).with_lan(vec![
            lan("192.168.10.7", 8080),
            lan("nas.home.example", 445),
        ]),
    ] {
        let before = snapshot(world.store.path());
        assert_eq!(
            consent(
                &mut world,
                "c-0",
                Some(*narrower.sha256().as_bytes()),
                offer_of(&t)
            )
            .map(|_| ()),
            Err(InstallationError::TermsChanged)
        );
        assert_unchanged(&world, &before, "a refused consent");
    }
    consent(
        &mut world,
        "c-1",
        Some(*t.sha256().as_bytes()),
        offer_of(&t),
    )
    .expect("consent");
    let stored = world
        .store
        .installation_egress(&hex_id(INSTALLATION))
        .expect("read")
        .expect("a consent to egress");
    assert_eq!(stored.destinations, t.destinations());
    assert_eq!(stored.lan, t.lan());
    assert!(stored.actuates);
    assert_eq!(stored.terms_sha256, *t.sha256().as_bytes());
    let written = records(&world.store, action::INSTALLATION_EGRESS_CONSENTED);
    assert_eq!(written.len(), 1);
    assert_eq!(
        written[0].detail()["lan"],
        "192.168.10.7:8080,nas.home.example:445"
    );
    assert_eq!(written[0].detail()["actuates"], "true");
    // A consent to LAN destinations alone (no external) is not empty.
    let mut lan_only = pending(ALL);
    let t = terms(vec![]).with_lan(vec![lan("192.168.10.7", 8080)]);
    consent(
        &mut lan_only,
        "c-1",
        Some(*t.sha256().as_bytes()),
        offer_of(&t),
    )
    .expect("a LAN-only consent");
    assert!(lan_only
        .store
        .installation_egress(&hex_id(INSTALLATION))
        .expect("read")
        .is_some());
}

fn reconsent(
    world: &mut World,
    operation: &str,
    who: stratum_node_core::DidNostr,
    presented: [u8; 32],
    offer: EgressOffer,
) -> Result<Outcome<stratum_store::EgressConsentRecord>, InstallationError> {
    let mutation = world.mutation(who, operation, operation, at(300));
    world.store.reconsent_installation_egress(
        &mutation,
        &hex_id(INSTALLATION),
        presented,
        move |_| offer,
        ok,
    )
}

/// SJ138: the second consent. It replaces the stored consent with the node's
/// own computation of the offer now, only for the owner, only for an `active`
/// installation, only when the hash is the node's, and it is audited with the
/// hash it replaced; a resend answers the stored answer and writes nothing.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one second consent walked through every refusal, then the success, the replay and the narrowing"
)]
fn sj138_a_second_consent_replaces_the_stored_one_by_the_nodes_computation() {
    let first = terms(vec![dest("api.example.org", 443)]);
    let mut world = pending(ON);
    consent(
        &mut world,
        "c-1",
        Some(*first.sha256().as_bytes()),
        offer_of(&first),
    )
    .expect("consent");
    let wide = wide_terms();

    // A hash that is not the node's, or none of what the node offers.
    let before = snapshot(world.store.path());
    for wrong in [*first.sha256().as_bytes(), [0u8; 32]] {
        assert_eq!(
            reconsent(&mut world, "r-0", did(OWNER), wrong, offer_of(&wide)).map(|_| ()),
            Err(InstallationError::TermsChanged)
        );
    }
    assert_eq!(
        reconsent(
            &mut world,
            "r-0",
            did(OWNER),
            *wide.sha256().as_bytes(),
            EgressOffer::none()
        )
        .map(|_| ()),
        Err(InstallationError::TermsChanged),
        "an offer of nothing asks for nothing"
    );
    assert_unchanged(&world, &before, "a refused second consent");

    // Another member, and the administrator, cannot consent for the owner.
    crate::app_keys::admit_active_member(&mut world.store, did(21), 21);
    assert_eq!(
        reconsent(
            &mut world,
            "r-1",
            did(21),
            *wide.sha256().as_bytes(),
            offer_of(&wide)
        )
        .map(|_| ()),
        Err(InstallationError::NotOwner)
    );

    let done = reconsent(
        &mut world,
        "r-2",
        did(OWNER),
        *wide.sha256().as_bytes(),
        offer_of(&wide),
    )
    .expect("a second consent");
    assert!(matches!(done, Outcome::Fresh { .. }));
    let stored = world
        .store
        .installation_egress(&hex_id(INSTALLATION))
        .expect("read")
        .expect("a consent");
    assert_eq!(stored.destinations, wide.destinations());
    assert_eq!(stored.lan, wide.lan());
    assert!(stored.actuates);
    assert_eq!(stored.terms_sha256, *wide.sha256().as_bytes());
    let written = records(&world.store, action::INSTALLATION_EGRESS_RECONSENTED);
    assert_eq!(written.len(), 1);
    assert_eq!(written[0].actor(), Actor::Principal(did(OWNER)));
    assert_eq!(
        written[0].detail()["terms_sha256_before"],
        first.sha256().to_string()
    );
    assert_eq!(
        written[0].detail()["terms_sha256"],
        wide.sha256().to_string()
    );
    assert_eq!(written[0].detail()["actuates"], "true");

    // A resend of the same operation answers the stored answer.
    let after = snapshot(world.store.path());
    let again = reconsent(
        &mut world,
        "r-2",
        did(OWNER),
        *wide.sha256().as_bytes(),
        offer_of(&wide),
    )
    .expect("a replay");
    assert!(again.is_replayed());
    let touched: Vec<String> = snapshot(world.store.path())
        .into_iter()
        .filter(|row| !after.contains(row))
        .collect();
    assert!(
        touched.iter().all(|row| row.starts_with("request: ")),
        "a replay touches nothing but the replay table: {touched:?}"
    );

    // A narrower offer replaces the consent with the narrower terms: what the
    // member agrees to is always the whole offer.
    let narrow = terms(vec![dest("api.example.org", 443)]);
    reconsent(
        &mut world,
        "r-3",
        did(OWNER),
        *narrow.sha256().as_bytes(),
        offer_of(&narrow),
    )
    .expect("a narrower consent");
    let stored = world
        .store
        .installation_egress(&hex_id(INSTALLATION))
        .expect("read")
        .expect("a consent");
    assert!(stored.lan.is_empty() && !stored.actuates);
}

/// SJ138: only an `active` installation can consent again.
#[test]
fn sj138_a_pending_installation_cannot_consent_again() {
    let mut world = pending(ON);
    let t = terms(vec![dest("api.example.org", 443)]);
    assert!(matches!(
        reconsent(
            &mut world,
            "r-1",
            did(OWNER),
            *t.sha256().as_bytes(),
            offer_of(&t)
        )
        .map(|_| ()),
        Err(InstallationError::InvalidTransition { .. })
    ));
}

/// SJ139: a schema 9 file, written by the slice 3 store with an external
/// approval and a consent, opens at schema 10 in the same transaction and
/// keeps exactly what it had: the approval's external class on and the
/// others off, the consent's destinations, secrets and hash, no LAN
/// destinations and no actuation; the lease inputs read the same set.
#[test]
fn sj139_a_schema_9_file_opens_at_schema_10_and_keeps_exactly_what_was_consented() {
    let t = terms(vec![
        dest("api.example.org", 443),
        dest("files.example.org", 8443),
    ]);
    let mut world = pending(ON);
    consent(
        &mut world,
        "c-1",
        Some(*t.sha256().as_bytes()),
        offer_of(&t),
    )
    .expect("consent");
    let lease = lease_of(&mut world, 5, 6, at(200));
    let path = world.store.path().to_path_buf();
    back_to_schema_9(&raw(&path));
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
        .expect("mode");

    // Read-only, a schema 9 file shows no egress: the new columns are not
    // there to read.
    let old = Store::open_read_only(&path).expect("read-only open of a schema 9 file");
    assert_eq!(old.schema_version(), 9);
    assert_eq!(
        old.application_egress_approval(&hex_id(APPLICATION))
            .expect("off"),
        OFF
    );
    drop(old);

    let store = Store::open(&path).expect("migrates");
    assert_eq!(store.schema_version(), 10);
    store.verify_audit().expect("the chain is whole");
    let migrated: Vec<_> = store
        .audit_entries(0, 10_000)
        .expect("entries")
        .into_iter()
        .map(|e| e.record().clone())
        .filter(|r| r.action() == action::STORE_MIGRATED)
        .collect();
    let last = migrated.last().expect("a migration record");
    assert_eq!(last.detail()["from"], "9");
    assert_eq!(last.detail()["to"], "10");
    assert_eq!(
        store
            .application_egress_approval(&hex_id(APPLICATION))
            .expect("read"),
        ON,
        "the external class stays on, the others off"
    );
    let stored = store
        .installation_egress(&hex_id(INSTALLATION))
        .expect("read")
        .expect("the consent");
    assert_eq!(stored.destinations, t.destinations());
    assert_eq!(stored.secrets, t.secrets());
    assert_eq!(stored.lan, Vec::<LanDestination>::new());
    assert!(!stored.actuates);
    assert_eq!(stored.terms_sha256, *t.sha256().as_bytes());
    let inputs = store
        .egress_lease_input(&lease)
        .expect("read")
        .expect("a lease");
    assert_eq!(inputs.approval, ON);
    assert_eq!(inputs.consented, t.destinations());
    assert!(inputs.consented_lan.is_empty() && !inputs.consented_actuates);
    // The new columns refuse what they are not meant to hold.
    let conn = raw(&path);
    assert!(conn
        .execute(
            "UPDATE application_egress SET lan = 2 WHERE application_id = ?1",
            [hex_id(APPLICATION)]
        )
        .is_err());
    assert!(conn
        .execute(
            "UPDATE installation_egress SET actuates = 2 WHERE installation_id = ?1",
            [hex_id(INSTALLATION)]
        )
        .is_err());
}

/// SJ140: the lease inputs carry the LAN approval, the actuation approval and
/// what the member consented to in each class.
#[test]
fn sj140_the_lease_inputs_carry_the_approval_and_the_consent_of_every_class() {
    let mut world = pending(ALL);
    let t = wide_terms();
    consent(
        &mut world,
        "c-1",
        Some(*t.sha256().as_bytes()),
        offer_of(&t),
    )
    .expect("consent");
    let lease = lease_of(&mut world, 5, 6, at(200));
    let inputs = world
        .store
        .egress_lease_input(&lease)
        .expect("read")
        .expect("a lease");
    assert_eq!(inputs.approval, ALL);
    assert_eq!(inputs.consented, t.destinations());
    assert_eq!(inputs.consented_lan, t.lan());
    assert!(inputs.consented_actuates);
    // The approval narrows at once; the consent does not move.
    let mutation = world.mutation(admin(), "narrow", "narrow", at(210));
    world
        .store
        .set_application_egress(
            &mutation,
            &hex_id(APPLICATION),
            EgressApproval {
                lan: false,
                actuation: false,
                ..ALL
            },
            |_| ok(&()),
        )
        .expect("narrow");
    let inputs = world
        .store
        .egress_lease_input(&lease)
        .expect("read")
        .expect("a lease");
    assert!(!inputs.approval.lan && !inputs.approval.actuation && inputs.approval.external);
    assert_eq!(inputs.consented_lan, t.lan());
    assert!(inputs.consented_actuates);
}
