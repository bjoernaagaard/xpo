//! MCP resources, resource templates, embedded SEP-2640 skills, prompts, and
//! argument completions for `xpo`.

use std::path::Path;
use std::str::FromStr as _;

use rmcp::ErrorData as McpError;
use rmcp::model::{
    Annotations, CacheScope, CompleteRequestParams, CompleteResult, CompletionInfo,
    GetPromptRequestParams, GetPromptResult, GetSkillResult, ListPromptsResult,
    ListResourceTemplatesResult, ListResourcesResult, ListSkillsResult, Prompt, PromptArgument,
    PromptMessage, ReadResourceResult, Reference, Resource, ResourceContents, ResourceTemplate,
    Role, Skill, SkillFrontmatter, SkillResource, SkillResources,
};

use crate::catalog::{Catalog, WorkflowKind};
use crate::ledger::{list_runs, load_run};
use crate::mcp::root::ProjectPolicy;

pub(crate) const SKILL_URI: &str = "skill://xpo/SKILL.md";
const SKILL_MD: &str = include_str!("../../skills/xpo/SKILL.md");
const STATIC_CACHE_TTL_MS: u64 = 3_600_000;
const DYNAMIC_CACHE_TTL_MS: u64 = 0;

const VERSION_URI: &str = "xpo://version";
const WORKFLOWS_URI: &str = "xpo://workflows";
const WORKFLOW_TEMPLATE: &str = "xpo://workflows/{workflow}";
const PLAYBOOKS_URI: &str = "xpo://playbooks";
const PLAYBOOK_TEMPLATE: &str = "xpo://playbooks/{slug}";
const RUNS_URI: &str = "xpo://runs";
const RUN_TEMPLATE: &str = "xpo://runs/{run_id}";

fn assistant_annotations(priority: f32) -> Annotations {
    Annotations::default()
        .with_priority(priority)
        .with_audience(vec![Role::Assistant])
}

/// Builds the embedded SEP-2640 skill descriptor for `xpo`.
pub(crate) fn embedded_skill() -> Skill {
    let description = "Run durable Duroxide analysis workflows, cross-tool project audits, \
        and xpd/xpo/xpv quests for Python data prep, time series, feature engineering, \
        modeling, math optimization, and DSPy.";
    let frontmatter = SkillFrontmatter::new("xpo", description);
    let manifest = SkillResource::from_bytes(SKILL_URI, SKILL_MD.as_bytes());
    Skill::new(
        SKILL_URI,
        frontmatter,
        SkillResources::Files(vec![manifest]),
    )
}

/// Handles SEP-2640 `skills/list`.
pub(crate) fn list_skills() -> ListSkillsResult {
    let mut result = ListSkillsResult::with_all_items(vec![embedded_skill()]);
    result.ttl_ms = Some(STATIC_CACHE_TTL_MS);
    result.cache_scope = Some(CacheScope::Public);
    result
}

/// Handles SEP-2640 `skills/get`.
pub(crate) fn get_skill(uri: &str) -> Result<GetSkillResult, McpError> {
    if uri != SKILL_URI {
        return Err(McpError::invalid_params(
            format!("xpo-mcp: unknown skill URI '{uri}' (expected '{SKILL_URI}')"),
            None,
        ));
    }
    Ok(GetSkillResult::new(embedded_skill())
        .with_ttl_ms(STATIC_CACHE_TTL_MS)
        .with_cache_scope(CacheScope::Public))
}

/// Lists static MCP resources (including the embedded skill resource).
pub(crate) fn list_resources() -> ListResourcesResult {
    let resources = vec![
        Resource::new(VERSION_URI, "version")
            .with_title("xpo Version")
            .with_description("Version of the running xpo binary.")
            .with_mime_type("text/plain")
            .with_annotations(
                Annotations::default()
                    .with_priority(0.2)
                    .with_audience(vec![Role::User, Role::Assistant]),
            ),
        Resource::new(WORKFLOWS_URI, "workflows")
            .with_title("All 6 Analysis Workflows")
            .with_description(
                "Embedded facts, questions, and summaries for all 6 xpo domain workflows.",
            )
            .with_mime_type("application/json")
            .with_annotations(assistant_annotations(0.8)),
        Resource::new(PLAYBOOKS_URI, "playbooks")
            .with_title("Analysis Playbook Index")
            .with_description("Metadata index of the 7 embedded xpo analysis playbooks.")
            .with_mime_type("application/json")
            .with_annotations(assistant_annotations(0.7)),
        Resource::new(RUNS_URI, "runs")
            .with_title("Persisted Ledger Runs")
            .with_description("Live summary of workflow runs recorded in `.xpo/ledger.sqlite`.")
            .with_mime_type("application/json")
            .with_annotations(assistant_annotations(0.9)),
        Resource::new(SKILL_URI, "xpo-skill")
            .with_title("xpo Agent Skill")
            .with_description("Workflow instructions and command reference for xpo (SEP-2640).")
            .with_mime_type("text/markdown")
            .with_size(u64::try_from(SKILL_MD.len()).unwrap_or(0))
            .with_annotations(assistant_annotations(0.9)),
    ];
    let mut result = ListResourcesResult::with_all_items(resources);
    result.ttl_ms = Some(STATIC_CACHE_TTL_MS);
    result.cache_scope = Some(CacheScope::Public);
    result
}

/// Lists parameterized MCP resource templates.
pub(crate) fn list_resource_templates() -> ListResourceTemplatesResult {
    let templates = vec![
        ResourceTemplate::new(WORKFLOW_TEMPLATE, "workflow-catalog")
            .with_title("Domain Workflow Catalog")
            .with_description(
                "Facts, checklist questions, and script reference for one workflow (e.g. xpo://workflows/time-series).",
            )
            .with_mime_type("application/json")
            .with_annotations(assistant_annotations(0.8)),
        ResourceTemplate::new(PLAYBOOK_TEMPLATE, "playbook-markdown")
            .with_title("Analysis Playbook Document")
            .with_description(
                "Full Markdown playbook body (e.g. xpo://playbooks/nixtla-forecasting).",
            )
            .with_mime_type("text/markdown")
            .with_annotations(assistant_annotations(0.8)),
        ResourceTemplate::new(RUN_TEMPLATE, "ledger-run")
            .with_title("Durable Ledger Run State")
            .with_description(
                "Full findings, open questions, and answers for one run id in `.xpo/ledger.sqlite`.",
            )
            .with_mime_type("application/json")
            .with_annotations(assistant_annotations(0.9)),
    ];
    let mut result = ListResourceTemplatesResult::with_all_items(templates);
    result.ttl_ms = Some(STATIC_CACHE_TTL_MS);
    result.cache_scope = Some(CacheScope::Public);
    result
}

/// Reads any static resource, embedded skill, or template-matched resource URI.
pub(crate) fn read_resource(
    uri: &str,
    policy: &ProjectPolicy,
) -> Result<ReadResourceResult, McpError> {
    match uri {
        VERSION_URI => Ok(text_resource(
            uri,
            "text/plain",
            env!("CARGO_PKG_VERSION").to_string(),
            STATIC_CACHE_TTL_MS,
            CacheScope::Public,
        )),
        SKILL_URI => Ok(text_resource(
            uri,
            "text/markdown",
            SKILL_MD.to_string(),
            STATIC_CACHE_TTL_MS,
            CacheScope::Public,
        )),
        WORKFLOWS_URI => {
            let catalog = load_catalog()?;
            let body = to_json(&catalog.workflows)?;
            Ok(text_resource(
                uri,
                "application/json",
                body,
                STATIC_CACHE_TTL_MS,
                CacheScope::Public,
            ))
        }
        PLAYBOOKS_URI => {
            let catalog = load_catalog()?;
            let body = to_json(&catalog.playbooks)?;
            Ok(text_resource(
                uri,
                "application/json",
                body,
                STATIC_CACHE_TTL_MS,
                CacheScope::Public,
            ))
        }
        RUNS_URI => {
            let db = default_db_path(policy)?;
            let runs = list_runs(&db, None)
                .map_err(|err| McpError::internal_error(err.to_string(), None))?;
            Ok(text_resource(
                uri,
                "application/json",
                to_json(&runs)?,
                DYNAMIC_CACHE_TTL_MS,
                CacheScope::Private,
            ))
        }
        other => read_templated_resource(other, policy),
    }
}

fn read_templated_resource(
    uri: &str,
    policy: &ProjectPolicy,
) -> Result<ReadResourceResult, McpError> {
    if let Some(slug) = uri.strip_prefix("xpo://workflows/") {
        let wf = WorkflowKind::from_str(slug)
            .map_err(|err| McpError::resource_not_found(err.to_string(), None))?;
        let catalog = load_catalog()?;
        return Ok(text_resource(
            uri,
            "application/json",
            to_json(catalog.workflow(wf))?,
            STATIC_CACHE_TTL_MS,
            CacheScope::Public,
        ));
    }
    if let Some(slug) = uri.strip_prefix("xpo://playbooks/") {
        let catalog = load_catalog()?;
        let pb = catalog.playbook(slug).ok_or_else(|| {
            McpError::resource_not_found(format!("xpo-mcp: unknown playbook '{slug}'"), None)
        })?;
        return Ok(text_resource(
            uri,
            "text/markdown",
            pb.body.to_string(),
            STATIC_CACHE_TTL_MS,
            CacheScope::Public,
        ));
    }
    if let Some(run_id) = uri.strip_prefix("xpo://runs/") {
        let db = default_db_path(policy)?;
        let run = load_run(run_id, &db)
            .map_err(|err| McpError::resource_not_found(err.to_string(), None))?;
        return Ok(text_resource(
            uri,
            "application/json",
            to_json(&run)?,
            DYNAMIC_CACHE_TTL_MS,
            CacheScope::Private,
        ));
    }
    Err(McpError::resource_not_found(
        format!("xpo-mcp: unknown resource URI '{uri}'"),
        None,
    ))
}

/// Lists all domain workflow prompts exposed by `xpo`.
pub(crate) fn list_prompts() -> ListPromptsResult {
    let prompts = vec![
        Prompt::new(
            "start_quest",
            Some("Route an analysis goal across xpd, xpo, and xpv and execute the planned gates."),
            Some(vec![
                PromptArgument::new("goal")
                    .with_title("Analysis Goal")
                    .with_description("Plain-language objective, e.g. 'forecast demand and review chart'.")
                    .with_required(true),
                PromptArgument::new("paths")
                    .with_title("Target Paths")
                    .with_description("Comma-separated paths inside the project root (default '.').")
                    .with_required(false),
            ]),
        )
        .with_title("Start Cross-Tool Quest"),
        Prompt::new(
            "run_workflow",
            Some("Execute a durable Duroxide domain workflow ledger from start through verified finish."),
            Some(vec![
                PromptArgument::new("workflow")
                    .with_title("Workflow Slug")
                    .with_description("One of: data-prep, time-series, feature-engineering, modeling, math-opt, dspy.")
                    .with_required(true),
                PromptArgument::new("paths")
                    .with_title("Target Paths")
                    .with_description("Comma-separated Python files or folders (default '.').")
                    .with_required(false),
            ]),
        )
        .with_title("Run Durable Analysis Workflow"),
        Prompt::new(
            "audit_repo",
            Some("Audit a Python project across xpd static checks, all 6 xpo workflows, and open SQLite ledger debt."),
            Some(vec![
                PromptArgument::new("paths")
                    .with_title("Target Paths")
                    .with_description("Comma-separated paths inside the project root (default '.').")
                    .with_required(false),
            ]),
        )
        .with_title("Audit Project Health"),
        Prompt::new(
            "playbook_guide",
            Some("Apply one of xpo's 7 embedded domain playbooks step by step."),
            Some(vec![
                PromptArgument::new("playbook")
                    .with_title("Playbook Slug")
                    .with_description("Playbook slug, e.g. modeling, nixtla-forecasting, math-opt, dspy-program.")
                    .with_required(true),
            ]),
        )
        .with_title("Apply Analysis Playbook"),
    ];
    let mut result = ListPromptsResult::with_all_items(prompts);
    result.ttl_ms = Some(STATIC_CACHE_TTL_MS);
    result.cache_scope = Some(CacheScope::Public);
    result
}

/// Renders one requested prompt with argument validation.
pub(crate) fn get_prompt(request: &GetPromptRequestParams) -> Result<GetPromptResult, McpError> {
    let arg = |key: &str| -> Option<&str> {
        request
            .arguments
            .as_ref()
            .and_then(|map| map.get(key))
            .and_then(serde_json::Value::as_str)
    };
    match request.name.as_str() {
        "start_quest" => {
            let goal = arg("goal")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    McpError::invalid_params("start_quest requires non-empty `goal`", None)
                })?;
            let paths = arg("paths").filter(|s| !s.trim().is_empty()).unwrap_or(".");
            let text = format!(
                "Plan and execute the analysis quest: {goal}\n\n\
                 1. Call `quest_plan` with goal=\"{goal}\" and paths=[\"{paths}\"].\n\
                 2. Run `xpd check` / `xpd` fixes on static Python issues first.\n\
                 3. Start every matched domain workflow with `workflow_start`, fix blocking findings, \
                    record evidence-backed answers via `workflow_answer`, and close with `workflow_finish`.\n\
                 4. If charts or tables are produced, inspect them with `xpv` (`look_inspect`).\n\
                 5. Finish with `audit_project` confirming zero blocking findings and zero open ledger debt."
            );
            Ok(
                GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                    .with_description("Guided cross-tool quest execution"),
            )
        }
        "run_workflow" => {
            let slug = arg("workflow").ok_or_else(|| {
                McpError::invalid_params("run_workflow requires `workflow`", None)
            })?;
            let wf = WorkflowKind::from_str(slug)
                .map_err(|err| McpError::invalid_params(err.to_string(), None))?;
            let paths = arg("paths").filter(|s| !s.trim().is_empty()).unwrap_or(".");
            let text = format!(
                "Run the durable `{slug}` workflow ({summary}) on `{paths}`.\n\n\
                 1. Read `xpo://workflows/{slug}` and `{SKILL_URI}` for checklist criteria.\n\
                 2. Call `workflow_start` with workflow=\"{slug}\" and paths=[\"{paths}\"].\n\
                 3. Fix every blocking finding reported in `findings`.\n\
                 4. For each entry in `open_questions`, gather concrete code/data evidence and call \
                    `workflow_answer` with the run_id, question_id, and proof.\n\
                 5. Call `workflow_finish` (strict mode, without force) once zero findings and zero \
                    open questions remain.",
                summary = wf.summary()
            );
            Ok(
                GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                    .with_description(format!("Durable `{slug}` workflow guide")),
            )
        }
        "audit_repo" => {
            let paths = arg("paths").filter(|s| !s.trim().is_empty()).unwrap_or(".");
            let text = format!(
                "Audit `{paths}` for code quality, domain methodology defects, and open ledger debt.\n\n\
                 1. Call `audit_project` with paths=[\"{paths}\"].\n\
                 2. Read `xpo://runs` if `ledger_debt.open_runs > 0`.\n\
                 3. Report xpd findings, per-workflow blocking findings, and unanswered checklist questions \
                    with concrete next actions."
            );
            Ok(
                GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                    .with_description("Unified xpd + xpo + ledger audit"),
            )
        }
        "playbook_guide" => {
            let slug = arg("playbook").ok_or_else(|| {
                McpError::invalid_params("playbook_guide requires `playbook`", None)
            })?;
            let catalog = load_catalog()?;
            let pb = catalog.playbook(slug).ok_or_else(|| {
                McpError::invalid_params(format!("xpo-mcp: unknown playbook '{slug}'"), None)
            })?;
            let text = format!(
                "Follow the `{}` playbook (`xpo://playbooks/{slug}`) and verify each stage with \
                 `workflow_survey` / `workflow_start`:\n\n{}",
                pb.title, pb.body
            );
            Ok(
                GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                    .with_description(pb.summary.clone()),
            )
        }
        other => Err(McpError::invalid_params(
            format!("xpo-mcp: unknown prompt '{other}'"),
            None,
        )),
    }
}

/// Provides autocompletion for prompt arguments and resource template parameters.
pub(crate) fn complete(
    request: &CompleteRequestParams,
    policy: &ProjectPolicy,
) -> Result<CompleteResult, McpError> {
    let catalog = load_catalog()?;
    let prefix = request.argument.value.as_str();
    let candidates: Vec<String> = match (&request.r#ref, request.argument.name.as_str()) {
        (Reference::Prompt(_) | Reference::Resource(_), "workflow") => WorkflowKind::ALL
            .iter()
            .map(|w| w.as_str().to_string())
            .collect(),
        (Reference::Prompt(_) | Reference::Resource(_), "slug" | "playbook") => {
            catalog.playbooks.iter().map(|p| p.slug.clone()).collect()
        }
        (Reference::Resource(_), "run_id") => default_db_path(policy)
            .ok()
            .and_then(|db| list_runs(&db, None).ok())
            .map(|runs| runs.into_iter().map(|r| r.run_id).collect())
            .unwrap_or_default(),
        (_, "question_id") => {
            let wf_filter = request
                .context
                .as_ref()
                .and_then(|ctx| ctx.arguments.as_ref())
                .and_then(|args| args.get("workflow"))
                .and_then(|slug| WorkflowKind::from_str(slug).ok());
            match wf_filter {
                Some(wf) => catalog
                    .workflow(wf)
                    .questions
                    .iter()
                    .map(|q| q.id.clone())
                    .collect(),
                None => catalog
                    .workflows
                    .iter()
                    .flat_map(|w| w.questions.iter().map(|q| q.id.clone()))
                    .collect(),
            }
        }
        _ => Vec::new(),
    };
    let filtered: Vec<String> = candidates
        .into_iter()
        .filter(|item| item.starts_with(prefix))
        .collect();
    let info = CompletionInfo::with_all_values(filtered)
        .map_err(|err| McpError::internal_error(err, None))?;
    Ok(CompleteResult::new(info))
}

fn load_catalog() -> Result<&'static Catalog, McpError> {
    Catalog::load().map_err(|err| McpError::internal_error(err.to_string(), None))
}

fn default_db_path(policy: &ProjectPolicy) -> Result<std::path::PathBuf, McpError> {
    if let Some(root) = policy.fixed() {
        root.resolve_inside(".xpo/ledger.sqlite")
            .map_err(|err| McpError::internal_error(err.to_string(), None))
    } else {
        Ok(Path::new(".xpo/ledger.sqlite").to_path_buf())
    }
}

fn text_resource(
    uri: &str,
    mime_type: &str,
    text: String,
    ttl_ms: u64,
    cache_scope: CacheScope,
) -> ReadResourceResult {
    ReadResourceResult::new(vec![
        ResourceContents::text(text, uri).with_mime_type(mime_type),
    ])
    .with_ttl_ms(ttl_ms)
    .with_cache_scope(cache_scope)
}

fn to_json<T: serde::Serialize + ?Sized>(value: &T) -> Result<String, McpError> {
    serde_json::to_string_pretty(value)
        .map_err(|err| McpError::internal_error(err.to_string(), None))
}
