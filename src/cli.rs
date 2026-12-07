//! Discoverable CLI surface for `xpo`.

use std::fs;
use std::io::Write as _;
use std::path::PathBuf;

use anstyle::{AnsiColor, Style};
use anyhow::{Context as _, Result};
use clap::{Parser, Subcommand, ValueEnum};
use duroxide::providers::ProviderAdmin as _;
use serde::Serialize;

use crate::catalog::{Catalog, WorkflowKind};
use crate::rusqlite_provider::RusqliteProvider;

/// Output format across every `xpo` command.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    #[default]
    Text,
    Json,
}

/// Top-level `xpo` command-line interface.
#[derive(Debug, Parser)]
#[command(
    name = "xpo",
    version,
    about = "Durable Duroxide analysis and workflow orchestrator for data prep, time series, feature engineering, modeling, math opt, and DSPy"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

/// Top-level subcommands exposed by `xpo`.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run a domain analysis workflow (`survey`, `start`, `status`, `answer`, `finish`).
    Workflow(WorkflowArgs),
    /// Run a unified multi-workflow audit composing `xpd check`, all 6 workflow surveys, and SQLite ledger debt.
    Audit(AuditArgs),
    /// Route an analysis goal across `xpd`, `xpo`, and `xpv` with concrete next commands.
    Quest(QuestArgs),
    /// Inspect the embedded 6 workflow catalogs and 7 analysis playbooks.
    Catalog(CatalogArgs),
    /// Inspect or initialize the Duroxide SQLite provider store.
    Provider(ProviderArgs),
    /// Emit machine-readable CLI capability manifest for coding agents.
    Commands(CommandsArgs),
    /// Export a `schema_version` 2 sidecar index JSON for `xpd find --index`.
    Sidecar(SidecarArgs),
    /// Run the stdio JSON-RPC 2.0 MCP server (`workflow_survey`, `audit_project`, `quest_plan`, `workflow_catalog`).
    Mcp,
}

/// Arguments for `xpo workflow`.
#[derive(Debug, clap::Args)]
pub struct WorkflowArgs {
    #[command(subcommand)]
    pub action: WorkflowAction,
}

/// Lifecycle actions on a durable workflow ledger.
#[derive(Debug, Subcommand)]
pub enum WorkflowAction {
    /// Survey Python files for domain-specific findings and catalog questions without mutating the ledger.
    Survey {
        #[arg(value_enum)]
        workflow: WorkflowKind,
        paths: Vec<PathBuf>,
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Start a durable Duroxide-backed ledger run in SQLite.
    Start {
        #[arg(value_enum)]
        workflow: WorkflowKind,
        paths: Vec<PathBuf>,
        #[arg(long, default_value = ".xpo/ledger.sqlite")]
        db: PathBuf,
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Inspect an existing durable ledger run.
    Status {
        run_id: String,
        #[arg(long, default_value = ".xpo/ledger.sqlite")]
        db: PathBuf,
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Record an evidence-backed answer for a checklist question on an open ledger run.
    Answer {
        run_id: String,
        question_id: String,
        reason: String,
        #[arg(long, default_value = ".xpo/ledger.sqlite")]
        db: PathBuf,
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Close an open ledger run once blocking findings and questions are resolved.
    Finish {
        run_id: String,
        #[arg(long)]
        force: bool,
        #[arg(long, default_value = ".xpo/ledger.sqlite")]
        db: PathBuf,
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
}

/// Arguments for `xpo audit`.
#[derive(Debug, clap::Args)]
pub struct AuditArgs {
    /// Files or directories to audit across `xpd` and all 6 `xpo` workflows.
    pub paths: Vec<PathBuf>,
    /// SQLite ledger database path for open-debt inspection.
    #[arg(long, default_value = ".xpo/ledger.sqlite")]
    pub db: PathBuf,
    /// Output format (`text` or `json`).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

/// Arguments for `xpo quest`.
#[derive(Debug, clap::Args)]
pub struct QuestArgs {
    /// Plain-language goal to route across `xpd`, `xpo`, and `xpv`.
    pub goal: String,
    /// Optional target paths referenced in emitted commands.
    #[arg(long)]
    pub paths: Vec<PathBuf>,
    /// Output format (`text` or `json`).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

/// Arguments for `xpo catalog`.
#[derive(Debug, clap::Args)]
pub struct CatalogArgs {
    /// Optional workflow slug to inspect in detail.
    #[arg(value_enum)]
    pub workflow: Option<WorkflowKind>,
    /// Output format (`text` or `json`).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

/// Arguments for `xpo provider`.
#[derive(Debug, clap::Args)]
pub struct ProviderArgs {
    #[command(subcommand)]
    pub action: ProviderAction,
}

/// Provider administration subcommands.
#[derive(Debug, Subcommand)]
pub enum ProviderAction {
    /// Open/migrate a SQLite database with the Duroxide `RusqliteProvider` and verify health.
    Check {
        #[arg(long, default_value = ".xpo/ledger.sqlite")]
        db: PathBuf,
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
}

/// Arguments for `xpo commands`.
#[derive(Debug, clap::Args)]
pub struct CommandsArgs {
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

/// Arguments for `xpo sidecar`.
#[derive(Debug, clap::Args)]
pub struct SidecarArgs {
    #[arg(long)]
    pub out: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
struct CommandSpec {
    name: &'static str,
    summary: &'static str,
    example: &'static str,
}

/// Runs `xpo commands`.
pub fn run_commands(args: &CommandsArgs) -> Result<()> {
    let specs = vec![
        CommandSpec {
            name: "workflow",
            summary: "Survey, start, inspect, answer, or finish a durable Duroxide workflow ledger",
            example: "xpo workflow start time-series forecast.py --format json",
        },
        CommandSpec {
            name: "audit",
            summary: "Run unified multi-workflow audit composing xpd check, 6 workflow surveys, and ledger debt",
            example: "xpo audit src/ --format json",
        },
        CommandSpec {
            name: "quest",
            summary: "Route a goal across xpd (static), xpo (workflows), and xpv (visual presentation)",
            example: "xpo quest \"forecast demand and verify chart\" --paths src/ --format json",
        },
        CommandSpec {
            name: "catalog",
            summary: "Inspect embedded catalogs for all 6 domain workflows and 7 analysis playbooks",
            example: "xpo catalog time-series --format json",
        },
        CommandSpec {
            name: "provider",
            summary: "Initialize and verify the bundled Duroxide SQLite provider",
            example: "xpo provider check --db .xpo/ledger.sqlite --format json",
        },
        CommandSpec {
            name: "commands",
            summary: "Emit machine-readable CLI capability manifest for coding agents",
            example: "xpo commands --format json",
        },
        CommandSpec {
            name: "sidecar",
            summary: "Export schema_version 2 sidecar index JSON for xpd find --index",
            example: "xpo sidecar --out ~/.local/share/xpd/indexes.d/xpo.json",
        },
        CommandSpec {
            name: "mcp",
            summary: "Run stdio JSON-RPC 2.0 MCP server exposing workflow_survey, audit_project, quest_plan, and workflow_catalog",
            example: "xpo mcp",
        },
    ];
    let mut out = anstream::stdout().lock();
    match args.format {
        OutputFormat::Json => {
            let payload = serde_json::json!({
                "schema_version": 1,
                "name": "xpo",
                "version": env!("CARGO_PKG_VERSION"),
                "commands": specs,
            });
            writeln!(out, "{}", serde_json::to_string_pretty(&payload)?)?;
        }
        OutputFormat::Text => {
            let bold = Style::new().bold().fg_color(Some(AnsiColor::Cyan.into()));
            let reset = Style::new();
            writeln!(
                out,
                "{bold}xpo {}{reset} — durable Duroxide analysis orchestrator",
                env!("CARGO_PKG_VERSION")
            )?;
            for s in specs {
                writeln!(out, "  {:10} {}", s.name, s.summary)?;
            }
        }
    }
    Ok(())
}

/// Runs `xpo catalog`.
pub fn run_catalog(args: &CatalogArgs) -> Result<()> {
    let catalog = Catalog::load()?;
    let mut out = anstream::stdout().lock();
    if let Some(kind) = args.workflow {
        let wf = catalog.workflow(kind);
        match args.format {
            OutputFormat::Json => writeln!(out, "{}", serde_json::to_string_pretty(wf)?)?,
            OutputFormat::Text => {
                writeln!(
                    out,
                    "{} — {} ({} facts, {} questions, script: {})",
                    wf.slug,
                    wf.summary,
                    wf.facts.len(),
                    wf.questions.len(),
                    wf.facts_script
                )?;
                for q in &wf.questions {
                    writeln!(out, "  {:24} {}", q.id, q.prompt())?;
                }
            }
        }
        return Ok(());
    }
    match args.format {
        OutputFormat::Json => writeln!(out, "{}", serde_json::to_string_pretty(catalog)?)?,
        OutputFormat::Text => {
            writeln!(
                out,
                "xpo catalog: {} workflows, {} playbooks",
                catalog.workflows.len(),
                catalog.playbooks.len()
            )?;
            for wf in &catalog.workflows {
                writeln!(
                    out,
                    "  {:20} {} facts, {} questions — {}",
                    wf.slug,
                    wf.facts.len(),
                    wf.questions.len(),
                    wf.summary
                )?;
            }
        }
    }
    Ok(())
}

/// Runs `xpo provider`.
pub async fn run_provider(args: &ProviderArgs) -> Result<()> {
    match &args.action {
        ProviderAction::Check { db, format } => {
            if let Some(parent) = db.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create directory {}", parent.display()))?;
            }
            let url = format!("sqlite:{}?mode=rwc", db.display());
            let provider = RusqliteProvider::new(&url)
                .await
                .with_context(|| format!("xpo-provider: failed to open {url}"))?;
            let metrics = provider
                .get_system_metrics()
                .await
                .map_err(|e| anyhow::anyhow!("xpo-provider: metrics check failed: {e}"))?;
            let mut out = anstream::stdout().lock();
            match format {
                OutputFormat::Json => {
                    let payload = serde_json::json!({
                        "schema_version": 1,
                        "provider": "rusqlite",
                        "ok": true,
                        "db": db.display().to_string(),
                        "total_instances": metrics.total_instances,
                        "running_instances": metrics.running_instances,
                    });
                    writeln!(out, "{}", serde_json::to_string_pretty(&payload)?)?;
                }
                OutputFormat::Text => {
                    writeln!(
                        out,
                        "rusqlite provider ok: {} (instances: {}, running: {})",
                        db.display(),
                        metrics.total_instances,
                        metrics.running_instances
                    )?;
                }
            }
            Ok(())
        }
    }
}
