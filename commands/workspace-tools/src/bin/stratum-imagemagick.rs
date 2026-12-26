#![forbid(unsafe_code)]
#[path = "../common.rs"]
mod common;
#[path = "../imagemagick/mod.rs"]
mod imagemagick;
use rmcp::ServiceExt;

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let service = imagemagick::ImageMagickServer::new()
        .serve(rmcp::transport::stdio())
        .await?;
    service.waiting().await?;
    Ok(())
}
