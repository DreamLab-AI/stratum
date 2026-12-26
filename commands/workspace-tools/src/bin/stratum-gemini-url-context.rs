#![forbid(unsafe_code)]
#[path = "../common.rs"]
mod common;
#[path = "../gemini_url_context/mod.rs"]
mod gemini_url_context;
use rmcp::ServiceExt;

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let service = gemini_url_context::GeminiUrlContextServer::new()
        .serve(rmcp::transport::stdio())
        .await?;
    service.waiting().await?;
    Ok(())
}
#[path = "../member_config.rs"]
mod member_config;
#[path = "../network.rs"]
mod network;
