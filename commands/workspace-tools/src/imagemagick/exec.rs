//! ImageMagick 7 runs in the member workspace, with the member's file access.
use serde_json::{json, Value};
use std::{io, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};

async fn capture(stream: impl AsyncRead + Unpin) -> io::Result<String> {
    let mut bytes = Vec::new();
    let mut reader = stream.take(65537);
    reader.read_to_end(&mut bytes).await?;
    if bytes.len() > 65536 {
        return Err(io::Error::other("ImageMagick output exceeds 64 KiB"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

async fn run(args: &[String]) -> io::Result<Value> {
    let mut child = Command::new("magick")
        .kill_on_drop(true)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("MAGICK_MEMORY_LIMIT", "256MiB")
        .env("MAGICK_DISK_LIMIT", "1GiB")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let (stdout, stderr, status) =
        tokio::try_join!(capture(stdout), capture(stderr), child.wait())?;
    let mut result = json!({"success":status.success(),"stdout":stdout,"stderr":stderr,"command":format!("magick {}",args.join(" "))});
    if !status.success() {
        result["error"] = json!("ImageMagick failed");
        result["returncode"] = json!(status.code());
    }
    Ok(result)
}

pub async fn run_imagemagick(args: &[String], timeout: Duration) -> Value {
    if args
        .iter()
        .any(|arg| arg.contains("://") || arg.starts_with('@'))
    {
        return json!({"success":false,"error":"Use direct local file paths"});
    }
    match tokio::time::timeout(timeout, run(args)).await {
        Ok(Ok(value)) => value,
        Ok(Err(err)) => json!({"success":false,"error":err.to_string()}),
        Err(_) => json!({"success":false,"error":"ImageMagick timed out"}),
    }
}

pub async fn run_identify(path: &str, verbose: bool) -> Value {
    let mut args = vec!["identify".to_owned()];
    if verbose {
        args.push("-verbose".to_owned());
    }
    args.push(path.to_owned());
    let result = run_imagemagick(&args, Duration::from_secs(30)).await;
    if result["success"] == true {
        json!({"success":true,"info":result["stdout"],"file":path})
    } else {
        result
    }
}
