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
    let (path_strings, targets) = route_paths(&lower, paths);
    let target_arg = path_strings
        .iter()
        .map(|p| quote_path(p))
        .collect::<Vec<_>>()
        .join(" ");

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

    if !path_strings.is_empty() {
        push_step(
            "xpd",
            None,
            format!("uvx xpd@latest audit {target_arg} --strict-clean --format json"),
            "audit",
            json!({"paths": path_strings, "strict_clean": true}),
            "Run fast static lint and autofix audit before domain workflow gates.",
        );

        for wf in match_workflows(&lower) {
            let slug = wf.as_str();
            push_step(
                "xpo",
                Some(slug),
                format!("uvx xpo@latest workflow start {slug} {target_arg} --format json"),
                "workflow_start",
                json!({"workflow": slug, "paths": path_strings}),
                wf.summary(),
            );
        }
    }
    for target in targets {
        let source = std::path::Path::new(&target)
            .extension()
            .and_then(|v| v.to_str())
            .is_some_and(|s| matches!(s, "py" | "ts" | "tsx" | "js" | "jsx"))
            && !target.contains("://")
            && !lower.contains("render");
        let flags = if source { " --static-only" } else { "" };
        push_step(
            "xpv",
            Some("look"),
            format!(
                "uvx xpv@latest look {}{flags} --format json",
                quote_path(&target)
            ),
            "look_inspect",
            json!({"target":target,"static_only":source}),
            "Inspect the supplied visualization target.",
        );
    }
    if !path_strings.is_empty() {
        push_step(
            "xpo",
            Some("audit"),
            format!("uvx xpo@latest audit {target_arg} --format json"),
            "audit_project",
            json!({"paths": path_strings}),
            "Verify zero blocking workflow findings and zero open ledger debt.",
        );
    }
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
            "feature flag",
            "model picker",
            "selection page",
            "mobile app",
        ],
    ) {
        return matched;
    }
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

    matched
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

fn quote_path(path: &str) -> String {
    let escaped = path.replace('\'', "'\\''");
    if path.starts_with('-') {
        format!("'./{escaped}'")
    } else {
        format!("'{escaped}'")
    }
}

fn route_paths(lower: &str, paths: &[PathBuf]) -> (Vec<String>, Vec<String>) {
    let visual = contains_any(
        lower,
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
    );
    let mut targets = Vec::new();
    let mut path_strings = Vec::new();
    for path in paths {
        let value = path.display().to_string();
        let ext = path
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let python = matches!(ext.as_str(), "py" | "pyi" | "ipynb");
        let chart = matches!(
            ext.as_str(),
            "ts" | "tsx" | "js" | "jsx" | "html" | "htm" | "png" | "svg" | "jpg" | "jpeg"
        ) || value.starts_with("https://")
            || value.starts_with("http://");
        if visual && (chart || python) && !path.is_dir() && !targets.contains(&value) {
            targets.push(value.clone());
        }
        if !chart && (!visual || python || path.is_dir()) {
            path_strings.push(value);
        }
    }
    if !visual && path_strings.is_empty() && paths.is_empty() {
        path_strings.push(".".to_owned());
    }
    (path_strings, targets)
}
