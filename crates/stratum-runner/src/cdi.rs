//! Container Device Interface (CDI) names for the opt-in workspace GPU
//! setting (`--workspace-gpu`).
//!
//! A workspace worker has no device by default. An operator of a node with
//! a GPU may give every workspace worker one or more CDI devices, which the
//! runner sends as one `HostConfig.DeviceRequests` entry with driver `cdi`
//! and nothing else: no `Privileged`, no `Devices` path, no capability.
//! The tenant daemon resolves each name against its own CDI specification
//! files, so the runner never names a host path.
//!
//! Only fully qualified names are accepted, `vendor.tld/class=name`, from a
//! conservative character set:
//!
//! - `vendor`: a lower-case domain with at least one dot, labels of
//!   `a-z`, `0-9` and `-`, each starting with a letter or digit and not
//!   ending in `-`;
//! - `class`: `a-z`, `0-9`, `-` and `_`, starting with a letter;
//! - `name`: ASCII letters, digits, `-`, `_`, `.` and `:`, starting and
//!   ending with a letter or digit.
//!
//! `name` may be `all` (every device of that class the daemon knows). It is
//! accepted because an operator who types it means it, but it cannot be
//! combined with another device of the same `vendor/class`.

use anyhow::bail;

/// The most CDI devices one setting may name.
pub const MAX_CDI_DEVICES: usize = 16;

/// The longest CDI name accepted, in bytes.
pub const MAX_CDI_NAME_LEN: usize = 255;

/// The device driver Docker uses for CDI device requests.
pub const CDI_DRIVER: &str = "cdi";

/// Whether `value` is a fully qualified CDI device name this runner
/// accepts (see the [module documentation](self)).
///
/// ```
/// use stratum_runner::cdi::is_cdi_name;
///
/// assert!(is_cdi_name("nvidia.com/gpu=2"));
/// assert!(is_cdi_name("nvidia.com/gpu=all"));
/// assert!(!is_cdi_name("/dev/nvidia0"));
/// assert!(!is_cdi_name("gpu=2"));
/// ```
pub fn is_cdi_name(value: &str) -> bool {
    if value.is_empty() || value.len() > MAX_CDI_NAME_LEN {
        return false;
    }
    let Some((kind, name)) = value.split_once('=') else {
        return false;
    };
    let Some((vendor, class)) = kind.split_once('/') else {
        return false;
    };
    vendor_ok(vendor) && class_ok(class) && name_ok(name)
}

fn vendor_ok(vendor: &str) -> bool {
    let labels: Vec<&str> = vendor.split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|label| {
            let bytes = label.as_bytes();
            !bytes.is_empty()
                && bytes.len() <= 63
                && bytes[0].is_ascii_alphanumeric()
                && bytes[bytes.len() - 1] != b'-'
                && bytes
                    .iter()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        })
}

fn class_ok(class: &str) -> bool {
    let bytes = class.as_bytes();
    !bytes.is_empty()
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
}

fn name_ok(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// Checks the `--workspace-gpu` values and returns the CDI names in the
/// order given. Empty entries are ignored (Compose passes an empty value
/// when the variable is unset), so no entry at all means no device.
///
/// # Errors
///
/// When an entry is not a fully qualified CDI name, a name repeats, `all`
/// is combined with another device of its `vendor/class`, or there are
/// more than [`MAX_CDI_DEVICES`].
///
/// ```
/// use stratum_runner::cdi::parse_cdi_devices;
///
/// let none = parse_cdi_devices(&[String::new()]).unwrap();
/// assert!(none.is_empty());
/// let two = parse_cdi_devices(&["nvidia.com/gpu=2".into(), "nvidia.com/gpu=0".into()]).unwrap();
/// assert_eq!(two, ["nvidia.com/gpu=2", "nvidia.com/gpu=0"]);
/// assert!(parse_cdi_devices(&["all".into()]).is_err());
/// ```
pub fn parse_cdi_devices(entries: &[String]) -> anyhow::Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for entry in entries.iter().map(|e| e.trim()).filter(|e| !e.is_empty()) {
        if !is_cdi_name(entry) {
            bail!(
                "--workspace-gpu {entry}: expected a fully qualified CDI device name, \
                 vendor.tld/class=name (for example nvidia.com/gpu=0)"
            );
        }
        if out.iter().any(|seen| seen == entry) {
            bail!("--workspace-gpu {entry}: named twice");
        }
        out.push(entry.to_owned());
    }
    if out.len() > MAX_CDI_DEVICES {
        bail!("--workspace-gpu: at most {MAX_CDI_DEVICES} devices");
    }
    for entry in &out {
        if let Some(kind) = entry.strip_suffix("=all") {
            let others = out
                .iter()
                .filter(|other| *other != entry)
                .any(|other| other.split_once('=').is_some_and(|(k, _)| k == kind));
            if others {
                bail!(
                    "--workspace-gpu {entry}: `all` cannot be combined with another {kind} device"
                );
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn accepts_fully_qualified_names() {
        for good in [
            "nvidia.com/gpu=0",
            "nvidia.com/gpu=2",
            "nvidia.com/gpu=all",
            "nvidia.com/gpu=GPU-example-uuid",
            "nvidia.com/gpu=0:1",
            "nvidia.com/mig=MIG-abc_1.2",
            "amd.com/gpu=0",
            "example.co.uk/fpga-card=x",
        ] {
            assert!(is_cdi_name(good), "{good}");
        }
    }

    #[test]
    fn refuses_anything_else() {
        for bad in [
            "",
            "all",
            "0",
            "gpu=0",
            "nvidia/gpu=0",
            "nvidia.com/gpu",
            "nvidia.com=0",
            "nvidia.com/=0",
            "nvidia.com/gpu=",
            "NVIDIA.com/gpu=0",
            "nvidia.com/GPU=0",
            "nvidia.com/0gpu=0",
            "-nvidia.com/gpu=0",
            "nvidia-.com/gpu=0",
            "nvidia..com/gpu=0",
            ".nvidia.com/gpu=0",
            "nvidia.com/gpu/x=0",
            "nvidia.com/gpu=0=1",
            "nvidia.com/gpu=-0",
            "nvidia.com/gpu=0-",
            "nvidia.com/gpu=0 1",
            "nvidia.com/gpu=../0",
            "nvidia.com/gpu=0/1",
            "nvidia.com/gpu=$(id)",
            "nvidia.com/gpu=0,1",
            "/dev/nvidia0",
            "/dev/nvidia0:/dev/nvidia0:rwm",
        ] {
            assert!(!is_cdi_name(bad), "{bad:?}");
        }
        let long = format!("nvidia.com/gpu={}", "a".repeat(MAX_CDI_NAME_LEN));
        assert!(!is_cdi_name(&long), "over the length limit");
    }

    #[test]
    fn parse_ignores_empty_entries_and_keeps_order() {
        assert_eq!(parse_cdi_devices(&[]).expect("none"), Vec::<String>::new());
        assert_eq!(
            parse_cdi_devices(&strings(&["", "  "])).expect("empty"),
            Vec::<String>::new()
        );
        assert_eq!(
            parse_cdi_devices(&strings(&["nvidia.com/gpu=2", "", "nvidia.com/gpu=0"]))
                .expect("two"),
            ["nvidia.com/gpu=2", "nvidia.com/gpu=0"]
        );
        assert_eq!(
            parse_cdi_devices(&strings(&["nvidia.com/gpu=all"])).expect("all alone"),
            ["nvidia.com/gpu=all"]
        );
        assert_eq!(
            parse_cdi_devices(&strings(&["nvidia.com/gpu=all", "amd.com/gpu=0"]))
                .expect("all of one kind beside another kind"),
            ["nvidia.com/gpu=all", "amd.com/gpu=0"]
        );
    }

    #[test]
    fn parse_refuses_bad_repeated_and_mixed_entries() {
        for bad in [
            vec!["nvidia.com/gpu=0", "2"],
            vec!["nvidia.com/gpu=0", "nvidia.com/gpu=0"],
            vec!["nvidia.com/gpu=all", "nvidia.com/gpu=1"],
            vec!["nvidia.com/gpu=1", "nvidia.com/gpu=all"],
            vec!["--privileged"],
        ] {
            assert!(parse_cdi_devices(&strings(&bad)).is_err(), "{bad:?}");
        }
        let many: Vec<String> = (0..=MAX_CDI_DEVICES)
            .map(|i| format!("nvidia.com/gpu={i}"))
            .collect();
        assert!(parse_cdi_devices(&many).is_err(), "too many");
    }
}
