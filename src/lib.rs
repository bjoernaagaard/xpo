//! Library root for `xpo`: Duroxide SQLite provider, 6 domain analysis workflows,
//! durable ledger, cross-tool audit/quest router, sidecar index, and MCP server.

mod audit;
mod catalog;
mod cli;
mod domains;
mod ledger;
mod mcp;
mod packages;
mod quest;
#[doc(hidden)]
#[expect(
    dead_code,
    reason = "duroxide 0.2.1 provider keeps its full ProviderAdmin API intact for conformance tests"
)]
pub mod rusqlite_provider;
mod sidecar;
mod xpd;

use anyhow::Result;

/// Parses command-line arguments and runs the requested `xpo` subcommand.
///
/// # Errors
///
/// Returns an error if SQLite ledger operations, Duroxide provider checks,
/// catalog loading, or IO/serialization fail.
pub async fn run_cli() -> Result<()> {
    cli::run().await
}
