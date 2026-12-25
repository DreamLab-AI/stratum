#![forbid(unsafe_code)]
#[path = "../common.rs"]
mod common;
#[path = "../web_summary/mod.rs"]
mod web_summary;
use rmcp::ServiceExt;

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let service = web_summary::WebSummaryServer::new()
        .serve(rmcp::transport::stdio())
        .await?;
    service.waiting().await?;
    Ok(())
}
#[path = "../network.rs"]
mod network;
