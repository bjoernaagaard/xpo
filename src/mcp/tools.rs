//! Typed MCP tools for `xpo`: read-only analysis, durable Duroxide ledger lifecycle,
//! SEP-2663 async task execution, and SEP-2322 elicitation.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use anyhow::{Context as _, Result};
use duroxide::providers::ProviderAdmin as _;
use rmcp::ErrorData as McpError;
use rmcp::RoleServer;
use rmcp::handler::server::tool::schema_for_input;
use rmcp::model::{
    CacheScope, CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock,
    CreateTaskResult, ElicitRequest, ElicitRequestParams, ElicitResult, ElicitationAction,
    ElicitationSchema, InputRequest, InputRequiredResult, InputResponses, JsonObject,
    ListToolsResult, Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::task_manager::{TaskExit, TaskManager, TaskOptions};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::audit::{AuditReport, audit_project};
use crate::catalog::{Catalog, Playbook, WorkflowCatalog, WorkflowKind, ensure_parent_dir};
use crate::ledger::{
    FinishMode, RunState, RunStatus, RunSummary, SurveyReport, finish_run, list_runs, load_run,
    record_answer, start_run, survey_workflow,
};
use crate::mcp::root::{ProjectPolicy, ProjectRoot, RootResolution, uses_mrtr};
use crate::quest::{QuestPlan, plan_quest};
use crate::rusqlite_provider::RusqliteProvider;
use crate::sidecar::write_sidecar_file;

const DEFAULT_DB: &str = ".xpo/ledger.sqlite";
const DEFAULT_SIDECAR: &str = ".xpd/indexes/xpo.json";
const ANSWER_ELICIT_KEY: &str = "workflow_answer_reason";

#[derive(Debug, Deserialize, JsonSchema)]
struct WorkflowSurveyInput {
    /// Domain workflow slug (`data-prep`, `time-series`, `feature-engineering`, `modeling`, `math-opt`, `dspy`).
    workflow: WorkflowKind,
    /// Optional project-local JSON output of `py/series_facts.py`.
    #[serde(default)]
    series_facts: Option<String>,
    /// Python files or directories inside the project root (defaults to `.`).
    #[serde(default)]
    paths: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct AuditProjectInput {
    /// Files or directories inside the project root (defaults to `.`).
    #[serde(default)]
    paths: Vec<String>,
    /// SQLite ledger database path inside the project root (default `.xpo/ledger.sqlite`).
    #[serde(default)]
    db: Option<String>,
    /// When true and client supports SEP-2663 tasks, execute asynchronously and return a task handle.
    #[serde(default)]
    background: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct QuestPlanInput {
    /// Plain-language analysis objective to route across `xpd`, `xpo`, and `xpv`.
    goal: String,
    /// Optional paths referenced in emitted commands.
    #[serde(default)]
    paths: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct WorkflowCatalogInput {
    /// Optional single workflow slug to inspect in detail.
    #[serde(default)]
    workflow: Option<WorkflowKind>,
    /// Optional playbook slug to read with its full Markdown body.
    #[serde(default)]
    playbook: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct PlaybookDocument {
    slug: String,
    title: String,
    summary: String,
    markdown: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct WorkflowCatalogOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    workflow: Option<WorkflowCatalog>,
    #[serde(skip_serializing_if = "Option::is_none")]
    playbook: Option<PlaybookDocument>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workflows: Option<Vec<WorkflowCatalog>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    playbooks: Option<Vec<Playbook>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct WorkflowStartInput {
    /// Domain workflow slug to initialize in the durable Duroxide ledger.
    workflow: WorkflowKind,
    /// Optional project-local JSON output of `py/series_facts.py`.
    #[serde(default)]
    series_facts: Option<String>,
    /// Python files or directories inside the project root (defaults to `.`).
    #[serde(default)]
    paths: Vec<String>,
    /// SQLite ledger database path inside the project root (default `.xpo/ledger.sqlite`).
    #[serde(default)]
    db: Option<String>,
    /// When true and client supports SEP-2663 tasks, execute asynchronously and return a task handle.
    #[serde(default)]
    background: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct WorkflowStatusInput {
    /// Specific run id to inspect; omit to list persisted runs from the ledger.
    #[serde(default)]
    run_id: Option<String>,
    /// Optional status filter (`open` or `finished`) when listing runs.
    #[serde(default)]
    status: Option<RunStatus>,
    /// SQLite ledger database path inside the project root (default `.xpo/ledger.sqlite`).
    #[serde(default)]
    db: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct WorkflowStatusOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    run: Option<RunState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    runs: Option<Vec<RunSummary>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct WorkflowAnswerInput {
    /// Target ledger run id returned by `workflow_start`.
    run_id: String,
    /// Checklist question id from `open_questions`.
    question_id: String,
    /// Evidence-backed explanation; if omitted on an elicitation-capable client, prompts the user interactively.
    #[serde(default)]
    reason: Option<String>,
    /// SQLite ledger database path inside the project root (default `.xpo/ledger.sqlite`).
    #[serde(default)]
    db: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct WorkflowFinishInput {
    /// Target ledger run id to close.
    run_id: String,
    /// Allow closing even when blocking findings or unanswered questions remain.
    #[serde(default)]
    force: bool,
    /// SQLite ledger database path inside the project root (default `.xpo/ledger.sqlite`).
    #[serde(default)]
    db: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ProviderCheckInput {
    /// SQLite database path inside the project root (default `.xpo/ledger.sqlite`).
    #[serde(default)]
    db: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct ProviderCheckOutput {
    schema_version: u32,
    provider: String,
    ok: bool,
    db: String,
    total_instances: u64,
    running_instances: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SidecarInput {
    /// Output path inside the project root (default `.xpd/indexes/xpo.json`, which xpd `find` auto-discovers).
    #[serde(default)]
    out: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct SidecarOutput {
    /// Sidecar index schema version (always 2).
    schema_version: u32,
    /// Indexed package name (`xpo`).
    package: String,
    /// Number of index entries written.
    entries: usize,
    /// Absolute path of the written sidecar JSON file.
    output: String,
}

fn read_only_annotations(title: &str) -> ToolAnnotations {
    ToolAnnotations::with_title(title)
        .read_only(true)
        .destructive(false)
        .idempotent(true)
        .open_world(false)
}

fn ledger_write_annotations(title: &str) -> ToolAnnotations {
    ToolAnnotations::with_title(title)
        .read_only(false)
        .destructive(false)
        .idempotent(false)
        .open_world(false)
}

fn idempotent_write_annotations(title: &str) -> ToolAnnotations {
    ToolAnnotations::with_title(title)
        .read_only(false)
        .destructive(false)
        .idempotent(true)
        .open_world(false)
}

fn input_schema<T: JsonSchema + 'static>() -> Arc<JsonObject> {
    match schema_for_input::<T>() {
        Ok(schema) => schema,
        Err(err) => panic!("invalid MCP tool input schema: {err}"),
    }
}

fn all_tools() -> &'static [Tool] {
    static TOOLS: OnceLock<Vec<Tool>> = OnceLock::new();
    TOOLS.get_or_init(|| {
        vec![
            Tool::new(
                "workflow_survey",
                "Survey Python paths against one of the 6 xpo domain workflows without mutating the SQLite ledger.",
                input_schema::<WorkflowSurveyInput>(),
            )
            .with_title("Survey Domain Workflow")
            .with_output_schema::<SurveyReport>()
            .with_annotations(read_only_annotations("Survey Domain Workflow")),
            Tool::new(
                "audit_project",
                "Run unified cross-tool audit composing xpd check, all 6 workflow surveys, and open SQLite ledger debt. Supports SEP-2663 background tasks.",
                input_schema::<AuditProjectInput>(),
            )
            .with_title("Audit Project")
            .with_output_schema::<AuditReport>()
            .with_annotations(read_only_annotations("Audit Project")),
            Tool::new(
                "quest_plan",
                "Route a plain-language analysis goal across xpd, xpo, and xpv with executable commands.",
                input_schema::<QuestPlanInput>(),
            )
            .with_title("Plan Cross-Tool Quest")
            .with_output_schema::<QuestPlan>()
            .with_annotations(read_only_annotations("Plan Cross-Tool Quest")),
            Tool::new(
                "workflow_catalog",
                "Read embedded facts, checklist questions, and full Markdown playbooks for xpo analysis workflows.",
                input_schema::<WorkflowCatalogInput>(),
            )
            .with_title("Inspect Workflow Catalog")
            .with_output_schema::<WorkflowCatalogOutput>()
            .with_annotations(read_only_annotations("Inspect Workflow Catalog")),
            Tool::new(
                "workflow_start",
                "Start a durable Duroxide-backed workflow ledger run in SQLite. Supports SEP-2663 background tasks.",
                input_schema::<WorkflowStartInput>(),
            )
            .with_title("Start Durable Workflow Run")
            .with_output_schema::<RunState>()
            .with_annotations(ledger_write_annotations("Start Durable Workflow Run")),
            Tool::new(
                "workflow_status",
                "Inspect one durable workflow ledger run by id, or list persisted runs when run_id is omitted.",
                input_schema::<WorkflowStatusInput>(),
            )
            .with_title("Inspect Ledger Status")
            .with_output_schema::<WorkflowStatusOutput>()
            .with_annotations(read_only_annotations("Inspect Ledger Status")),
            Tool::new(
                "workflow_answer",
                "Record an evidence-backed answer for a checklist question on an open ledger run. Elicits `reason` interactively when omitted.",
                input_schema::<WorkflowAnswerInput>(),
            )
            .with_title("Answer Checklist Question")
            .with_output_schema::<RunState>()
            .with_annotations(idempotent_write_annotations("Answer Checklist Question")),
            Tool::new(
                "workflow_finish",
                "Close an open durable workflow run once blocking findings and questions are resolved (or with force=true).",
                input_schema::<WorkflowFinishInput>(),
            )
            .with_title("Finish Workflow Run")
            .with_output_schema::<RunState>()
            .with_annotations(idempotent_write_annotations("Finish Workflow Run")),
            Tool::new(
                "provider_check",
                "Initialize/migrate the bundled Duroxide SQLite provider store and report instance health metrics.",
                input_schema::<ProviderCheckInput>(),
            )
            .with_title("Check Duroxide Provider")
            .with_output_schema::<ProviderCheckOutput>()
            .with_annotations(idempotent_write_annotations("Check Duroxide Provider")),
            Tool::new(
                "sidecar",
                "Write the schema_version 2 xpo sidecar index (default `.xpd/indexes/xpo.json`) so xpd `find` can search xpo workflows and playbooks.",
                input_schema::<SidecarInput>(),
            )
            .with_title("Write xpd Sidecar Index")
            .with_output_schema::<SidecarOutput>()
            .with_annotations(ledger_write_annotations("Write xpd Sidecar Index")),
        ]
    })
}

/// Builds the full `tools/list` catalog with JSON Schema 2020-12 input and output schemas.
pub(crate) fn list_tools() -> ListToolsResult {
    let mut result = ListToolsResult::with_all_items(all_tools().to_vec());
    result.ttl_ms = Some(super::STATIC_CACHE_TTL_MS);
    result.cache_scope = Some(CacheScope::Public);
    result
}

/// Looks up one static tool definition by name for `ServerHandler::get_tool`.
pub(crate) fn get_tool(name: &str) -> Option<Tool> {
    all_tools().iter().find(|tool| tool.name == name).cloned()
}

/// Dispatches a `tools/call` request with root sandboxing, typed schemas, tasks, and elicitation.
pub(crate) async fn call_tool(
    request: CallToolRequestParams,
    context: RequestContext<RoleServer>,
    policy: &ProjectPolicy,
    tasks: &Arc<TaskManager>,
) -> Result<CallToolResponse, McpError> {
    let args = Value::Object(request.arguments.unwrap_or_default());
    let responses = request.input_responses.as_ref();

    match request.name.as_ref() {
        "quest_plan" => {
            let input: QuestPlanInput = parse_args(args)?;
            let paths: Vec<PathBuf> = input.paths.into_iter().map(PathBuf::from).collect();
            let plan = plan_quest(&input.goal, &paths);
            Ok(CallToolResponse::Complete(structured_ok(&plan)?))
        }
        "workflow_catalog" => {
            let input: WorkflowCatalogInput = parse_args(args)?;
            let out = run_workflow_catalog(&input);
            Ok(CallToolResponse::Complete(result_to_tool(out)?))
        }
        "workflow_survey" => {
            let input: WorkflowSurveyInput = parse_args(args)?;
            let root = match resolve_or_return(policy, &context, responses).await? {
                RootStep::Ready(r) => r,
                RootStep::NeedInput(res) => return Ok(CallToolResponse::InputRequired(res)),
            };
            // The data-prep survey launches xpd and uv, so keep it off the async workers.
            let out = tokio::task::spawn_blocking(move || run_workflow_survey(&root, &input))
                .await
                .map_err(|err| McpError::internal_error(err.to_string(), None))?;
            Ok(CallToolResponse::Complete(result_to_tool(out)?))
        }
        "audit_project" => {
            let input: AuditProjectInput = parse_args(args)?;
            let root = match resolve_or_return(policy, &context, responses).await? {
                RootStep::Ready(r) => r,
                RootStep::NeedInput(res) => return Ok(CallToolResponse::InputRequired(res)),
            };
            run_audit_project(root, input, &context, tasks).await
        }
        "workflow_start" => {
            let input: WorkflowStartInput = parse_args(args)?;
            let root = match resolve_or_return(policy, &context, responses).await? {
                RootStep::Ready(r) => r,
                RootStep::NeedInput(res) => return Ok(CallToolResponse::InputRequired(res)),
            };
            run_workflow_start(root, input, &context, tasks).await
        }
        "workflow_status" => {
            let input: WorkflowStatusInput = parse_args(args)?;
            let root = match resolve_or_return(policy, &context, responses).await? {
                RootStep::Ready(r) => r,
                RootStep::NeedInput(res) => return Ok(CallToolResponse::InputRequired(res)),
            };
            let out = run_workflow_status(&root, &input);
            Ok(CallToolResponse::Complete(result_to_tool(out)?))
        }
        "workflow_answer" => {
            let input: WorkflowAnswerInput = parse_args(args)?;
            let root = match resolve_or_return(policy, &context, responses).await? {
                RootStep::Ready(r) => r,
                RootStep::NeedInput(res) => return Ok(CallToolResponse::InputRequired(res)),
            };
            run_workflow_answer(&root, input, &context, responses).await
        }
        "workflow_finish" => {
            let input: WorkflowFinishInput = parse_args(args)?;
            let root = match resolve_or_return(policy, &context, responses).await? {
                RootStep::Ready(r) => r,
                RootStep::NeedInput(res) => return Ok(CallToolResponse::InputRequired(res)),
            };
            let out = run_workflow_finish(&root, &input);
            Ok(CallToolResponse::Complete(result_to_tool(out)?))
        }
        "provider_check" => {
            let input: ProviderCheckInput = parse_args(args)?;
            let root = match resolve_or_return(policy, &context, responses).await? {
                RootStep::Ready(r) => r,
                RootStep::NeedInput(res) => return Ok(CallToolResponse::InputRequired(res)),
            };
            let out = run_provider_check(&root, &input).await;
            Ok(CallToolResponse::Complete(result_to_tool(out)?))
        }
        "sidecar" => {
            let input: SidecarInput = parse_args(args)?;
            let root = match resolve_or_return(policy, &context, responses).await? {
                RootStep::Ready(r) => r,
                RootStep::NeedInput(res) => return Ok(CallToolResponse::InputRequired(res)),
            };
            let out = run_sidecar(&root, &input);
            Ok(CallToolResponse::Complete(result_to_tool(out)?))
        }
        other => Err(McpError::method_not_found_with_message(format!(
            "xpo-mcp: unknown tool '{other}'"
        ))),
    }
}

enum RootStep {
    Ready(ProjectRoot),
    NeedInput(InputRequiredResult),
}

async fn resolve_or_return(
    policy: &ProjectPolicy,
    context: &RequestContext<RoleServer>,
    responses: Option<&InputResponses>,
) -> Result<RootStep, McpError> {
    match policy.resolve(context, responses).await {
        Ok(RootResolution::Ready(root)) => Ok(RootStep::Ready(root)),
        Ok(RootResolution::InputRequired(req)) => Ok(RootStep::NeedInput(req)),
        Err(err) => Err(McpError::invalid_params(err.to_string(), None)),
    }
}

fn run_workflow_survey(root: &ProjectRoot, input: &WorkflowSurveyInput) -> Result<SurveyReport> {
    let paths = root.resolve_all_or_root(&input.paths)?;
    let facts = input
        .series_facts
        .as_deref()
        .map(|p| root.resolve_inside(p))
        .transpose()?;
    survey_workflow(input.workflow, &paths, facts.as_deref())
}

fn run_workflow_catalog(input: &WorkflowCatalogInput) -> Result<WorkflowCatalogOutput> {
    let catalog = Catalog::load()?;
    if let Some(slug) = &input.playbook {
        let pb = catalog
            .playbook(slug)
            .ok_or_else(|| anyhow::anyhow!("xpo-catalog: unknown playbook '{slug}'"))?;
        return Ok(WorkflowCatalogOutput {
            workflow: None,
            playbook: Some(PlaybookDocument {
                slug: pb.slug.clone(),
                title: pb.title.clone(),
                summary: pb.summary.clone(),
                markdown: pb.body.to_string(),
            }),
            workflows: None,
            playbooks: None,
        });
    }
    if let Some(wf) = input.workflow {
        return Ok(WorkflowCatalogOutput {
            workflow: Some(catalog.workflow(wf).clone()),
            playbook: None,
            workflows: None,
            playbooks: None,
        });
    }
    Ok(WorkflowCatalogOutput {
        workflow: None,
        playbook: None,
        workflows: Some(catalog.workflows.to_vec()),
        playbooks: Some(catalog.playbooks.clone()),
    })
}

async fn run_audit_project(
    root: ProjectRoot,
    input: AuditProjectInput,
    context: &RequestContext<RoleServer>,
    tasks: &Arc<TaskManager>,
) -> Result<CallToolResponse, McpError> {
    let paths = match root.resolve_all_or_root(&input.paths) {
        Ok(p) => p,
        Err(err) => return Ok(CallToolResponse::Complete(tool_error(&err))),
    };
    let db = match resolve_db(&root, input.db.as_deref()) {
        Ok(p) => p,
        Err(err) => return Ok(CallToolResponse::Complete(tool_error(&err))),
    };
    if input.background && client_supports_tasks(context) {
        let task = tasks.spawn(
            TaskOptions::new().with_status_message("Running xpo cross-tool project audit"),
            move |task_ctx| {
                Box::pin(async move {
                    if task_ctx.is_cancel_requested() {
                        return Err(TaskExit::Cancelled);
                    }
                    let res = tokio::task::spawn_blocking(move || audit_project(&paths, &db))
                        .await
                        .map_err(|err| {
                            TaskExit::Error(McpError::internal_error(err.to_string(), None))
                        })?;
                    match res {
                        Ok(report) => structured_ok(&report).map_err(TaskExit::Error),
                        Err(err) => Ok(tool_error(&err)),
                    }
                })
            },
        );
        return Ok(CallToolResponse::Task(CreateTaskResult::new(task)));
    }
    let res = tokio::task::spawn_blocking(move || audit_project(&paths, &db))
        .await
        .map_err(|err| McpError::internal_error(err.to_string(), None))?;
    Ok(CallToolResponse::Complete(result_to_tool(res)?))
}

async fn run_workflow_start(
    root: ProjectRoot,
    input: WorkflowStartInput,
    context: &RequestContext<RoleServer>,
    tasks: &Arc<TaskManager>,
) -> Result<CallToolResponse, McpError> {
    let paths = match root.resolve_all_or_root(&input.paths) {
        Ok(p) => p,
        Err(err) => return Ok(CallToolResponse::Complete(tool_error(&err))),
    };
    let facts = match input
        .series_facts
        .as_deref()
        .map(|p| root.resolve_inside(p))
        .transpose()
    {
        Ok(p) => p,
        Err(err) => return Ok(CallToolResponse::Complete(tool_error(&err))),
    };
    let db = match resolve_db(&root, input.db.as_deref()) {
        Ok(p) => p,
        Err(err) => return Ok(CallToolResponse::Complete(tool_error(&err))),
    };
    if input.background && client_supports_tasks(context) {
        let wf = input.workflow;
        let task = tasks.spawn(
            TaskOptions::new()
                .with_status_message(format!("Starting durable `{}` ledger run", wf.as_str())),
            move |task_ctx| {
                Box::pin(async move {
                    if task_ctx.is_cancel_requested() {
                        return Err(TaskExit::Cancelled);
                    }
                    match start_run(wf, &paths, &db, facts.as_deref()).await {
                        Ok(state) => structured_ok(&state).map_err(TaskExit::Error),
                        Err(err) => Ok(tool_error(&err)),
                    }
                })
            },
        );
        return Ok(CallToolResponse::Task(CreateTaskResult::new(task)));
    }
    let out = start_run(input.workflow, &paths, &db, facts.as_deref()).await;
    Ok(CallToolResponse::Complete(result_to_tool(out)?))
}

fn run_workflow_status(
    root: &ProjectRoot,
    input: &WorkflowStatusInput,
) -> Result<WorkflowStatusOutput> {
    let db = resolve_db(root, input.db.as_deref())?;
    if let Some(run_id) = &input.run_id {
        let state = load_run(run_id, &db)?;
        Ok(WorkflowStatusOutput {
            run: Some(state),
            runs: None,
        })
    } else {
        let runs = list_runs(&db, input.status)?;
        Ok(WorkflowStatusOutput {
            run: None,
            runs: Some(runs),
        })
    }
}

async fn run_workflow_answer(
    root: &ProjectRoot,
    input: WorkflowAnswerInput,
    context: &RequestContext<RoleServer>,
    responses: Option<&InputResponses>,
) -> Result<CallToolResponse, McpError> {
    let db = match resolve_db(root, input.db.as_deref()) {
        Ok(p) => p,
        Err(err) => return Ok(CallToolResponse::Complete(tool_error(&err))),
    };
    let reason = if let Some(text) = input.reason.filter(|s| !s.trim().is_empty()) {
        text
    } else {
        match elicit_answer_reason(&input.run_id, &input.question_id, &db, context, responses)
            .await?
        {
            ElicitStep::Provided(text) => text,
            ElicitStep::NeedInput(req) => return Ok(CallToolResponse::InputRequired(req)),
            ElicitStep::Declined(msg) => {
                return Ok(CallToolResponse::Complete(CallToolResult::error(vec![
                    ContentBlock::text(msg),
                ])));
            }
        }
    };
    let out = record_answer(&input.run_id, &input.question_id, &reason, &db);
    Ok(CallToolResponse::Complete(result_to_tool(out)?))
}

enum ElicitStep {
    Provided(String),
    NeedInput(InputRequiredResult),
    Declined(String),
}

async fn elicit_answer_reason(
    run_id: &str,
    question_id: &str,
    db: &Path,
    context: &RequestContext<RoleServer>,
    responses: Option<&InputResponses>,
) -> Result<ElicitStep, McpError> {
    let question_prompt = load_run(run_id, db)
        .ok()
        .and_then(|state| {
            state
                .open_questions
                .into_iter()
                .find(|q| q.id == question_id)
                .map(|q| q.prompt)
        })
        .unwrap_or_else(|| question_id.to_string());
    let message = format!(
        "Provide evidence-backed answer for checklist question `{question_id}` on run `{run_id}`: {question_prompt}"
    );
    let schema = ElicitationSchema::builder()
        .required_string_with("reason", |s| {
            s.title("Evidence-backed reason")
                .description("Concrete proof from code, data, or test output")
                .min_length(3)
        })
        .build()
        .map_err(|err| McpError::internal_error(err, None))?;
    let params = ElicitRequestParams::FormElicitationParams {
        meta: None,
        message,
        requested_schema: schema,
    };

    if uses_mrtr(context) {
        if let Some(val) = responses.and_then(|map| map.get(ANSWER_ELICIT_KEY)) {
            let result: ElicitResult = serde_json::from_value(val.clone()).map_err(|err| {
                McpError::invalid_params(format!("invalid elicitation response: {err}"), None)
            })?;
            return Ok(extract_elicit_reason(&result));
        }
        let supports_elicit = context
            .client_capabilities()
            .is_some_and(|caps| caps.elicitation.is_some());
        if !supports_elicit {
            return Ok(ElicitStep::Declined(
                "xpo-mcp: `reason` is required when the client does not support MCP elicitation."
                    .to_string(),
            ));
        }
        let mut reqs = BTreeMap::new();
        reqs.insert(
            ANSWER_ELICIT_KEY.to_string(),
            InputRequest::Elicitation(ElicitRequest::new(params)),
        );
        return Ok(ElicitStep::NeedInput(InputRequiredResult::new(
            Some(reqs),
            None,
        )));
    }

    match context.peer.create_elicitation(params).await {
        Ok(result) => Ok(extract_elicit_reason(&result)),
        Err(err) => Ok(ElicitStep::Declined(format!(
            "xpo-mcp: `reason` is required (elicitation unavailable: {err})"
        ))),
    }
}

fn extract_elicit_reason(result: &ElicitResult) -> ElicitStep {
    if result.action != ElicitationAction::Accept {
        return ElicitStep::Declined("xpo-mcp: checklist answer elicitation was cancelled.".into());
    }
    let reason = result
        .content
        .as_ref()
        .and_then(|val| val.get("reason"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match reason {
        Some(text) => ElicitStep::Provided(text.to_string()),
        None => ElicitStep::Declined("xpo-mcp: elicited answer reason was empty.".into()),
    }
}

fn run_workflow_finish(root: &ProjectRoot, input: &WorkflowFinishInput) -> Result<RunState> {
    let db = resolve_db(root, input.db.as_deref())?;
    let mode = if input.force {
        FinishMode::Force
    } else {
        FinishMode::Strict
    };
    finish_run(&input.run_id, mode, &db)
}

async fn run_provider_check(
    root: &ProjectRoot,
    input: &ProviderCheckInput,
) -> Result<ProviderCheckOutput> {
    let db = resolve_db(root, input.db.as_deref())?;
    ensure_parent_dir(&db)?;
    let url = format!("sqlite:{}?mode=rwc", db.display());
    let provider = RusqliteProvider::new(&url)
        .await
        .with_context(|| format!("xpo-provider: failed to open {url}"))?;
    let metrics = provider
        .get_system_metrics()
        .await
        .map_err(|err| anyhow::anyhow!("xpo-provider: metrics check failed: {err}"))?;
    Ok(ProviderCheckOutput {
        schema_version: 1,
        provider: "rusqlite".to_string(),
        ok: true,
        db: db.display().to_string(),
        total_instances: metrics.total_instances,
        running_instances: metrics.running_instances,
    })
}

fn run_sidecar(root: &ProjectRoot, input: &SidecarInput) -> Result<SidecarOutput> {
    let path = root.resolve_inside(input.out.as_deref().unwrap_or(DEFAULT_SIDECAR))?;
    let entries = write_sidecar_file(&path)?;
    Ok(SidecarOutput {
        schema_version: 2,
        package: "xpo".to_string(),
        entries,
        output: path.display().to_string(),
    })
}

fn resolve_db(root: &ProjectRoot, raw: Option<&str>) -> Result<PathBuf> {
    root.resolve_inside(raw.unwrap_or(DEFAULT_DB))
}

fn client_supports_tasks(context: &RequestContext<RoleServer>) -> bool {
    context
        .client_capabilities()
        .is_some_and(|caps| caps.supports_tasks())
}

fn parse_args<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, McpError> {
    serde_json::from_value(args)
        .map_err(|err| McpError::invalid_params(format!("xpo-mcp: validation error: {err}"), None))
}

fn structured_ok<T: Serialize>(value: &T) -> Result<CallToolResult, McpError> {
    let json_val = serde_json::to_value(value)
        .map_err(|err| McpError::internal_error(err.to_string(), None))?;
    Ok(CallToolResult::structured(json_val))
}

fn tool_error(err: &anyhow::Error) -> CallToolResult {
    CallToolResult::structured_error(json!({ "error": err.to_string() }))
}

fn result_to_tool<T: Serialize>(res: Result<T>) -> Result<CallToolResult, McpError> {
    match res {
        Ok(val) => structured_ok(&val),
        Err(err) => Ok(tool_error(&err)),
    }
}

trait MethodNotFoundExt {
    fn method_not_found_with_message(msg: String) -> Self;
}

impl MethodNotFoundExt for McpError {
    fn method_not_found_with_message(msg: String) -> Self {
        Self::new(rmcp::model::ErrorCode::METHOD_NOT_FOUND, msg, None)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/mcp_schema.rs"]
mod schema_tests;
