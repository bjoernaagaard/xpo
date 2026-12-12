//! Unified multi-workflow project audit composing `uvx xpd@latest check --format json`,
//! all 6 `xpo` domain workflow surveys, and open SQLite ledger debt.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::catalog::WorkflowKind;
use crate::domains::{Coverage, DomainFinding, parse_python_files, scan_parsed_files};
use crate::ledger::{LedgerDebtSummary, inspect_debt};

/// Result of shelling out to `uvx xpd@latest check --format json` or `$XPD_BIN check`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct XpdCheckSummary {
    /// Program launched: `uvx`, or the single executable path given in `XPD_BIN`.
    pub(crate) binary: String,
    /// Separate arguments placed before `check`: `["xpd@latest"]` for `uvx`, empty for `XPD_BIN`.
    pub(crate) binary_args: Vec<String>,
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
    pub(crate) next: Option<Value>,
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

    let next = continuation(
        &target_paths,
        &coverage,
        &xpd_check,
        &workflows,
        &ledger_debt,
    );
    Ok(AuditReport {
        schema_version: 1,
        paths: target_paths
            .iter()
            .map(|p| p.display().to_string())
            .collect(),
        clean: next.is_none(),
        next,
        coverage,
        xpd_check,
        workflows,
        workflow_findings_total,
        ledger_debt,
    })
}

/// Published scanner launched when `XPD_BIN` is unset, as separate `uvx` arguments.
const XPD_LATEST: &str = "xpd@latest";

fn failed_check(binary: String, binary_args: Vec<String>, error: String) -> XpdCheckSummary {
    XpdCheckSummary {
        binary,
        binary_args,
        ok: false,
        exit_code: None,
        findings_count: 0,
        issues: Vec::new(),
        error: Some(error),
    }
}

/// Launches `uvx xpd@latest check`, or the one executable path in `XPD_BIN` for a deliberate
/// checkout build. A bare name or empty `XPD_BIN` fails rather than being looked up on `PATH`.
fn run_xpd_check(paths: &[PathBuf]) -> XpdCheckSummary {
    let override_bin = std::env::var_os("XPD_BIN").map(PathBuf::from);
    let overridden = override_bin.is_some();
    let (program, binary_args) = match override_bin {
        None => (PathBuf::from("uvx"), vec![XPD_LATEST.to_owned()]),
        Some(path) if path.parent().is_some_and(|dir| !dir.as_os_str().is_empty()) => {
            (path, Vec::new())
        }
        Some(path) => {
            let shown = path.display().to_string();
            let error = format!(
                "xpo-audit: XPD_BIN={shown:?} is not the path of one xpd executable, such as ./target/release/xpd; unset XPD_BIN to launch uvx {XPD_LATEST}"
            );
            return failed_check(shown, Vec::new(), error);
        }
    };
    let bin = program.display().to_string();
    let launch = std::iter::once(bin.as_str())
        .chain(binary_args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ");
    let mut cmd = Command::new(&program);
    cmd.args(&binary_args).arg("check");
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
                    "{launch} {}: {}: {}",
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
                binary_args,
                ok,
                exit_code,
                findings_count: issues.map_or(0, Vec::len),
                issues: issues.cloned().unwrap_or_default(),
                error,
            }
        }
        Err(err) => {
            let hint = if overridden {
                "check the XPD_BIN executable path"
            } else {
                "install uv so uvx is on PATH, or set XPD_BIN to the path of an xpd executable"
            };
            failed_check(
                bin,
                binary_args,
                format!("xpo-audit: failed to invoke {launch}: {err}; {hint}"),
            )
        }
    }
}

fn continuation(
    paths: &[PathBuf],
    coverage: &Coverage,
    scan: &XpdCheckSummary,
    workflows: &[WorkflowAuditEntry],
    debt: &LedgerDebtSummary,
) -> Option<Value> {
    let db = &debt.db;
    if !coverage.complete() || !scan.ok {
        return Some(
            json!({"server":"xpo","tool":"audit_project","arguments":{"paths":paths,"db":db},"reason":"Restore readable Python inputs and a working xpd scanner before retrying."}),
        );
    }
    if scan.findings_count > 0 {
        return Some(
            json!({"server":"xpd","tool":"check","arguments":{"paths":paths},"reason":"Review static diagnostics."}),
        );
    }
    if let Some(entry) = workflows
        .iter()
        .filter(|w| !w.findings.is_empty())
        .max_by_key(|w| {
            w.findings
                .iter()
                .any(|f| f.severity == crate::domains::FindingSeverity::Blocking)
        })
    {
        return Some(
            json!({"server":"xpo","tool":"workflow_survey","arguments":{"workflow":entry.workflow,"paths":paths},"reason":"Review workflow findings before starting or finishing a run."}),
        );
    }
    let run = debt.first_run.as_ref()?;
    let mut args = json!({"run_id":run.run_id,"db":db});
    let tool = if !run.findings.is_empty() {
        "workflow_status"
    } else if let Some(question) = run.open_questions.first() {
        args["question_id"] = json!(question.id);
        "workflow_answer"
    } else {
        "workflow_finish"
    };
    Some(json!({"server":"xpo","tool":tool,"arguments":args}))
}
