//! Durable SQLite + Duroxide ledger lifecycle for `xpa` analysis workflows.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use duroxide::Client;
use duroxide::providers::Provider;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::catalog::{Catalog, WorkflowKind};
use crate::cli::{OutputFormat, WorkflowAction, WorkflowArgs};
use crate::domains::scan_workflow;
use crate::rusqlite_provider::RusqliteProvider;

/// One mechanical finding detected during a workflow survey.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DomainFinding {
    pub workflow: WorkflowKind,
    pub kind: String,
    pub severity: String,
    pub location: String,
    pub detail: String,
    pub fix: String,
}

/// One open checklist question tracked by a workflow run.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OpenQuestion {
    pub id: String,
    pub prompt: String,
}

/// Output of a read-only `xpa workflow survey`.
#[derive(Debug, Clone, Serialize)]
pub struct SurveyReport {
    pub schema_version: u32,
    pub workflow: WorkflowKind,
    pub files_scanned: usize,
    pub findings: Vec<DomainFinding>,
    pub open_questions: Vec<OpenQuestion>,
}

/// Full state of one durable ledger run persisted in SQLite alongside Duroxide.
#[derive(Debug, Clone, Serialize)]
pub struct RunState {
    pub schema_version: u32,
    pub run_id: String,
    pub duroxide_instance: String,
    pub workflow: WorkflowKind,
    pub status: String,
    pub paths: Vec<String>,
    pub findings: Vec<DomainFinding>,
    pub open_questions: Vec<OpenQuestion>,
    pub answers: BTreeMap<String, String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Summary of open ledger debt across a SQLite store (consumed by `xpa audit`).
#[derive(Debug, Clone, Serialize)]
pub struct LedgerDebtSummary {
    pub db: String,
    pub open_runs: usize,
    pub unanswered_questions: usize,
    pub open_run_ids: Vec<String>,
}

fn ensure_ledger_schema(db: &Path) -> Result<Connection> {
    if let Some(parent) = db.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("xpa-ledger: failed to create {}", parent.display()))?;
    }
    let conn = Connection::open(db)
        .with_context(|| format!("xpa-ledger: failed to open {}", db.display()))?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS xpa_runs (
            run_id TEXT PRIMARY KEY,
            workflow TEXT NOT NULL,
            status TEXT NOT NULL,
            paths_json TEXT NOT NULL,
            findings_json TEXT NOT NULL,
            questions_json TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL,
            updated_at_ms INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS xpa_answers (
            run_id TEXT NOT NULL,
            question_id TEXT NOT NULL,
            reason TEXT NOT NULL,
            answered_at_ms INTEGER NOT NULL,
            PRIMARY KEY (run_id, question_id)
        );",
    )
    .context("xpa-ledger: failed to initialize ledger tables")?;
    Ok(conn)
}

fn now_ms() -> i64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    i64::try_from(millis).unwrap_or(i64::MAX)
}

/// Surveys `paths` for `workflow` using catalog questions (and domain AST checks once registered).
pub fn survey_workflow(workflow: WorkflowKind, paths: &[PathBuf]) -> Result<SurveyReport> {
    let catalog = Catalog::load()?;
    let wf = catalog.workflow(workflow);
    let files = collect_python_files(paths);
    let findings = scan_workflow(workflow, &files);
    let open_questions = wf
        .questions
        .iter()
        .map(|q| OpenQuestion {
            id: q.id.clone(),
            prompt: q.prompt().to_string(),
        })
        .collect();
    Ok(SurveyReport {
        schema_version: 1,
        workflow,
        files_scanned: files.len(),
        findings,
        open_questions,
    })
}

/// Collects `.py` files from a mix of file and directory paths.
pub fn collect_python_files(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for path in paths {
        collect_py_recursive(path, &mut out);
    }
    out.sort();
    out.dedup();
    out
}

fn collect_py_recursive(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_file() {
        if path.extension().and_then(|e| e.to_str()) == Some("py") {
            out.push(path.to_path_buf());
        }
        return;
    }
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Some(name) = p.file_name().and_then(|n| n.to_str())
                && (name.starts_with('.')
                    || name == "target"
                    || name == "__pycache__"
                    || name == "node_modules")
            {
                continue;
            }
            collect_py_recursive(&p, out);
        }
    }
}

/// Reads open ledger debt from `db` without failing if the DB does not exist yet.
pub fn inspect_debt(db: &Path) -> Result<LedgerDebtSummary> {
    if !db.exists() {
        return Ok(LedgerDebtSummary {
            db: db.display().to_string(),
            open_runs: 0,
            unanswered_questions: 0,
            open_run_ids: Vec::new(),
        });
    }
    let conn = ensure_ledger_schema(db)?;
    let mut stmt = conn.prepare(
        "SELECT run_id, questions_json FROM xpa_runs WHERE status = 'open' ORDER BY created_at_ms ASC",
    )?;
    let mut open_run_ids = Vec::new();
    let mut unanswered = 0usize;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (run_id, questions_json) = row?;
        let questions: Vec<OpenQuestion> =
            serde_json::from_str(&questions_json).unwrap_or_default();
        let answered_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM xpa_answers WHERE run_id = ?1",
            params![&run_id],
            |r| r.get(0),
        )?;
        let answered_usize = usize::try_from(answered_count).unwrap_or(0);
        unanswered += questions.len().saturating_sub(answered_usize);
        open_run_ids.push(run_id);
    }
    Ok(LedgerDebtSummary {
        db: db.display().to_string(),
        open_runs: open_run_ids.len(),
        unanswered_questions: unanswered,
        open_run_ids,
    })
}

/// Runs `xpa workflow <action>`.
pub async fn run_workflow(args: &WorkflowArgs) -> Result<()> {
    match &args.action {
        WorkflowAction::Survey {
            workflow,
            paths,
            format,
        } => {
            let report = survey_workflow(*workflow, paths)?;
            emit_json_or_text(&report, *format, || {
                format!(
                    "xpa survey {} — {} files, {} findings, {} questions",
                    report.workflow.as_str(),
                    report.files_scanned,
                    report.findings.len(),
                    report.open_questions.len()
                )
            })
        }
        WorkflowAction::Start {
            workflow,
            paths,
            db,
            format,
        } => {
            let state = start_run(*workflow, paths, db).await?;
            emit_json_or_text(&state, *format, || {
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
            emit_json_or_text(&state, *format, || {
                format!(
                    "run {} [{}] ({}): {} findings, {}/{} questions answered",
                    state.run_id,
                    state.status,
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
            emit_json_or_text(&state, *format, || {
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
            let state = finish_run(run_id, *force, db)?;
            emit_json_or_text(&state, *format, || {
                format!("finished run {} [{}]", state.run_id, state.status)
            })
        }
    }
}

async fn start_run(workflow: WorkflowKind, paths: &[PathBuf], db: &Path) -> Result<RunState> {
    if let Some(parent) = db.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let url = format!("sqlite:{}?mode=rwc", db.display());
    let provider: Arc<dyn Provider> = Arc::new(RusqliteProvider::new(&url).await?);
    let run_id = format!("{}::{}", workflow.as_str(), Uuid::new_v4().simple());
    let client = Client::new(Arc::clone(&provider));
    let survey = survey_workflow(workflow, paths)?;
    let input = serde_json::json!({
        "workflow": workflow.as_str(),
        "paths": paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
    });
    client
        .start_orchestration(&run_id, "xpa::ledger", input.to_string())
        .await
        .map_err(|e| anyhow::anyhow!("xpa-ledger: failed to start duroxide instance: {e}"))?;

    let conn = ensure_ledger_schema(db)?;
    let now = now_ms();
    let path_strings: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
    conn.execute(
        "INSERT INTO xpa_runs (run_id, workflow, status, paths_json, findings_json, questions_json, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, 'open', ?3, ?4, ?5, ?6, ?6)",
        params![
            &run_id,
            workflow.as_str(),
            serde_json::to_string(&path_strings)?,
            serde_json::to_string(&survey.findings)?,
            serde_json::to_string(&survey.open_questions)?,
            now
        ],
    )?;

    load_run(&run_id, db)
}

fn load_run(run_id: &str, db: &Path) -> Result<RunState> {
    let conn = ensure_ledger_schema(db)?;
    let (workflow_str, status, paths_json, findings_json, questions_json, created_at_ms, updated_at_ms): (
        String,
        String,
        String,
        String,
        String,
        i64,
        i64,
    ) = conn
        .query_row(
            "SELECT workflow, status, paths_json, findings_json, questions_json, created_at_ms, updated_at_ms
             FROM xpa_runs WHERE run_id = ?1",
            params![run_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .with_context(|| format!("xpa-ledger: unknown run '{run_id}' in {}", db.display()))?;

    let workflow = parse_workflow(&workflow_str)?;
    let paths: Vec<String> = serde_json::from_str(&paths_json)?;
    let findings: Vec<DomainFinding> = serde_json::from_str(&findings_json)?;
    let all_questions: Vec<OpenQuestion> = serde_json::from_str(&questions_json)?;

    let mut answers = BTreeMap::new();
    let mut stmt = conn.prepare(
        "SELECT question_id, reason FROM xpa_answers WHERE run_id = ?1 ORDER BY question_id ASC",
    )?;
    let rows = stmt.query_map(params![run_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (qid, reason) = row?;
        answers.insert(qid, reason);
    }

    let open_questions = all_questions
        .into_iter()
        .filter(|q| !answers.contains_key(&q.id))
        .collect();

    Ok(RunState {
        schema_version: 1,
        run_id: run_id.to_string(),
        duroxide_instance: run_id.to_string(),
        workflow,
        status,
        paths,
        findings,
        open_questions,
        answers,
        created_at_ms,
        updated_at_ms,
    })
}

fn record_answer(run_id: &str, question_id: &str, reason: &str, db: &Path) -> Result<RunState> {
    if reason.trim().is_empty() {
        bail!("xpa-ledger: answer reason must not be empty");
    }
    let _ = load_run(run_id, db)?;
    let conn = ensure_ledger_schema(db)?;
    let now = now_ms();
    conn.execute(
        "INSERT INTO xpa_answers (run_id, question_id, reason, answered_at_ms)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(run_id, question_id) DO UPDATE SET reason = excluded.reason, answered_at_ms = excluded.answered_at_ms",
        params![run_id, question_id, reason.trim(), now],
    )?;
    conn.execute(
        "UPDATE xpa_runs SET updated_at_ms = ?1 WHERE run_id = ?2",
        params![now, run_id],
    )?;
    load_run(run_id, db)
}

fn finish_run(run_id: &str, force: bool, db: &Path) -> Result<RunState> {
    let state = load_run(run_id, db)?;
    if !force && (!state.findings.is_empty() || !state.open_questions.is_empty()) {
        bail!(
            "xpa-ledger: cannot finish run '{run_id}' with {} findings and {} unanswered questions (pass --force to override)",
            state.findings.len(),
            state.open_questions.len()
        );
    }
    let conn = ensure_ledger_schema(db)?;
    let now = now_ms();
    conn.execute(
        "UPDATE xpa_runs SET status = 'finished', updated_at_ms = ?1 WHERE run_id = ?2",
        params![now, run_id],
    )?;
    load_run(run_id, db)
}

fn parse_workflow(slug: &str) -> Result<WorkflowKind> {
    WorkflowKind::ALL
        .iter()
        .copied()
        .find(|w| w.as_str() == slug)
        .ok_or_else(|| anyhow::anyhow!("xpa-ledger: unknown workflow '{slug}'"))
}

fn emit_json_or_text<T: Serialize>(
    value: &T,
    format: OutputFormat,
    text_fn: impl FnOnce() -> String,
) -> Result<()> {
    let mut out = anstream::stdout().lock();
    match format {
        OutputFormat::Json => writeln!(out, "{}", serde_json::to_string_pretty(value)?)?,
        OutputFormat::Text => writeln!(out, "{}", text_fn())?,
    }
    Ok(())
}
