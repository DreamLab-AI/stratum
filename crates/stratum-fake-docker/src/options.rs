//! Command-line flags and the `--image` specification.

use std::path::PathBuf;
use std::str::FromStr;

use clap::Parser;

/// The fake engine's flags.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "stratum-fake-docker",
    version,
    about = "Test support: a fake of the Docker Engine API subset the Stratum runner uses"
)]
pub struct Args {
    /// The Unix socket to serve the Docker Engine API on. A stale socket at
    /// this path is replaced; any other file is refused.
    #[arg(long)]
    pub socket: PathBuf,
    /// Where each container's output, process group record and volume
    /// directories are kept. Created if absent. Output files are never
    /// removed, so a test can search them after the container is gone.
    #[arg(long)]
    pub state_dir: PathBuf,
    /// The directory standing in for the tenant user manager's container
    /// slice: a started container's limit files are written to
    /// `<cgroup-root>/docker-<full id>.scope/`. Created if absent.
    #[arg(long)]
    pub cgroup_root: PathBuf,
    /// An image the engine holds: `<id>=<binary>[,volume=<path>]...[,arg=<a>]...`.
    /// `<id>` is `sha256:` and 64 lower-case hex digits. A container of this
    /// image runs `<binary>` with the `arg=` values (or the create's `Cmd`),
    /// then `--lease-dir <source>` when a bind mount targets `/run/stratum`,
    /// `--workspace-dir <source>` when one targets `/workspace`,
    /// `--egress-dir <source>` when one targets `/run/stratum-egress`,
    /// `--report <source>` when one targets `/run/stratum-wipe/report.json`,
    /// and `--auth-dir`, `--cache-dir` or `--member-skills-dir <source>` when
    /// one targets that directory under `/run/stratum-wipe/member/`.
    /// Each `volume=` is declared in the image's configuration. Repeatable.
    #[arg(long = "image", value_name = "SPEC")]
    pub images: Vec<ImageSpec>,
}

/// One `--image` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageSpec {
    /// The 64 lower-case hex digits of the image ID, without `sha256:`.
    pub hex: String,
    /// The host binary a container of this image runs.
    pub binary: PathBuf,
    /// Volumes the image's configuration declares.
    pub volumes: Vec<String>,
    /// The image's default arguments, in order.
    pub args: Vec<String>,
}

impl ImageSpec {
    /// The full image ID, `sha256:<hex>`.
    #[must_use]
    pub fn id(&self) -> String {
        format!("sha256:{}", self.hex)
    }
}

/// Why an `--image` value was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageSpecError(String);

impl std::fmt::Display for ImageSpecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ImageSpecError {}

/// Whether `text` is 64 lower-case hex digits.
pub(crate) fn is_hex64(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl FromStr for ImageSpec {
    type Err = ImageSpecError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (id, rest) = text
            .split_once('=')
            .ok_or_else(|| ImageSpecError(format!("`{text}`: expected <id>=<binary>")))?;
        let hex = id
            .strip_prefix("sha256:")
            .filter(|hex| is_hex64(hex))
            .ok_or_else(|| {
                ImageSpecError(format!(
                    "`{id}`: an image ID is sha256: and 64 lower-case hex digits"
                ))
            })?;
        let mut parts = rest.split(',');
        let binary = parts.next().unwrap_or_default();
        if binary.is_empty() {
            return Err(ImageSpecError(format!("`{text}`: no binary")));
        }
        let mut spec = Self {
            hex: hex.to_owned(),
            binary: PathBuf::from(binary),
            volumes: Vec::new(),
            args: Vec::new(),
        };
        for part in parts {
            if let Some(volume) = part.strip_prefix("volume=") {
                if !volume.starts_with('/') {
                    return Err(ImageSpecError(format!(
                        "`{volume}`: a volume is an absolute path"
                    )));
                }
                spec.volumes.push(volume.to_owned());
            } else if let Some(arg) = part.strip_prefix("arg=") {
                spec.args.push(arg.to_owned());
            } else {
                return Err(ImageSpecError(format!(
                    "`{part}`: expected volume=<path> or arg=<value>"
                )));
            }
        }
        Ok(spec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn an_image_spec_carries_volumes_and_arguments_in_order() {
        let spec: ImageSpec = format!("sha256:{HEX}=/bin/probe,arg=head-loop,volume=/data,arg=x")
            .parse()
            .expect("valid spec");
        assert_eq!(spec.hex, HEX, "hex");
        assert_eq!(spec.binary, PathBuf::from("/bin/probe"), "binary");
        assert_eq!(spec.volumes, vec!["/data".to_owned()], "volumes");
        assert_eq!(
            spec.args,
            vec!["head-loop".to_owned(), "x".to_owned()],
            "args"
        );
        assert_eq!(spec.id(), format!("sha256:{HEX}"), "id");
    }

    #[test]
    fn a_malformed_image_spec_is_refused() {
        for bad in [
            format!("{HEX}=/bin/x"),
            format!("sha256:{}=/bin/x", HEX.to_uppercase()),
            format!("sha256:{HEX}"),
            format!("sha256:{HEX}="),
            format!("sha256:{HEX}=/bin/x,volume=data"),
            format!("sha256:{HEX}=/bin/x,other=1"),
        ] {
            assert!(bad.parse::<ImageSpec>().is_err(), "{bad} is refused");
        }
    }
}
