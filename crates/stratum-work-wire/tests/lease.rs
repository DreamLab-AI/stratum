//! E3b.30 (secret redaction unit): the lease secret has one type, its
//! `Debug` and `Display` redact it through every containing struct, it is
//! checked by hash in constant time, and a malformed one is refused before
//! hashing without being echoed.

use std::time::Duration;

use sha2::{Digest, Sha256};
use stratum_node_core::{DidNostr, ImageId, InstallationId, JobLimits, PodPath, UnixTime};
use stratum_work_wire::lease::{not_after, LeaseId, LeaseSecret, MonoNanos, NOT_AFTER_MARGIN};
use stratum_work_wire::runner::{CreateRequest, JobEnv, RunLimits};

const OWNER: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

fn env(secret: LeaseSecret) -> JobEnv {
    let owner = DidNostr::from_hex(OWNER).expect("owner");
    JobEnv {
        lease_secret: secret,
        lease_deadline: UnixTime::from_secs(1_800_000_000),
        pod: PodPath::pod_root(&owner),
        installation: InstallationId::from_bytes([3; 16]),
        period: 7,
        period_start: Some(UnixTime::from_secs(1_799_999_000)),
        period_end: Some(UnixTime::from_secs(1_799_999_300)),
    }
}

fn create(secret: LeaseSecret) -> CreateRequest {
    CreateRequest {
        lease: LeaseId::from_bytes([1; 16]),
        owner: DidNostr::from_hex(OWNER).expect("owner"),
        generation: 1,
        installation: InstallationId::from_bytes([3; 16]),
        image_id: ImageId::from_digest([0xab; 32]),
        limits: RunLimits::from(JobLimits::DEFAULT),
        env: env(secret),
        workspace: None,
        egress: false,
        not_after: not_after(),
    }
}

#[test]
fn e3b_30_debug_and_display_redact_the_secret_through_containing_structs() {
    let secret = LeaseSecret::generate().expect("secret");
    let hex = secret.expose_hex().to_string();
    let request = create(LeaseSecret::from_hex(&hex).expect("same secret"));
    for text in [
        format!("{secret:?}"),
        format!("{secret}"),
        format!("{secret:#?}"),
        format!("{:?}", request.env),
        format!("{request:?}"),
        format!("{request:#?}"),
    ] {
        assert!(!text.contains(&hex), "the secret leaked: {text}");
    }
    assert!(
        format!("{request:?}").contains("LeaseSecret(<redacted>)"),
        "redaction marker present"
    );
}

#[test]
fn e3b_30_a_presented_secret_is_checked_by_its_hash() {
    let secret = LeaseSecret::generate().expect("secret");
    let stored = secret.sha256();
    let hex = secret.expose_hex();
    assert!(
        LeaseSecret::verify_presented(&hex, &stored),
        "the right secret"
    );
    let mut bytes = hex::decode(hex.as_str()).expect("hex");
    assert_eq!(
        stored,
        <[u8; 32]>::from(Sha256::digest(&bytes)),
        "hash of the 32 bytes"
    );
    for index in [0, 15, 31] {
        bytes[index] ^= 1;
        assert!(
            !LeaseSecret::verify_presented(&hex::encode(&bytes), &stored),
            "byte {index} differs"
        );
        bytes[index] ^= 1;
    }
}

#[test]
fn e3b_30_a_secret_that_is_not_64_lower_case_hex_is_refused_before_hashing() {
    let secret = LeaseSecret::generate().expect("secret");
    let stored = secret.sha256();
    let hex = secret.expose_hex().to_string();
    let upper = hex.to_uppercase();
    let short = &hex[..63];
    let long = format!("{hex}0");
    let spaced = format!(" {}", &hex[1..]);
    let not_hex = format!("{}g", &hex[..63]);
    for bad in [
        upper.as_str(),
        short,
        long.as_str(),
        spaced.as_str(),
        not_hex.as_str(),
        "",
    ] {
        assert!(!LeaseSecret::verify_presented(bad, &stored), "{bad:?}");
        assert!(LeaseSecret::from_hex(bad).is_err(), "{bad:?}");
    }
    // A stored hash of the text form must not match: the hash is of bytes.
    let text_hash: [u8; 32] = Sha256::digest(hex.as_bytes()).into();
    assert!(
        !LeaseSecret::verify_presented(&hex, &text_hash),
        "hash of text"
    );
}

#[test]
fn e3b_30_the_job_environment_round_trips_and_never_echoes_a_bad_secret() {
    let secret = LeaseSecret::generate().expect("secret");
    let hex = secret.expose_hex().to_string();
    let body = serde_json::to_string(&env(secret)).expect("serialise");
    assert!(
        body.contains(&format!(r#""STRATUM_LEASE_SECRET":"{hex}""#)),
        "secret on the wire"
    );
    let back: JobEnv = serde_json::from_str(&body).expect("parse");
    assert_eq!(back.lease_secret.expose_hex().as_str(), hex, "secret kept");
    assert_eq!(back.period, 7, "period kept");

    let near = format!("{}Z", &hex[..63]);
    let bad = body.replace(&hex, &near);
    let err = serde_json::from_str::<JobEnv>(&bad).expect_err("refused");
    assert!(!err.to_string().contains(&near), "echoed: {err}");
    assert!(
        !err.to_string().contains(&hex[..63]),
        "echoed a prefix: {err}"
    );
}

#[test]
fn e3b_14_the_job_environment_refuses_other_and_repeated_names() {
    let secret = LeaseSecret::generate().expect("secret");
    let body = serde_json::to_string(&env(secret)).expect("serialise");
    let extra = body.replacen('{', r#"{"PATH":"/bin","#, 1);
    assert!(
        serde_json::from_str::<JobEnv>(&extra).is_err(),
        "another name"
    );
    let repeated = body.replacen('{', r#"{"STRATUM_PERIOD":8,"#, 1);
    assert!(
        serde_json::from_str::<JobEnv>(&repeated).is_err(),
        "a repeated name"
    );
    let missing = body.replace(r#""STRATUM_PERIOD":7,"#, "");
    assert!(
        serde_json::from_str::<JobEnv>(&missing).is_err(),
        "a missing name"
    );
    let names: Vec<String> = env(LeaseSecret::generate().expect("secret"))
        .to_env()
        .iter()
        .map(|v| v.split_once('=').expect("name=value").0.to_owned())
        .collect();
    assert_eq!(
        names,
        [
            "STRATUM_LEASE_SECRET",
            "STRATUM_LEASE_DEADLINE",
            "STRATUM_POD",
            "STRATUM_INSTALLATION",
            "STRATUM_PERIOD",
            "STRATUM_PERIOD_START",
            "STRATUM_PERIOD_END"
        ],
        "names in order"
    );
}

#[test]
fn e3b_23_not_after_is_the_monotonic_reading_plus_30_seconds() {
    let before = MonoNanos::now();
    let bound = not_after();
    let after = MonoNanos::now();
    let margin = u64::try_from(NOT_AFTER_MARGIN.as_nanos()).expect("fits");
    assert!(bound.get() >= before.get() + margin, "at least 30 s ahead");
    assert!(bound.get() <= after.get() + margin, "at most 30 s ahead");
    assert!(!bound.has_passed(after), "not yet passed");
    assert!(
        bound.has_passed(bound.saturating_add(Duration::from_nanos(1))),
        "passed"
    );
    assert!(!bound.has_passed(bound), "the bound itself has not passed");
    assert_eq!(
        serde_json::to_string(&MonoNanos::new(42)).expect("json"),
        "42",
        "integer"
    );
}
