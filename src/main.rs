//! Entrypoint for the `xpo` durable Duroxide analysis orchestrator.

use anyhow::Result;
use clap::Parser as _;

use xpo::audit::run_audit;
use xpo::cli::{Cli, Command, run_catalog, run_commands, run_provider};
use xpo::ledger::run_workflow;
use xpo::mcp::run_mcp;
use xpo::quest::run_quest;
use xpo::sidecar::run_sidecar;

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
