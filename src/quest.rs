//! Cross-tool quest router planning steps across `xpd`, `xpo`, and `xpv`.

use std::io::Write as _;
use std::path::PathBuf;

use anyhow::Result;
use serde::Serialize;

use crate::catalog::WorkflowKind;
use crate::cli::{OutputFormat, QuestArgs};

/// One ordered execution step emitted by `xpo quest`.
#[derive(Debug, Clone, Serialize)]
pub struct QuestStep {
    pub order: usize,
    pub tool: &'static str,
    pub workflow: Option<String>,
    pub command: String,
    pub reason: String,
}

/// Structured plan emitted by `xpo quest`.
#[derive(Debug, Clone, Serialize)]
pub struct QuestPlan {
    pub schema_version: u32,
    pub goal: String,
    pub paths: Vec<String>,
    pub steps: Vec<QuestStep>,
}

/// Builds a deterministic cross-tool quest plan routing across `xpd`, `xpo`, and `xpv`.
pub fn plan_quest(goal: &str, paths: &[PathBuf]) -> QuestPlan {
    let lower = goal.to_ascii_lowercase();
    let target_arg = if paths.is_empty() {
        ".".to_string()
    } else {
        paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(" ")
    };

    let mut steps = Vec::new();
    let mut push_step = |tool: &'static str, wf: Option<&str>, command: String, reason: &str| {
        let order = steps.len() + 1;
        steps.push(QuestStep {
            order,
            tool,
            workflow: wf.map(str::to_string),
            command,
            reason: reason.to_string(),
        });
    };

    push_step(
        "xpd",
        None,
        format!("xpd check {target_arg} --strict-clean --format json"),
        "Run fast static lint and autofix audit before domain workflow gates.",
    );

    for wf in match_workflows(&lower) {
        let slug = wf.as_str();
        push_step(
            "xpo",
            Some(slug),
            format!("xpo workflow start {slug} {target_arg} --format json"),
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
        push_step(
            "xpv",
            Some("look"),
            format!("xpv look {target_arg} --format json"),
            "Inspect rendered chart/table/view via headless Chrome CDP and 19-book rules.",
        );
    }

    push_step(
        "xpo",
        Some("audit"),
        format!("xpo audit {target_arg} --format json"),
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

/// Runs `xpo quest`.
pub fn run_quest(args: &QuestArgs) -> Result<()> {
    let plan = plan_quest(&args.goal, &args.paths);
    let mut out = anstream::stdout().lock();
    match args.format {
        OutputFormat::Json => writeln!(out, "{}", serde_json::to_string_pretty(&plan)?)?,
        OutputFormat::Text => {
            writeln!(out, "xpo quest: {}", plan.goal)?;
            for s in &plan.steps {
                writeln!(out, "  {}. [{}] {}", s.order, s.tool, s.command)?;
                writeln!(out, "     {}", s.reason)?;
            }
        }
    }
    Ok(())
}
