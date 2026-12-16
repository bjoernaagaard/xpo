//! Discoverable CLI surface and stdout formatting for `xpo`.
//!
//! Strictly sits at the top of the module dependency graph; no domain module imports `cli`.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anstyle::{AnsiColor, Style};
use anyhow::{Context as _, Result};
use clap::{Parser, Subcommand, ValueEnum};
use duroxide::providers::ProviderAdmin as _;
use serde::Serialize;

use crate::audit::audit_project;
use crate::catalog::{Catalog, WorkflowKind, ensure_parent_dir};
use crate::ledger::{FinishMode, finish_run, load_run, record_answer, start_run, survey_workflow};
use crate::mcp::{McpOptions, McpTransport, run_mcp_server};
use crate::quest::plan_quest;
use crate::rusqlite_provider::RusqliteProvider;
use crate::sidecar::{build_sidecar_json, write_sidecar_file};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
enum OutputFormat {
    #[default]
    Text,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CliWorkflow {
    DataPrep,
    TimeSeries,
    FeatureEngineering,
    Modeling,
    MathOpt,
    Dspy,
}

impl From<CliWorkflow> for WorkflowKind {
    fn from(value: CliWorkflow) -> Self {
        match value {
            CliWorkflow::DataPrep => Self::DataPrep,
            CliWorkflow::TimeSeries => Self::TimeSeries,
            CliWorkflow::FeatureEngineering => Self::FeatureEngineering,
            CliWorkflow::Modeling => Self::Modeling,
            CliWorkflow::MathOpt => Self::MathOpt,
            CliWorkflow::Dspy => Self::Dspy,
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "xpo",
    version,
    about = "Durable Duroxide analysis and workflow orchestrator for data prep, time series, feature engineering, modeling, math opt, and DSPy"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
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
    /// Run the MCP 2026-07-28 server over stdio or opt-in Streamable HTTP.
    Mcp(McpArgs),
}

#[derive(Debug, clap::Args)]
struct McpArgs {
    /// Project root directory bounding all local file and SQLite ledger paths.
    #[arg(long)]
    root: Option<PathBuf>,
    /// Wire transport (`stdio` or `http` Streamable HTTP).
    #[arg(long, value_enum, default_value_t = McpTransport::Stdio)]
    transport: McpTransport,
    /// Bind address for `--transport http` (non-loopback requires `XPO_MCP_AUTH_TOKEN`).
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    /// Listen port for `--transport http`.
    #[arg(long, default_value_t = 8000)]
    port: u16,
}

#[derive(Debug, clap::Args)]
struct WorkflowArgs {
    #[command(subcommand)]
    action: WorkflowAction,
}

#[derive(Debug, Subcommand)]
enum WorkflowAction {
    /// Survey Python files for domain-specific findings and catalog questions without mutating the ledger.
    Survey {
        #[arg(value_enum)]
        workflow: CliWorkflow,
        /// JSON output of `py/series_facts.py` for this time-series panel.
        #[arg(long)]
        series_facts: Option<PathBuf>,
        paths: Vec<PathBuf>,
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Start a durable Duroxide-backed ledger run in SQLite.
    Start {
        #[arg(value_enum)]
        workflow: CliWorkflow,
        /// JSON output of `py/series_facts.py` for this time-series panel.
        #[arg(long)]
        series_facts: Option<PathBuf>,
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

#[derive(Debug, clap::Args)]
struct AuditArgs {
    /// Files or directories to audit across `xpd` and all 6 `xpo` workflows.
    paths: Vec<PathBuf>,
    /// SQLite ledger database path for open-debt inspection.
    #[arg(long, default_value = ".xpo/ledger.sqlite")]
    db: PathBuf,
    /// Output format (`text` or `json`).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

#[derive(Debug, clap::Args)]
struct QuestArgs {
    /// Plain-language goal to route across `xpd`, `xpo`, and `xpv`.
    goal: String,
    /// Optional target paths referenced in emitted commands.
    #[arg(long)]
    paths: Vec<PathBuf>,
    /// Output format (`text` or `json`).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

#[derive(Debug, clap::Args)]
struct CatalogArgs {
    /// Optional workflow slug to inspect in detail.
    #[arg(value_enum)]
    workflow: Option<CliWorkflow>,
    /// Output format (`text` or `json`).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

#[derive(Debug, clap::Args)]
struct ProviderArgs {
    #[command(subcommand)]
    action: ProviderAction,
}

#[derive(Debug, Subcommand)]
enum ProviderAction {
    /// Open/migrate a SQLite database with the Duroxide `RusqliteProvider` and verify health.
    Check {
        #[arg(long, default_value = ".xpo/ledger.sqlite")]
        db: PathBuf,
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
}

#[derive(Debug, clap::Args)]
struct CommandsArgs {
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,
}

#[derive(Debug, clap::Args)]
struct SidecarArgs {
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
struct CommandSpec {
    name: &'static str,
    summary: &'static str,
    example: &'static str,
}

const COMMAND_SPECS: &[CommandSpec] = &[
    CommandSpec {
        name: "workflow",
        summary: "Survey, start, inspect, answer, or finish a durable Duroxide workflow ledger",
        example: "uvx xpo@latest workflow start time-series forecast.py --format json",
    },
    CommandSpec {
        name: "audit",
        summary: "Run unified multi-workflow audit composing xpd check, 6 workflow surveys, and ledger debt",
        example: "uvx xpo@latest audit src/ --format json",
    },
    CommandSpec {
        name: "quest",
        summary: "Route a goal across xpd (static), xpo (workflows), and xpv (visual presentation)",
        example: "uvx xpo@latest quest \"forecast demand and verify chart\" --paths src/ --format json",
    },
    CommandSpec {
        name: "catalog",
        summary: "Inspect embedded catalogs for all 6 domain workflows and 7 analysis playbooks",
        example: "uvx xpo@latest catalog time-series --format json",
    },
    CommandSpec {
        name: "provider",
        summary: "Initialize and verify the bundled Duroxide SQLite provider",
        example: "uvx xpo@latest provider check --db .xpo/ledger.sqlite --format json",
    },
    CommandSpec {
        name: "commands",
        summary: "Emit machine-readable CLI capability manifest for coding agents",
        example: "uvx xpo@latest commands --format json",
    },
    CommandSpec {
        name: "sidecar",
        summary: "Export schema_version 2 sidecar index JSON for xpd find --index",
        example: "uvx xpo@latest sidecar --out ~/.local/share/xpd/indexes.d/xpo.json",
    },
    CommandSpec {
        name: "mcp",
        summary: "Run MCP 2026-07-28 server (10 tools, resources, prompts, completions, SEP-2663 tasks, stdio/HTTP)",
        example: "uvx xpo@latest mcp --root .",
    },
];

/// Parses CLI arguments and executes the selected `xpo` subcommand.
pub(crate) async fn run() -> Result<()> {
    let cli = Cli::parse();
    match &cli.command {
        Command::Commands(args) => handle_commands(args),
        Command::Catalog(args) => handle_catalog(args),
        Command::Provider(args) => handle_provider(args).await,
        Command::Workflow(args) => handle_workflow(args).await,
        Command::Audit(args) => handle_audit(args),
        Command::Quest(args) => handle_quest(args),
        Command::Sidecar(args) => handle_sidecar(args),
        Command::Mcp(args) => handle_mcp(args).await,
    }
}

async fn handle_mcp(args: &McpArgs) -> Result<()> {
    let (policy, options) = McpOptions::resolve(
        args.root.clone(),
        args.transport,
        args.host.clone(),
        args.port,
    )?;
    run_mcp_server(policy, options).await
}

fn emit_output<T: Serialize>(
    value: &T,
    format: OutputFormat,
    render_text: impl FnOnce() -> String,
) -> Result<()> {
    let mut out = anstream::stdout().lock();
    match format {
        OutputFormat::Json => writeln!(out, "{}", serde_json::to_string_pretty(value)?)?,
        OutputFormat::Text => writeln!(out, "{}", render_text())?,
    }
    Ok(())
}

fn handle_commands(args: &CommandsArgs) -> Result<()> {
    let payload = serde_json::json!({
        "schema_version": 1,
        "name": "xpo",
        "version": env!("CARGO_PKG_VERSION"),
        "commands": COMMAND_SPECS,
    });
    emit_output(&payload, args.format, || {
        let bold = Style::new().bold().fg_color(Some(AnsiColor::Cyan.into()));
        let mut lines = vec![format!(
            "{bold}xpo {}{bold:#} — durable Duroxide analysis orchestrator",
            env!("CARGO_PKG_VERSION")
        )];
        for spec in COMMAND_SPECS {
            lines.push(format!("  {:10} {}", spec.name, spec.summary));
        }
        lines.join("\n")
    })
}

fn handle_catalog(args: &CatalogArgs) -> Result<()> {
    let catalog = Catalog::load()?;
    if let Some(cli_wf) = args.workflow {
        let wf = catalog.workflow(cli_wf.into());
        return emit_output(wf, args.format, || {
            let mut lines = vec![format!(
                "{} — {} ({} facts, {} questions, script: {})",
                wf.slug,
                wf.summary,
                wf.facts.len(),
                wf.questions.len(),
                wf.facts_script
            )];
            for q in &wf.questions {
                lines.push(format!("  {:24} {}", q.id, q.prompt()));
            }
            lines.join("\n")
        });
    }
    emit_output(catalog, args.format, || {
        let mut lines = vec![format!(
            "xpo catalog: {} workflows, {} playbooks",
            catalog.workflows.len(),
            catalog.playbooks.len()
        )];
        for wf in &catalog.workflows {
            lines.push(format!(
                "  {:20} {} facts, {} questions — {}",
                wf.slug,
                wf.facts.len(),
                wf.questions.len(),
                wf.summary
            ));
        }
        lines.join("\n")
    })
}

async fn handle_provider(args: &ProviderArgs) -> Result<()> {
    match &args.action {
        ProviderAction::Check { db, format } => check_provider(db, *format).await,
    }
}

async fn check_provider(db: &Path, format: OutputFormat) -> Result<()> {
    ensure_parent_dir(db)?;
    let url = format!("sqlite:{}?mode=rwc", db.display());
    let provider = RusqliteProvider::new(&url)
        .await
        .with_context(|| format!("xpo-provider: failed to open {url}"))?;
    let metrics = provider
        .get_system_metrics()
        .await
        .map_err(|e| anyhow::anyhow!("xpo-provider: metrics check failed: {e}"))?;
    let payload = serde_json::json!({
        "schema_version": 1,
        "provider": "rusqlite",
        "ok": true,
        "db": db.display().to_string(),
        "total_instances": metrics.total_instances,
        "running_instances": metrics.running_instances,
    });
    emit_output(&payload, format, || {
        format!(
            "rusqlite provider ok: {} (instances: {}, running: {})",
            db.display(),
            metrics.total_instances,
            metrics.running_instances
        )
    })
}

async fn handle_workflow(args: &WorkflowArgs) -> Result<()> {
    match &args.action {
        WorkflowAction::Survey {
            workflow,
            series_facts,
            paths,
            format,
        } => {
            let report = survey_workflow((*workflow).into(), paths, series_facts.as_deref())?;
            emit_output(&report, *format, || {
                let packages = report.packages.as_ref().map_or_else(String::new, |p| {
                    format!(
                        ", packages {} installed and {} missing in {}",
                        p.installed.len(),
                        p.missing.len(),
                        p.venv.as_deref().unwrap_or("no .venv")
                    )
                });
                format!(
                    "xpo survey {} — {} files, {} findings, {} questions, coverage {:?}{packages}",
                    report.workflow.as_str(),
                    report.files_scanned,
                    report.findings.len(),
                    report.open_questions.len(),
                    report.coverage
                )
            })
        }
        WorkflowAction::Start {
            workflow,
            series_facts,
            paths,
            db,
            format,
        } => {
            let state = start_run((*workflow).into(), paths, db, series_facts.as_deref()).await?;
            emit_output(&state, *format, || {
                format!(
                    "started {} run {} ({} findings, {} questions)",
                    state.workflow.as_str(),
                    state.run_id,
                    state.findings.len(),
                    state.open_questions.len()
                )
            })
        }
        WorkflowAction::Status { run_id, db, format } => {
            let state = load_run(run_id, db)?;
            emit_output(&state, *format, || {
                format!(
                    "run {} [{}] ({}): {} findings, {}/{} questions answered",
                    state.run_id,
                    state.status.as_str(),
                    state.workflow.as_str(),
                    state.findings.len(),
                    state.answers.len(),
                    state.open_questions.len() + state.answers.len()
                )
            })
        }
        WorkflowAction::Answer {
            run_id,
            question_id,
            reason,
            db,
            format,
        } => {
            let state = record_answer(run_id, question_id, reason, db)?;
            emit_output(&state, *format, || {
                format!(
                    "recorded answer for {question_id} on run {} ({} open questions left)",
                    state.run_id,
                    state.open_questions.len()
                )
            })
        }
        WorkflowAction::Finish {
            run_id,
            force,
            db,
            format,
        } => {
            let mode = if *force {
                FinishMode::Force
            } else {
                FinishMode::Strict
            };
            let state = finish_run(run_id, mode, db)?;
            emit_output(&state, *format, || {
                format!("finished run {} [{}]", state.run_id, state.status.as_str())
            })
        }
    }
}

fn handle_audit(args: &AuditArgs) -> Result<()> {
    let report = audit_project(&args.paths, &args.db)?;
    emit_output(&report, args.format, || {
        let mut lines = vec![format!(
            "xpo audit: xpd_check={} ({} findings), workflow_findings={}, open_runs={}, unanswered_questions={}",
            if report.xpd_check.ok { "ok" } else { "err" },
            report.xpd_check.findings_count,
            report.workflow_findings_total,
            report.ledger_debt.open_runs,
            report.ledger_debt.unanswered_questions
        )];
        lines.push(format!(
            "clean={} coverage={:?}",
            report.clean, report.coverage
        ));
        for wf in &report.workflows {
            if !wf.findings.is_empty() {
                lines.push(format!(
                    "  {}: {} findings ({} files)",
                    wf.workflow.as_str(),
                    wf.findings.len(),
                    wf.files_scanned
                ));
            }
        }
        lines.join("\n")
    })
}

fn handle_quest(args: &QuestArgs) -> Result<()> {
    let plan = plan_quest(&args.goal, &args.paths);
    emit_output(&plan, args.format, || {
        let mut lines = vec![format!("xpo quest: {}", plan.goal)];
        for step in &plan.steps {
            lines.push(format!(
                "  {}. [{}] {}\n     {}",
                step.order, step.tool, step.command, step.reason
            ));
        }
        lines.join("\n")
    })
}

fn handle_sidecar(args: &SidecarArgs) -> Result<()> {
    if let Some(path) = &args.out {
        write_sidecar_file(path).map(drop)
    } else {
        let mut out = anstream::stdout().lock();
        writeln!(out, "{}", build_sidecar_json()?)?;
        Ok(())
    }
}
