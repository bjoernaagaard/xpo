//! Durable SQLite + Duroxide ledger lifecycle for `xpo` analysis workflows.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use duroxide::Client;
use duroxide::providers::Provider;
use rusqlite::{Connection, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::catalog::{Catalog, WorkflowKind, ensure_parent_dir, require_non_empty_reason};
use crate::domains::{
    Coverage, DomainFinding, parse_python_files, scan_parsed_files, xpd_data_prep_findings,
    xpd_launcher,
};
use crate::packages::{WorkflowPackages, inventory, project_dir};
use crate::rusqlite_provider::RusqliteProvider;
use crate::xpd;

/// Lifecycle status of a persisted workflow ledger run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum RunStatus {
    Open,
    Finished,
}

impl RunStatus {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Finished => "finished",
        }
    }
}

impl FromStr for RunStatus {
    type Err = anyhow::Error;

    fn from_str(raw: &str) -> Result<Self> {
        match raw {
            "open" => Ok(Self::Open),
            "finished" => Ok(Self::Finished),
            other => bail!("xpo-ledger: unknown run status '{other}'"),
        }
    }
}

/// One open checklist question tracked by a workflow run.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub(crate) struct OpenQuestion {
    pub(crate) id: String,
    pub(crate) prompt: String,
    #[serde(default)]
    pub(crate) requires_na: bool,
}

/// Output of a read-only `xpo workflow survey`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct SurveyReport {
    pub(crate) schema_version: u32,
    pub(crate) workflow: WorkflowKind,
    pub(crate) files_scanned: usize,
    pub(crate) coverage: Coverage,
    pub(crate) findings: Vec<DomainFinding>,
    pub(crate) open_questions: Vec<OpenQuestion>,
    /// Recommended packages of the workflow catalog, installed or missing in the project `.venv`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) packages: Option<WorkflowPackages>,
    /// What the data-prep survey read from the code: the step pipelines from `xpd map`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) read: Option<SurveyRead>,
}

/// What a data-prep survey read from the code.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct SurveyRead {
    pub(crate) graph: ReadGraph,
}

/// The dataflow graph of the surveyed files.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct ReadGraph {
    /// `pipelines` of `xpd map --format json`, verbatim: each step pipeline with
    /// `name`, `file`, `line`, `steps[{name, kind, line, reads, columns, computed}]`,
    /// `links[{from, to, columns}]`, `source` (the columns read from the source frame, for
    /// `columns=`), `source_complete` and `free`.
    pub(crate) pipelines: Vec<serde_json::Value>,
}

/// Full state of one durable ledger run persisted in SQLite alongside Duroxide.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct RunState {
    pub(crate) schema_version: u32,
    pub(crate) run_id: String,
    pub(crate) duroxide_instance: String,
    pub(crate) workflow: WorkflowKind,
    pub(crate) status: RunStatus,
    pub(crate) paths: Vec<String>,
    pub(crate) findings: Vec<DomainFinding>,
    pub(crate) open_questions: Vec<OpenQuestion>,
    pub(crate) answers: BTreeMap<String, String>,
    pub(crate) created_at_ms: i64,
    pub(crate) updated_at_ms: i64,
    /// Packages inventory measured when the run started; only `start` returns it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) packages: Option<WorkflowPackages>,
    /// Data-prep step pipelines read when the run started; only `start` returns it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) read: Option<SurveyRead>,
}

/// Compact summary of one persisted ledger run.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct RunSummary {
    pub(crate) run_id: String,
    pub(crate) workflow: WorkflowKind,
    pub(crate) status: RunStatus,
    pub(crate) findings_count: usize,
    pub(crate) open_questions_count: usize,
    pub(crate) answered_count: usize,
    pub(crate) created_at_ms: i64,
    pub(crate) updated_at_ms: i64,
}

/// Summary of open ledger debt across a SQLite store (consumed by `xpo audit`).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct LedgerDebtSummary {
    pub(crate) db: String,
    pub(crate) open_runs: usize,
    pub(crate) unanswered_questions: usize,
    pub(crate) open_run_ids: Vec<String>,
    #[serde(skip)]
    pub(crate) first_run: Option<RunState>,
}

fn ensure_ledger_schema(db: &Path) -> Result<Connection> {
    ensure_parent_dir(db)?;
    let conn = Connection::open(db)
        .with_context(|| format!("xpo-ledger: failed to open {}", db.display()))?;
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
    .context("xpo-ledger: failed to initialize ledger tables")?;
    Ok(conn)
}

fn now_ms() -> i64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    i64::try_from(millis).unwrap_or(i64::MAX)
}

#[derive(Deserialize)]
struct PanelFacts {
    series: Vec<SeriesFacts>,
    #[serde(default)]
    varying_columns: Vec<String>,
}

#[derive(Deserialize)]
struct SeriesFacts {
    unique_id: String,
    #[serde(default)]
    unsupported_periods: Vec<f64>,
}

fn apply_panel(questions: &mut Vec<OpenQuestion>, path: &Path) -> Result<()> {
    let facts: PanelFacts = serde_json::from_slice(&std::fs::read(path)?)?;
    if facts.series.is_empty() {
        bail!("series facts contain no entities");
    }
    if !facts.varying_columns.is_empty()
        && let Some(q) = questions.iter_mut().find(|q| q.id == "exogenous-future")
    {
        write!(
            q.prompt,
            " Check future values for varying columns {}. Supply X_df for retained MLForecast drivers or explain their exclusion.",
            facts.varying_columns.join(", ")
        )?;
    }
    let mut ids = std::collections::BTreeSet::new();
    for series in facts.series {
        if series.unique_id.is_empty() || !ids.insert(series.unique_id.clone()) {
            bail!("missing or duplicate series ID");
        }
        if !series.unsupported_periods.is_empty() {
            questions.push(OpenQuestion {
                id: format!("{}/length-and-history", series.unique_id),
                prompt: format!(
                    "{} lacks two cycles for periods {:?}. Answer na for these periods.",
                    series.unique_id, series.unsupported_periods
                ),
                requires_na: true,
            });
        }
    }
    Ok(())
}

/// Surveys `paths` for `workflow` using catalog questions and `ast-grep` domain checks.
pub(crate) fn survey_workflow(
    workflow: WorkflowKind,
    paths: &[PathBuf],
    series_facts: Option<&Path>,
) -> Result<SurveyReport> {
    let catalog = Catalog::load()?;
    let wf = catalog.workflow(workflow);
    let (files, mut coverage) = parse_python_files(paths);
    let mut findings = scan_parsed_files(workflow, &files);
    let project = project_dir(paths);
    let mut read = None;
    if workflow == WorkflowKind::DataPrep && !files.is_empty() {
        match xpd_launcher() {
            Err(err) => coverage.skipped.push(format!("xpd: {err:#}")),
            Ok(launcher) => {
                match xpd_data_prep_findings(&launcher, paths, &project) {
                    Ok(found) => findings.extend(found),
                    Err(err) => coverage.skipped.push(format!("xpd check: {err:#}")),
                }
                match xpd::pipelines(&launcher, paths) {
                    Ok(pipelines) => {
                        read = Some(SurveyRead {
                            graph: ReadGraph { pipelines },
                        });
                    }
                    Err(err) => coverage.skipped.push(format!("xpd map: {err:#}")),
                }
            }
        }
    }
    let mut open_questions = wf
        .questions
        .iter()
        .map(|q| OpenQuestion {
            id: q.id.clone(),
            prompt: q.prompt().to_string(),
            requires_na: false,
        })
        .collect();
    if let Some(path) = series_facts {
        if !matches!(workflow, WorkflowKind::TimeSeries) {
            bail!("series facts require time-series");
        }
        apply_panel(&mut open_questions, path)?;
    }
    Ok(SurveyReport {
        schema_version: 1,
        workflow,
        files_scanned: files.len(),
        coverage,
        findings,
        open_questions,
        packages: inventory(&wf.packages, &project),
        read,
    })
}

/// Reads open ledger debt from `db` without failing if the DB does not exist yet.
pub(crate) fn inspect_debt(db: &Path) -> Result<LedgerDebtSummary> {
    if !db.exists() {
        return Ok(LedgerDebtSummary {
            db: db.display().to_string(),
            open_runs: 0,
            unanswered_questions: 0,
            open_run_ids: Vec::new(),
            first_run: None,
        });
    }
    let conn = Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = conn
        .prepare("SELECT run_id FROM xpa_runs WHERE status='open' ORDER BY created_at_ms,run_id")?;
    let open_run_ids = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut first_run = None;
    let mut unanswered = 0;
    for id in &open_run_ids {
        let run = load_run_with_conn(&conn, id, db)?;
        unanswered += run.open_questions.len();
        if first_run.is_none() {
            first_run = Some(run);
        }
    }
    Ok(LedgerDebtSummary {
        db: db.display().to_string(),
        open_runs: open_run_ids.len(),
        unanswered_questions: unanswered,
        open_run_ids,
        first_run,
    })
}

/// Starts a durable Duroxide-backed workflow ledger run in `db`.
pub(crate) async fn start_run(
    workflow: WorkflowKind,
    paths: &[PathBuf],
    db: &Path,
    series_facts: Option<&Path>,
) -> Result<RunState> {
    // The survey launches xpd and uv, so keep it off the async workers.
    let survey = {
        let paths = paths.to_vec();
        let facts = series_facts.map(Path::to_path_buf);
        tokio::task::spawn_blocking(move || survey_workflow(workflow, &paths, facts.as_deref()))
            .await??
    };
    if !survey.coverage.complete() {
        bail!("incomplete Python coverage: {:?}", survey.coverage);
    }
    ensure_parent_dir(db)?;
    let url = format!("sqlite:{}?mode=rwc", db.display());
    let provider: Arc<dyn Provider> = Arc::new(RusqliteProvider::new(&url).await?);
    let run_id = format!("{}::{}", workflow.as_str(), Uuid::new_v4().simple());
    let client = Client::new(Arc::clone(&provider));

    let input = serde_json::json!({
        "workflow": workflow.as_str(),
        "paths": paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
    });
    client
        .start_orchestration(&run_id, "xpo::ledger", input.to_string())
        .await
        .map_err(|e| anyhow::anyhow!("xpo-ledger: failed to start duroxide instance: {e}"))?;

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

    let mut state = load_run_with_conn(&conn, &run_id, db)?;
    state.packages = survey.packages;
    state.read = survey.read;
    Ok(state)
}

/// Loads one persisted ledger run from `db`.
pub(crate) fn load_run(run_id: &str, db: &Path) -> Result<RunState> {
    let conn = ensure_ledger_schema(db)?;
    load_run_with_conn(&conn, run_id, db)
}

/// Lists persisted ledger runs from `db` without failing if `db` does not exist yet.
pub(crate) fn list_runs(db: &Path, status_filter: Option<RunStatus>) -> Result<Vec<RunSummary>> {
    if !db.exists() {
        return Ok(Vec::new());
    }
    let conn = ensure_ledger_schema(db)?;
    let mut stmt = conn.prepare(
        "SELECT run_id, workflow, status, findings_json, questions_json, created_at_ms, updated_at_ms
         FROM xpa_runs ORDER BY updated_at_ms DESC, created_at_ms DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, i64>(6)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (run_id, wf_str, st_str, findings_json, questions_json, created_at_ms, updated_at_ms) =
            row?;
        let status = RunStatus::from_str(&st_str)?;
        if status_filter.is_some_and(|want| want != status) {
            continue;
        }
        let workflow = WorkflowKind::from_str(&wf_str)?;
        let findings: Vec<DomainFinding> = serde_json::from_str(&findings_json)?;
        let questions: Vec<OpenQuestion> = serde_json::from_str(&questions_json)?;
        let answered_i64: i64 = conn.query_row(
            "SELECT COUNT(*) FROM xpa_answers WHERE run_id = ?1",
            params![&run_id],
            |r| r.get(0),
        )?;
        let answered_count = usize::try_from(answered_i64).unwrap_or(0);
        out.push(RunSummary {
            run_id,
            workflow,
            status,
            findings_count: findings.len(),
            open_questions_count: questions.len().saturating_sub(answered_count),
            answered_count,
            created_at_ms,
            updated_at_ms,
        });
    }
    Ok(out)
}

fn load_run_with_conn(conn: &Connection, run_id: &str, db: &Path) -> Result<RunState> {
    let (workflow_str, status_str, paths_json, findings_json, questions_json, created_at_ms, updated_at_ms): (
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
        .with_context(|| format!("xpo-ledger: unknown run '{run_id}' in {}", db.display()))?;

    let workflow = WorkflowKind::from_str(&workflow_str)?;
    let status = RunStatus::from_str(&status_str)?;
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
        packages: None,
        read: None,
    })
}

/// Records an answer for `question_id` on an existing run in a single SQLite connection.
pub(crate) fn record_answer(
    run_id: &str,
    question_id: &str,
    reason: &str,
    db: &Path,
) -> Result<RunState> {
    let trimmed = require_non_empty_reason(reason)?;
    let conn = ensure_ledger_schema(db)?;
    let raw: String = conn.query_row(
        "SELECT questions_json FROM xpa_runs WHERE run_id=?1",
        [run_id],
        |row| row.get(0),
    )?;
    let questions: Vec<OpenQuestion> = serde_json::from_str(&raw)?;
    let question = questions
        .iter()
        .find(|q| q.id == question_id)
        .context("unknown question ID")?;
    if question.requires_na && !trimmed.eq_ignore_ascii_case("na") {
        bail!("{question_id} requires na");
    }
    let now = now_ms();
    conn.execute(
        "INSERT INTO xpa_answers (run_id, question_id, reason, answered_at_ms)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(run_id, question_id) DO UPDATE SET reason = excluded.reason, answered_at_ms = excluded.answered_at_ms",
        params![run_id, question_id, trimmed, now],
    )?;
    conn.execute(
        "UPDATE xpa_runs SET updated_at_ms = ?1 WHERE run_id = ?2",
        params![now, run_id],
    )?;
    load_run_with_conn(&conn, run_id, db)
}

/// Mode controlling whether finishing a run allows open findings or unanswered questions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FinishMode {
    Strict,
    Force,
}

/// Marks `run_id` finished in a single SQLite connection.
pub(crate) fn finish_run(run_id: &str, mode: FinishMode, db: &Path) -> Result<RunState> {
    let conn = ensure_ledger_schema(db)?;
    let state = load_run_with_conn(&conn, run_id, db)?;
    if mode == FinishMode::Strict
        && let Some(q) = state.open_questions.iter().find(|q| q.requires_na)
    {
        bail!("{} requires na", q.id);
    }
    if mode == FinishMode::Strict
        && (!state.findings.is_empty() || !state.open_questions.is_empty())
    {
        bail!(
            "xpo-ledger: cannot finish run '{run_id}' with {} findings and {} unanswered questions (pass --force to override)",
            state.findings.len(),
            state.open_questions.len()
        );
    }
    let now = now_ms();
    conn.execute(
        "UPDATE xpa_runs SET status = 'finished', updated_at_ms = ?1 WHERE run_id = ?2",
        params![now, run_id],
    )?;
    load_run_with_conn(&conn, run_id, db)
}
