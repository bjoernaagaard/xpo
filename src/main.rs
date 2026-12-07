//! Entrypoint for the `xpa` durable Duroxide analysis orchestrator.

use anyhow::{Result, bail};
use clap::Parser as _;

use xpa::audit::run_audit;
use xpa::cli::{Cli, Command, run_catalog, run_commands, run_provider};
use xpa::ledger::run_workflow;
use xpa::quest::run_quest;

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match &cli.command {
        Command::Commands(args) => run_commands(args),
        Command::Catalog(args) => run_catalog(args),
        Command::Provider(args) => run_provider(args).await,
        Command::Workflow(args) => run_workflow(args).await,
        Command::Audit(args) => run_audit(args),
        Command::Quest(args) => run_quest(args),
        Command::Sidecar(_) => bail!("xpa-sidecar: not implemented yet"),
        Command::Mcp => bail!("xpa-mcp: not implemented yet"),
    }
}
