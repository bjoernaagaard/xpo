//! Cross-tool quest router planning steps across `xpd`, `xpo`, and `xpv`.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::catalog::WorkflowKind;

/// One ordered execution step emitted by `xpo quest`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct QuestStep {
    pub(crate) order: usize,
    pub(crate) tool: &'static str,
    pub(crate) workflow: Option<String>,
    pub(crate) command: String,
    pub(crate) mcp_server: &'static str,
    pub(crate) mcp_tool: &'static str,
    pub(crate) mcp_arguments: Value,
    pub(crate) reason: String,
}

/// Structured plan emitted by `xpo quest`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct QuestPlan {
    pub(crate) schema_version: u32,
    pub(crate) goal: String,
    pub(crate) paths: Vec<String>,
    pub(crate) steps: Vec<QuestStep>,
}

/// Builds a deterministic cross-tool quest plan routing across `xpd`, `xpo`, and `xpv`.
pub(crate) fn plan_quest(goal: &str, paths: &[PathBuf]) -> QuestPlan {
    let lower = goal.to_ascii_lowercase();
    let path_strings: Vec<String> = if paths.is_empty() {
        vec![".".to_string()]
    } else {
        paths.iter().map(|p| p.display().to_string()).collect()
    };
    let target_arg = path_strings.join(" ");

    let mut steps = Vec::new();
    let mut push_step = |tool: &'static str,
                         wf: Option<&str>,
                         command: String,
                         mcp_tool: &'static str,
                         mcp_arguments: Value,
                         reason: &str| {
        let order = steps.len() + 1;
        steps.push(QuestStep {
            order,
            tool,
            workflow: wf.map(str::to_string),
            command,
            mcp_server: tool,
            mcp_tool,
            mcp_arguments,
            reason: reason.to_string(),
        });
    };

    push_step(
        "xpd",
        None,
        format!("xpd audit {target_arg} --strict-clean --format json"),
        "audit",
        json!({"paths": path_strings, "strict_clean": true}),
        "Run fast static lint and autofix audit before domain workflow gates.",
    );

    for wf in match_workflows(&lower) {
        let slug = wf.as_str();
        push_step(
            "xpo",
            Some(slug),
            format!("xpo workflow start {slug} {target_arg} --format json"),
            "workflow_start",
            json!({"workflow": slug, "paths": path_strings}),
            wf.summary(),
        );
    }

    if contains_any(
        &lower,
        &[
            "chart",
            "plot",
            "table",
            "dashboard",
            "visual",
            "figure",
            "graph",
            "report",
            "look",
        ],
    ) {
        let first_target = path_strings
            .first()
            .cloned()
            .unwrap_or_else(|| ".".to_string());
        push_step(
            "xpv",
            Some("look"),
            format!("xpv look {target_arg} --format json"),
            "look_inspect",
            json!({"target": first_target}),
            "Inspect rendered chart/table/view via headless Chrome CDP and 19-book rules.",
        );
    }

    push_step(
        "xpo",
        Some("audit"),
        format!("xpo audit {target_arg} --format json"),
        "audit_project",
        json!({"paths": path_strings}),
        "Verify zero blocking workflow findings and zero open ledger debt.",
    );

    QuestPlan {
        schema_version: 1,
        goal: goal.to_string(),
        paths: paths.iter().map(|p| p.display().to_string()).collect(),
        steps,
    }
}

fn match_workflows(lower: &str) -> Vec<WorkflowKind> {
    let mut matched = Vec::new();
    if contains_any(
        lower,
        &[
            "clean", "prep", "missing", "null", "schema", "csv", "parquet",
        ],
    ) {
        matched.push(WorkflowKind::DataPrep);
    }
    if contains_any(
        lower,
        &[
            "forecast", "time", "series", "temporal", "lag", "nixtla", "horizon", "leakage",
        ],
    ) {
        matched.push(WorkflowKind::TimeSeries);
    }
    if contains_any(
        lower,
        &["feature", "encode", "scaler", "impute", "pipeline"],
    ) {
        matched.push(WorkflowKind::FeatureEngineering);
    }
    if contains_any(
        lower,
        &[
            "model",
            "train",
            "classify",
            "regress",
            "cv",
            "calibration",
            "xgboost",
            "sklearn",
        ],
    ) {
        matched.push(WorkflowKind::Modeling);
    }
    if contains_any(
        lower,
        &[
            "opt",
            "optimiz",
            "solver",
            "mip",
            "linear program",
            "schedule",
            "allocat",
            "pulp",
            "highs",
        ],
    ) {
        matched.push(WorkflowKind::MathOpt);
    }
    if contains_any(
        lower,
        &["dspy", "prompt", "signature", "teleprompter", "mipro"],
    ) {
        matched.push(WorkflowKind::Dspy);
    }
    if matched.is_empty() {
        matched.push(WorkflowKind::DataPrep);
    }
    matched
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}
