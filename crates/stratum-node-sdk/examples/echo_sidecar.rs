//! Run inside a Stratum sidecar image with one declared tool, `echo`.
use std::path::PathBuf;
use std::time::Duration;
use stratum_node_sdk::client::{socket_in, LeaseClient, DEFAULT_LEASE_DIR};
use stratum_node_sdk::env::JobEnvironment;
use stratum_node_sdk::stratum_work_wire::proxy::ToolReply;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The integration harness passes the host path of the lease mount.
    let mut args = std::env::args_os().skip(1);
    let dir = match args.next() {
        Some(flag) if flag == "--lease-dir" => {
            PathBuf::from(args.next().ok_or("missing lease directory")?)
        }
        None => PathBuf::from(DEFAULT_LEASE_DIR),
        Some(_) => return Err("unexpected argument".into()),
    };
    let client = LeaseClient::new(socket_in(&dir), JobEnvironment::from_process()?);
    let mut reply = None;
    loop {
        if let Some(call) = client.exchange(reply.take())? {
            reply = Some(ToolReply {
                id: call.id,
                failed: call.tool != "echo",
                output: call.arguments,
            });
        } else {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}
