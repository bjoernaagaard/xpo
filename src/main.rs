//! Entrypoint for the `xpa` durable Duroxide analysis orchestrator.

use anyhow::{Result, bail};
use clap::Parser as _;

use xpa::cli::{Cli, Command, run_catalog, run_commands, run_provider};

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match &cli.command {
        Command::Commands(args) => run_commands(args),
        Command::Catalog(args) => run_catalog(args),
        Command::Provider(args) => run_provider(args).await,
        Command::Workflow(_) => bail!("xpa-workflow: not implemented yet"),
        Command::Audit(_) => bail!("xpa-audit: not implemented yet"),
        Command::Quest(_) => bail!("xpa-quest: not implemented yet"),
        Command::Sidecar(_) => bail!("xpa-sidecar: not implemented yet"),
        Command::Mcp => bail!("xpa-mcp: not implemented yet"),
    }
}
