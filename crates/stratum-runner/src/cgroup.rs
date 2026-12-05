//! Reading a started container's limits from its cgroup, and comparing
//! them with what was asked.
//!
//! The tenant user manager's container slice is bind-mounted read-only into
//! the runner (`--cgroup-root`, by default `/sys/fs/cgroup-tenant`). Each
//! container's scope is `docker-<full container ID>.scope/` under it. The
//! full ID comes from the create answer, so the files cannot belong to
//! another container whatever happens to PIDs. `/proc/<pid>/cgroup` is not
//! a route: from the runner's namespaces it is unreachable or relative
//! (host spike, X1).

use std::fs;
use std::io;
use std::path::PathBuf;

use stratum_node_core::MilliCpus;
use stratum_work_wire::runner::RunLimits;

use crate::backend::ContainerId;

/// The four limit files, as read (trimmed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CgroupLimits {
    /// `cpu.max`, for example `150000 100000`.
    pub cpu_max: String,
    /// `memory.max`, bytes or `max`.
    pub memory_max: String,
    /// `memory.swap.max`, bytes or `max`.
    pub memory_swap_max: String,
    /// `pids.max`, a count or `max`.
    pub pids_max: String,
}

impl CgroupLimits {
    /// The files a correct daemon writes for `limits`: `cpu.max` is
    /// `<millicpus × 100> 100000`, `memory.max` the memory in bytes,
    /// `memory.swap.max` `0` and `pids.max` the process count.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_runner::cgroup::CgroupLimits;
    /// use stratum_work_wire::runner::RunLimits;
    ///
    /// let limits = RunLimits { cpus_milli: 1500, memory_bytes: 67_108_864, pids: 32, tmp_bytes: 1024 };
    /// let files = CgroupLimits::expected(&limits);
    /// assert_eq!(files.cpu_max, "150000 100000");
    /// assert_eq!(files.memory_swap_max, "0");
    /// ```
    pub fn expected(limits: &RunLimits) -> Self {
        Self {
            cpu_max: MilliCpus::new(limits.cpus_milli).cpu_max(),
            memory_max: limits.memory_bytes.to_string(),
            memory_swap_max: "0".to_owned(),
            pids_max: limits.pids.to_string(),
        }
    }

    /// The names of the files whose content differs from `expected`.
    pub fn mismatches(&self, expected: &Self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.cpu_max != expected.cpu_max {
            out.push("cpu.max");
        }
        if self.memory_max != expected.memory_max {
            out.push("memory.max");
        }
        if self.memory_swap_max != expected.memory_swap_max {
            out.push("memory.swap.max");
        }
        if self.pids_max != expected.pids_max {
            out.push("pids.max");
        }
        out
    }
}

/// Why the limit files could not be read.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CgroupError {
    /// A file is missing: no scope for this ID, or a controller not
    /// delegated.
    #[error("cgroup file {file} is missing")]
    Missing {
        /// The file that is missing.
        file: &'static str,
    },
    /// A file exists and could not be read.
    #[error("cgroup file {file} could not be read")]
    Unreadable {
        /// The file.
        file: &'static str,
        /// The cause.
        #[source]
        source: io::Error,
    },
}

/// Reads a started container's four limit files by full container ID.
pub trait CgroupReader: Send + Sync + 'static {
    /// Reads `cpu.max`, `memory.max`, `memory.swap.max` and `pids.max` for
    /// the container with full ID `full_id`.
    ///
    /// # Errors
    ///
    /// [`CgroupError::Missing`] when a file does not exist,
    /// [`CgroupError::Unreadable`] for any other read failure.
    fn read(&self, full_id: &ContainerId) -> Result<CgroupLimits, CgroupError>;
}

/// The real reader: `<root>/docker-<full id>.scope/<file>`.
#[derive(Debug, Clone)]
pub struct FsCgroupReader {
    root: PathBuf,
}

impl FsCgroupReader {
    /// A reader of the slice mounted at `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The slice root.
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }
}

impl CgroupReader for FsCgroupReader {
    fn read(&self, full_id: &ContainerId) -> Result<CgroupLimits, CgroupError> {
        // `ContainerId` is 64 lower-case hex digits, so the scope name can
        // never leave the slice.
        let scope = self.root.join(format!("docker-{}.scope", full_id.as_str()));
        let read = |file: &'static str| -> Result<String, CgroupError> {
            match fs::read_to_string(scope.join(file)) {
                Ok(text) => Ok(text.trim().to_owned()),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    Err(CgroupError::Missing { file })
                }
                Err(source) => Err(CgroupError::Unreadable { file, source }),
            }
        };
        Ok(CgroupLimits {
            cpu_max: read("cpu.max")?,
            memory_max: read("memory.max")?,
            memory_swap_max: read("memory.swap.max")?,
            pids_max: read("pids.max")?,
        })
    }
}
