//! Entrypoint for the `xpo` durable Duroxide analysis orchestrator.

use anyhow::Result;

#[tokio::main]
async fn main() -> Result<()> {
    xpo::run_cli().await
}
