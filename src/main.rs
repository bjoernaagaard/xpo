//! Entrypoint for the `xpa` durable Duroxide analysis orchestrator.

use anyhow::Result;
use clap::Parser as _;

use xpa::audit::run_audit;
use xpa::cli::{Cli, Command, run_catalog, run_commands, run_provider};
use xpa::ledger::run_workflow;
use xpa::mcp::run_mcp;
use xpa::quest::run_quest;
use xpa::sidecar::run_sidecar;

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
        Command::Sidecar(args) => run_sidecar(args),
        Command::Mcp => run_mcp(),
    }
}
