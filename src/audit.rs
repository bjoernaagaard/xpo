//! Unified multi-workflow project audit composing `xpd check --format json`,
//! all 6 `xpo` domain workflow surveys, and open SQLite ledger debt.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Result;
use serde::Serialize;
use serde_json::Value;

use crate::catalog::WorkflowKind;
use crate::cli::{AuditArgs, OutputFormat};
use crate::ledger::{DomainFinding, LedgerDebtSummary, inspect_debt, survey_workflow};

/// Result of shelling out to `xpd check --format json`.
#[derive(Debug, Clone, Serialize)]
pub struct XpdCheckSummary {
    pub binary: String,
    pub ok: bool,
    pub exit_code: Option<i32>,
    pub findings_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Per-workflow summary included in `AuditReport`.
#[derive(Debug, Clone, Serialize)]
pub struct WorkflowAuditEntry {
    pub workflow: WorkflowKind,
    pub files_scanned: usize,
    pub findings: Vec<DomainFinding>,
}

/// Top-level JSON rollup emitted by `xpo audit`.
#[derive(Debug, Clone, Serialize)]
pub struct AuditReport {
    pub schema_version: u32,
    pub paths: Vec<String>,
    pub xpd_check: XpdCheckSummary,
    pub workflows: Vec<WorkflowAuditEntry>,
    pub workflow_findings_total: usize,
    pub ledger_debt: LedgerDebtSummary,
}

/// Runs the cross-tool audit and returns the structured `AuditReport`.
pub fn audit_project(paths: &[PathBuf], db: &Path) -> Result<AuditReport> {
    let target_paths: Vec<PathBuf> = if paths.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        paths.to_vec()
    };

    let xpd_check = run_xpd_check(&target_paths);
    let mut workflows = Vec::with_capacity(WorkflowKind::ALL.len());
    let mut workflow_findings_total = 0usize;
    for &kind in WorkflowKind::ALL {
        let survey = survey_workflow(kind, &target_paths)?;
        workflow_findings_total += survey.findings.len();
        workflows.push(WorkflowAuditEntry {
            workflow: kind,
            files_scanned: survey.files_scanned,
            findings: survey.findings,
        });
    }
    let ledger_debt = inspect_debt(db)?;

    Ok(AuditReport {
        schema_version: 1,
        paths: target_paths
            .iter()
            .map(|p| p.display().to_string())
            .collect(),
        xpd_check,
        workflows,
        workflow_findings_total,
        ledger_debt,
    })
}

fn run_xpd_check(paths: &[PathBuf]) -> XpdCheckSummary {
    let bin = std::env::var("XPD_BIN").unwrap_or_else(|_| "xpd".to_string());
    let mut cmd = Command::new(&bin);
    cmd.arg("check");
    for p in paths {
        cmd.arg(p);
    }
    cmd.args(["--format", "json"]);
    match cmd.output() {
        Ok(output) => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let parsed: Option<Value> = serde_json::from_str(&stdout).ok();
            let findings_count = parsed.as_ref().map_or(0, count_xpd_findings);
            let ok = output.status.success() || parsed.is_some();
            XpdCheckSummary {
                binary: bin,
                ok,
                exit_code: output.status.code(),
                findings_count,
                error: if ok {
                    None
                } else {
                    Some(String::from_utf8_lossy(&output.stderr).trim().to_string())
                },
            }
        }
        Err(err) => XpdCheckSummary {
            binary: bin,
            ok: false,
            exit_code: None,
            findings_count: 0,
            error: Some(format!("failed to invoke xpd: {err}")),
        },
    }
}

fn count_xpd_findings(value: &Value) -> usize {
    if let Some(arr) = value.get("diagnostics").and_then(Value::as_array) {
        return arr.len();
    }
    if let Some(arr) = value.get("findings").and_then(Value::as_array) {
        return arr.len();
    }
    if let Some(n) = value.get("total").and_then(Value::as_u64) {
        return usize::try_from(n).unwrap_or(0);
    }
    0
}

/// Runs `xpo audit`.
pub fn run_audit(args: &AuditArgs) -> Result<()> {
    let report = audit_project(&args.paths, &args.db)?;
    let mut out = anstream::stdout().lock();
    match args.format {
        OutputFormat::Json => writeln!(out, "{}", serde_json::to_string_pretty(&report)?)?,
        OutputFormat::Text => {
            writeln!(
                out,
                "xpo audit: xpd_check={} ({} findings), workflow_findings={}, open_runs={}, unanswered_questions={}",
                if report.xpd_check.ok { "ok" } else { "err" },
                report.xpd_check.findings_count,
                report.workflow_findings_total,
                report.ledger_debt.open_runs,
                report.ledger_debt.unanswered_questions
            )?;
            for wf in &report.workflows {
                if !wf.findings.is_empty() {
                    writeln!(
                        out,
                        "  {}: {} findings ({} files)",
                        wf.workflow.as_str(),
                        wf.findings.len(),
                        wf.files_scanned
                    )?;
                }
            }
        }
    }
    Ok(())
}
