//! Parsing and validating a create request (E3b.14).
//!
//! [`parse_create`] reads the body into a
//! [`CreateRequest`], whose types
//! refuse an environment name outside the fixed list, a repeated name, a
//! malformed lease ID or secret, and a negative limit. When the parse fails
//! it names the member that failed, never its value, and never passes on
//! serde's message (which can quote the input). [`validate`] then checks
//! what types cannot: zero and over-ceiling limits, `tmp_bytes` below
//! `memory_bytes`, a workspace slot the runner is not configured with or
//! a workspace without a mode, and an environment that agrees with the
//! request.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use stratum_node_core::{DidNostr, ImageId, InstallationId, PodPath, UnixTime, WorkspaceMode};
use stratum_work_wire::lease::{LeaseId, LeaseSecret, MonoNanos};
use stratum_work_wire::runner::{CreateRequest, RunLimits, WorkspaceMount};
use zeroize::Zeroize;

use crate::refusal::Refusal;
use crate::slots::SlotsConfig;

/// The largest create body the runner reads.
pub const MAX_CREATE_BYTES: usize = 64 * 1024;

/// The runner's own ceilings (its flags; plan Q21). A limit above any of
/// them is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ceilings {
    /// CPUs, in millicpus (`--max-cpus` × 1000).
    pub cpus_milli: u32,
    /// Memory, bytes.
    pub memory_bytes: u64,
    /// Processes.
    pub pids: u64,
    /// `/tmp` size, bytes.
    pub tmp_bytes: u64,
}

impl Ceilings {
    /// The contract's ceilings: 4 CPUs, 4 GiB, 512 processes, 1 GiB
    /// scratch.
    pub const DEFAULT: Self = Self {
        cpus_milli: 4000,
        memory_bytes: 4 * 1024 * 1024 * 1024,
        pids: 512,
        tmp_bytes: 1024 * 1024 * 1024,
    };
}

const TOP_MEMBERS: [&str; 9] = [
    "lease",
    "owner",
    "generation",
    "installation",
    "image_id",
    "limits",
    "env",
    "workspace",
    "not_after",
];

const LIMIT_MEMBERS: [&str; 4] = ["cpus_milli", "memory_bytes", "pids", "tmp_bytes"];

const ENV_REQUIRED: [&str; 5] = [
    "STRATUM_LEASE_SECRET",
    "STRATUM_LEASE_DEADLINE",
    "STRATUM_POD",
    "STRATUM_INSTALLATION",
    "STRATUM_PERIOD",
];

const ENV_OPTIONAL: [&str; 2] = ["STRATUM_PERIOD_START", "STRATUM_PERIOD_END"];

/// Parses a create body.
///
/// # Errors
///
/// 400 `bad_request` naming the member that failed: `body` when the body
/// is not one JSON object, has an unknown or repeated member, or is too
/// large; otherwise the member, as `limits.<name>` or `env.<NAME>` inside
/// those objects, and `env` for a name outside the fixed list. The message
/// is fixed text.
pub fn parse_create(body: &[u8]) -> Result<CreateRequest, Refusal> {
    if body.len() > MAX_CREATE_BYTES {
        return Err(Refusal::bad_request("body", "the body is too large"));
    }
    if let Ok(request) = serde_json::from_slice::<CreateRequest>(body) {
        return Ok(request);
    }
    let Ok(mut value) = serde_json::from_slice::<Value>(body) else {
        return Err(Refusal::bad_request("body", "the body is not JSON"));
    };
    let refusal = diagnose(&value);
    scrub(&mut value);
    Err(refusal)
}

/// Overwrites every string in a parsed document, which may hold the lease
/// secret, before it is dropped.
fn scrub(value: &mut Value) {
    match value {
        Value::String(text) => text.zeroize(),
        Value::Array(items) => items.iter_mut().for_each(scrub),
        Value::Object(map) => map.values_mut().for_each(scrub),
        _ => {}
    }
}

fn fits<T: DeserializeOwned>(value: &Value) -> bool {
    T::deserialize(value).is_ok()
}

fn hex_owner(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| DidNostr::from_hex(text).is_ok())
}

/// Names the first member that fails, in a fixed order.
fn diagnose(value: &Value) -> Refusal {
    let Some(object) = value.as_object() else {
        return Refusal::bad_request("body", "the body is not a JSON object");
    };
    if object
        .keys()
        .any(|key| !TOP_MEMBERS.contains(&key.as_str()))
    {
        return Refusal::bad_request("body", "the body has an unknown member");
    }
    for member in TOP_MEMBERS {
        let field: &'static str = member;
        let Some(item) = object.get(member) else {
            if member == "workspace" {
                continue;
            }
            return Refusal::bad_request(field, "the member is missing");
        };
        let ok = match member {
            "lease" => fits::<LeaseId>(item),
            "owner" => hex_owner(item),
            "generation" => fits::<u64>(item),
            "not_after" => fits::<MonoNanos>(item),
            "installation" => fits::<InstallationId>(item),
            "image_id" => fits::<ImageId>(item),
            "limits" => {
                if let Some(refusal) = diagnose_limits(item) {
                    return refusal;
                }
                fits::<RunLimits>(item)
            }
            "env" => {
                if let Some(refusal) = diagnose_env(item) {
                    return refusal;
                }
                true
            }
            _ => fits::<Option<WorkspaceMount>>(item),
        };
        if !ok {
            return Refusal::bad_request(field, "the member is malformed");
        }
    }
    Refusal::bad_request("body", "the body is malformed")
}

fn diagnose_limits(item: &Value) -> Option<Refusal> {
    let Some(object) = item.as_object() else {
        return Some(Refusal::bad_request("limits", "limits is not an object"));
    };
    if object
        .keys()
        .any(|key| !LIMIT_MEMBERS.contains(&key.as_str()))
    {
        return Some(Refusal::bad_request(
            "limits",
            "limits has an unknown member",
        ));
    }
    let checks: [(&str, &'static str, bool); 4] = [
        (
            "cpus_milli",
            "limits.cpus_milli",
            member_fits::<u32>(object, "cpus_milli"),
        ),
        (
            "memory_bytes",
            "limits.memory_bytes",
            member_fits::<u64>(object, "memory_bytes"),
        ),
        ("pids", "limits.pids", member_fits::<u64>(object, "pids")),
        (
            "tmp_bytes",
            "limits.tmp_bytes",
            member_fits::<u64>(object, "tmp_bytes"),
        ),
    ];
    checks.iter().find(|(_, _, ok)| !ok).map(|(_, field, _)| {
        Refusal::bad_request(field, "the limit is missing, negative or not an integer")
    })
}

fn member_fits<T: DeserializeOwned>(object: &Map<String, Value>, name: &str) -> bool {
    object.get(name).is_some_and(fits::<T>)
}

fn diagnose_env(item: &Value) -> Option<Refusal> {
    let Some(object) = item.as_object() else {
        return Some(Refusal::bad_request("env", "env is not an object"));
    };
    if object
        .keys()
        .any(|key| !ENV_REQUIRED.contains(&key.as_str()) && !ENV_OPTIONAL.contains(&key.as_str()))
    {
        return Some(Refusal::bad_request(
            "env",
            "env carries a name outside the fixed list",
        ));
    }
    let secret_ok = object
        .get("STRATUM_LEASE_SECRET")
        .and_then(Value::as_str)
        .is_some_and(|text| LeaseSecret::from_hex(text).is_ok());
    let checks: [(&'static str, bool); 7] = [
        ("env.STRATUM_LEASE_SECRET", secret_ok),
        (
            "env.STRATUM_LEASE_DEADLINE",
            member_fits::<UnixTime>(object, "STRATUM_LEASE_DEADLINE"),
        ),
        (
            "env.STRATUM_POD",
            member_fits::<PodPath>(object, "STRATUM_POD"),
        ),
        (
            "env.STRATUM_INSTALLATION",
            member_fits::<InstallationId>(object, "STRATUM_INSTALLATION"),
        ),
        (
            "env.STRATUM_PERIOD",
            member_fits::<u64>(object, "STRATUM_PERIOD"),
        ),
        (
            "env.STRATUM_PERIOD_START",
            object
                .get("STRATUM_PERIOD_START")
                .is_none_or(fits::<Option<UnixTime>>),
        ),
        (
            "env.STRATUM_PERIOD_END",
            object
                .get("STRATUM_PERIOD_END")
                .is_none_or(fits::<Option<UnixTime>>),
        ),
    ];
    checks
        .iter()
        .find(|(_, ok)| !ok)
        .map(|(field, _)| Refusal::bad_request(field, "the variable is missing or malformed"))
}

/// Checks a parsed request against the runner's ceilings and its own
/// consistency.
///
/// # Errors
///
/// 400 `bad_request` naming the member: a limit that is zero or above its
/// ceiling (`limits.<name>`), `tmp_bytes` at or above `memory_bytes`
/// (`limits.tmp_bytes`), a workspace whose slot is not one of `slots` or
/// whose mode is neither `read` nor `write` (`workspace`), or an
/// environment whose installation or pod disagrees with the request
/// (`env.STRATUM_INSTALLATION`, `env.STRATUM_POD`).
///
/// A workspace that passes here is only well-formed: whether the slot is
/// this owner's is decided when the create is begun, against the slot's
/// marker and filesystem (409 `workspace_mismatch`).
pub fn validate(
    request: &CreateRequest,
    ceilings: &Ceilings,
    slots: &SlotsConfig,
) -> Result<(), Refusal> {
    let limits = &request.limits;
    let bounded = [
        (
            "limits.cpus_milli",
            u64::from(limits.cpus_milli),
            u64::from(ceilings.cpus_milli),
        ),
        (
            "limits.memory_bytes",
            limits.memory_bytes,
            ceilings.memory_bytes,
        ),
        ("limits.pids", limits.pids, ceilings.pids),
        ("limits.tmp_bytes", limits.tmp_bytes, ceilings.tmp_bytes),
    ];
    for (field, value, ceiling) in bounded {
        if value == 0 {
            return Err(Refusal::bad_request(field, "the limit is zero"));
        }
        if value > ceiling {
            return Err(Refusal::bad_request(
                field,
                "the limit is above the runner's ceiling",
            ));
        }
    }
    if limits.tmp_bytes >= limits.memory_bytes {
        return Err(Refusal::bad_request(
            "limits.tmp_bytes",
            "tmp_bytes must be below memory_bytes",
        ));
    }
    if let Some(workspace) = &request.workspace {
        if !slots.has(&workspace.slot) {
            return Err(Refusal::bad_request(
                "workspace",
                "the slot is not in the runner's list",
            ));
        }
        if !matches!(workspace.mode, WorkspaceMode::Read | WorkspaceMode::Write) {
            return Err(Refusal::bad_request(
                "workspace",
                "a workspace is mounted read or write",
            ));
        }
    }
    if request.env.installation != request.installation {
        return Err(Refusal::bad_request(
            "env.STRATUM_INSTALLATION",
            "the environment names another installation",
        ));
    }
    if request.env.pod != PodPath::pod_root(&request.owner) {
        return Err(Refusal::bad_request(
            "env.STRATUM_POD",
            "the environment names another pod",
        ));
    }
    Ok(())
}
