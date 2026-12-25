#![forbid(unsafe_code)]
#[path = "../common.rs"]
mod common;
#[path = "../reddit/mod.rs"]
mod reddit;
use rmcp::ServiceExt;

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let service = reddit::Reddit::new()
        .serve(rmcp::transport::stdio())
        .await?;
    service.waiting().await?;
    Ok(())
}
#[path = "../member_config.rs"]
mod member_config;
#[path = "../network.rs"]
mod network;
