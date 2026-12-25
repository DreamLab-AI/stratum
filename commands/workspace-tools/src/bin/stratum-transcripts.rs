//! Member-owned transcript archive and optional reviewed source collection.
#![forbid(unsafe_code)]
#[path = "../archive/mod.rs"]
mod archive;
#[path = "../network.rs"]
mod network;

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    archive::run().await
}
