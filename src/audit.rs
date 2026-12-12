//! Unified multi-workflow project audit composing `xpd check --format json`,
//! all 6 `xpo` domain workflow surveys, and open SQLite ledger debt.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use crate::catalog::WorkflowKind;
use crate::domains::{Coverage, DomainFinding, parse_python_files, scan_parsed_files};
use crate::ledger::{LedgerDebtSummary, inspect_debt};

/// Result of shelling out to `xpd check --format json`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct XpdCheckSummary {
    pub(crate) binary: String,
    pub(crate) ok: bool,
    pub(crate) exit_code: Option<i32>,
    pub(crate) findings_count: usize,
    pub(crate) issues: Vec<Value>,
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
    pub(crate) clean: bool,
    pub(crate) coverage: Coverage,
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
    let (parsed_files, coverage) = parse_python_files(&target_paths);
    let mut workflows = Vec::with_capacity(WorkflowKind::ALL.len());
    let mut workflow_findings_total = 0usize;
    for &kind in WorkflowKind::ALL {
        let findings = scan_parsed_files(kind, &parsed_files);
        workflow_findings_total += findings.len();
        workflows.push(WorkflowAuditEntry {
            workflow: kind,
            files_scanned: parsed_files.len(),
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
        clean: coverage.complete()
            && xpd_check.ok
            && xpd_check.findings_count == 0
            && workflow_findings_total == 0
            && ledger_debt.open_runs == 0,
        coverage,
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
            let parsed = serde_json::from_slice::<Value>(&output.stdout);
            let issues = parsed
                .as_ref()
                .ok()
                .and_then(|v| v.get("issues"))
                .and_then(Value::as_array);
            let exit_code = output.status.code();
            let ok = issues.is_some_and(|items| {
                items.iter().all(Value::is_object)
                    && (exit_code == Some(0) || (exit_code == Some(1) && !items.is_empty()))
            });
            let error = (!ok).then(|| {
                format!(
                    "xpd {}: {}: {}",
                    output.status,
                    parsed.as_ref().err().map_or_else(
                        || "invalid issues envelope or status".to_owned(),
                        ToString::to_string
                    ),
                    String::from_utf8_lossy(&output.stderr).trim()
                )
            });
            XpdCheckSummary {
                binary: bin,
                ok,
                exit_code,
                findings_count: issues.map_or(0, Vec::len),
                issues: issues.cloned().unwrap_or_default(),
                error,
            }
        }
        Err(err) => XpdCheckSummary {
            binary: bin,
            ok: false,
            exit_code: None,
            findings_count: 0,
            issues: Vec::new(),
            error: Some(format!("xpo-audit: failed to invoke xpd: {err}")),
        },
    }
}
