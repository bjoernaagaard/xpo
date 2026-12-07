//! Library root for `xpo`: Duroxide SQLite provider, 6 domain analysis workflows,
//! durable ledger, cross-tool audit/quest router, sidecar index, and MCP server.

pub mod audit;
pub mod catalog;
pub mod cli;
pub mod domains;
pub mod ledger;
pub mod mcp;
pub mod quest;
#[expect(
    dead_code,
    reason = "duroxide 0.2.1 provider keeps its full ProviderAdmin API intact for conformance tests"
)]
pub(crate) mod rusqlite_provider;
pub mod sidecar;
