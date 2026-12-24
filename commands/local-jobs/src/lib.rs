//! Shared worker process limits for trusted, locally provisioned executables.
use anyhow::{bail, ensure, Context, Result};
use seccompiler::{BpfProgram, SeccompAction, SeccompFilter};
use std::{
    fs::File,
    io::{Read, Seek},
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use wait_timeout::ChildExt;

/// Install a filter before spawning any threads or tools. Children inherit it across exec.
pub fn offline() -> Result<()> {
    let prog: BpfProgram = SeccompFilter::new(
        [
            (
                libc::SYS_socket,
                vec![seccompiler::SeccompRule::new(vec![
                    seccompiler::SeccompCondition::new(
                        0,
                        seccompiler::SeccompCmpArgLen::Dword,
                        seccompiler::SeccompCmpOp::Ne,
                        libc::AF_UNIX as u64,
                    )?,
                ])?],
            ),
            (libc::SYS_io_uring_setup, vec![]),
        ]
        .into_iter()
        .collect(),
        SeccompAction::Allow,
        SeccompAction::Errno(libc::EPERM as u32),
        std::env::consts::ARCH.try_into()?,
    )?
    .try_into()?;
    seccompiler::apply_filter(&prog)?;
    Ok(())
}

/// Discard inherited credentials, config and input. Use a fresh private home.
pub fn command(tool: &str, home: &Path) -> Result<Command> {
    let mut cmd = Command::new(tool);
    cmd.env_clear()
        .env("HOME", home)
        .env("TMPDIR", home)
        .env("PATH", std::env::var("PATH")?)
        .env("LANG", "C.UTF-8")
        .current_dir(home)
        .stdin(Stdio::null())
        .process_group(0);
    if let Some(cert) = std::env::var_os("SSL_CERT_FILE") {
        cmd.env("SSL_CERT_FILE", cert);
    }
    Ok(cmd)
}

/// Keep raw output off the terminal. The caller selects fields to publish.
pub fn run(cmd: &mut Command, seconds: u64, max_bytes: u64) -> Result<(i32, Vec<u8>)> {
    capture(cmd, seconds, max_bytes, false)
}

/// Also capture warnings from renderers which can silently substitute flat terrain.
pub fn capture(
    cmd: &mut Command,
    seconds: u64,
    max_bytes: u64,
    warnings: bool,
) -> Result<(i32, Vec<u8>)> {
    let mut out = tempfile::tempfile()?;
    let mut child = cmd
        .stdout(out.try_clone()?)
        .stderr(if warnings {
            Stdio::from(out.try_clone()?)
        } else {
            Stdio::null()
        })
        .spawn()
        .with_context(|| format!("start {:?}", cmd.get_program()))?;
    let Some(status) = child.wait_timeout(Duration::from_secs(seconds))? else {
        // SAFETY: this unreaped child leads the new process group created above.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        child.wait()?;
        bail!("{:?} timed out", cmd.get_program());
    };
    let bytes = read_limited(&mut out, max_bytes)?;
    Ok((status.code().context("tool terminated by signal")?, bytes))
}

fn read_limited(out: &mut File, max_bytes: u64) -> Result<Vec<u8>> {
    ensure!(
        out.metadata()?.len() <= max_bytes,
        "tool report exceeds limit"
    );
    out.rewind()?;
    let mut bytes = Vec::new();
    out.take(max_bytes + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= max_bytes, "tool report exceeds limit");
    Ok(bytes)
}
