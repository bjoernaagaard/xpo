//! Unified multi-workflow project audit composing `xpd check --format json`,
//! all 6 `xpo` domain workflow surveys, and open SQLite ledger debt.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use crate::catalog::WorkflowKind;
use crate::domains::{DomainFinding, collect_python_files, parse_python_files, scan_parsed_files};
use crate::ledger::{LedgerDebtSummary, inspect_debt};

/// Result of shelling out to `xpd check --format json`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct XpdCheckSummary {
    pub(crate) binary: String,
    pub(crate) ok: bool,
    pub(crate) exit_code: Option<i32>,
    pub(crate) findings_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

/// Per-workflow summary included in `AuditReport`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct WorkflowAuditEntry {
    pub(crate) workflow: WorkflowKind,
    pub(crate) files_scanned: usize,
    pub(crate) findings: Vec<DomainFinding>,
}

/// Top-level JSON rollup emitted by `xpo audit`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct AuditReport {
    pub(crate) schema_version: u32,
    pub(crate) paths: Vec<String>,
    pub(crate) xpd_check: XpdCheckSummary,
    pub(crate) workflows: Vec<WorkflowAuditEntry>,
    pub(crate) workflow_findings_total: usize,
    pub(crate) ledger_debt: LedgerDebtSummary,
}

/// Runs the cross-tool audit, walking and parsing Python files once across all 6 workflows.
pub(crate) fn audit_project(paths: &[PathBuf], db: &Path) -> Result<AuditReport> {
    let target_paths: Vec<PathBuf> = if paths.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        paths.to_vec()
    };

    let xpd_check = run_xpd_check(&target_paths);
    let files = collect_python_files(&target_paths);
    let parsed_files = parse_python_files(&files);
    let mut workflows = Vec::with_capacity(WorkflowKind::ALL.len());
    let mut workflow_findings_total = 0usize;
    for &kind in WorkflowKind::ALL {
        let findings = scan_parsed_files(kind, &parsed_files);
        workflow_findings_total += findings.len();
        workflows.push(WorkflowAuditEntry {
            workflow: kind,
            files_scanned: files.len(),
            findings,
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
            let stderr_text = String::from_utf8_lossy(&output.stderr).trim().to_string();
            XpdCheckSummary {
                binary: bin,
                ok,
                exit_code: output.status.code(),
                findings_count,
                error: if ok || stderr_text.is_empty() {
                    None
                } else {
                    Some(stderr_text)
                },
            }
        }
        Err(err) => XpdCheckSummary {
            binary: bin,
            ok: false,
            exit_code: None,
            findings_count: 0,
            error: Some(format!("xpo-audit: failed to invoke xpd: {err}")),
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
