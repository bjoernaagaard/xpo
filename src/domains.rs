//! Domain-specific Python AST surveys for all 6 `xpa` analysis workflows:
//! `data-prep`, `time-series`, `feature-engineering`, `modeling`, `math-opt`, and `dspy`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ast_grep_core::AstGrep;
use ast_grep_language::SupportLang;
use regex::Regex;

use crate::catalog::WorkflowKind;
use crate::ledger::DomainFinding;

fn neg_shift_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\.shift\(\s*-\d+").expect("valid regex"))
}

fn big_m_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b1e(?:9|10|11|12)\b|\b9999999+\b").expect("valid regex"))
}

/// Scans Python files with `ast-grep` for domain findings belonging to `workflow`.
pub fn scan_workflow(workflow: WorkflowKind, files: &[PathBuf]) -> Vec<DomainFinding> {
    let mut findings = Vec::new();
    for file in files {
        let Ok(source) = fs::read_to_string(file) else {
            continue;
        };
        scan_file(workflow, file, &source, &mut findings);
    }
    let mut seen = BTreeSet::new();
    findings
        .into_iter()
        .filter(|f| seen.insert((f.kind.clone(), f.location.clone())))
        .collect()
}

fn scan_file(workflow: WorkflowKind, path: &Path, source: &str, findings: &mut Vec<DomainFinding>) {
    let grep = AstGrep::new(source, SupportLang::Python);
    let root = grep.root();
    let file = path.display().to_string();

    let mut calls: Vec<(usize, String)> = Vec::new();
    for node in root.dfs() {
        if node.kind() == "call" {
            calls.push((node.start_pos().line() + 1, node.text().to_string()));
        }
    }

    match workflow {
        WorkflowKind::DataPrep => check_data_prep(&file, &calls, findings),
        WorkflowKind::TimeSeries => check_time_series(&file, &calls, findings),
        WorkflowKind::FeatureEngineering => check_feature_eng(&file, source, &calls, findings),
        WorkflowKind::Modeling => check_modeling(&file, source, &calls, findings),
        WorkflowKind::MathOpt => check_math_opt(&file, source, &calls, findings),
        WorkflowKind::Dspy => check_dspy(&file, source, &calls, findings),
    }
}

fn push(
    findings: &mut Vec<DomainFinding>,
    workflow: WorkflowKind,
    kind: &str,
    severity: &str,
    location: String,
    detail: &str,
    fix: &str,
) {
    findings.push(DomainFinding {
        workflow,
        kind: kind.to_string(),
        severity: severity.to_string(),
        location,
        detail: detail.to_string(),
        fix: fix.to_string(),
    });
}

fn check_data_prep(file: &str, calls: &[(usize, String)], findings: &mut Vec<DomainFinding>) {
    for (line, call) in calls {
        if call.contains(".fillna(0)")
            || call.contains(".fillna(-999")
            || call.contains(".fillna(-1)")
        {
            push(
                findings,
                WorkflowKind::DataPrep,
                "sentinel-or-zero-imputation",
                "blocking",
                format!("{file}:{line}"),
                "Blanket zero/sentinel fillna conflates missing values with real observations",
                "Use an explicit imputer inside a Pipeline plus a missingness indicator column.",
            );
        }
        if call.contains(".drop_duplicates()") {
            push(
                findings,
                WorkflowKind::DataPrep,
                "unscoped-drop-duplicates",
                "warning",
                format!("{file}:{line}"),
                "drop_duplicates() without subset= silently drops full rows without declaring key semantics",
                "Pass explicit subset=[key_cols] and log duplicate share first.",
            );
        }
    }
}

fn check_time_series(file: &str, calls: &[(usize, String)], findings: &mut Vec<DomainFinding>) {
    for (line, call) in calls {
        if neg_shift_re().is_match(call) {
            push(
                findings,
                WorkflowKind::TimeSeries,
                "future-shift-leakage",
                "blocking",
                format!("{file}:{line}"),
                "Negative .shift(-k) looks ahead into future timestamps",
                "Restrict feature lags to non-negative shifts and isolate target alignment outside feature code.",
            );
        }
        if (call.contains("train_test_split(") && !call.contains("shuffle=False"))
            || (call.contains("KFold(") && call.contains("shuffle=True"))
        {
            push(
                findings,
                WorkflowKind::TimeSeries,
                "random-temporal-split",
                "blocking",
                format!("{file}:{line}"),
                "Randomized split leaks future observations into training folds",
                "Use TimeSeriesSplit or chronological cutoff with shuffle=False.",
            );
        }
        if call.contains(".rolling(") && call.contains("center=True") {
            push(
                findings,
                WorkflowKind::TimeSeries,
                "centered-rolling-leakage",
                "blocking",
                format!("{file}:{line}"),
                "Centered rolling window uses future observations in causal features",
                "Drop center=True for causal forecasting features.",
            );
        }
    }
}

fn check_feature_eng(
    file: &str,
    source: &str,
    calls: &[(usize, String)],
    findings: &mut Vec<DomainFinding>,
) {
    let split_line = calls
        .iter()
        .find(|(_, c)| c.contains("train_test_split(") || c.contains("TimeSeriesSplit("))
        .map(|(l, _)| *l);
    for (line, call) in calls {
        if call.contains(".fit_transform(")
            && let Some(sl) = split_line
            && *line < sl
        {
            push(
                findings,
                WorkflowKind::FeatureEngineering,
                "fit-transform-before-split",
                "blocking",
                format!("{file}:{line}"),
                "Transformer fit_transform() runs before train/test split, leaking test statistics",
                "Fit transformers strictly inside a sklearn Pipeline on training folds only.",
            );
        }
        if (call.contains("KNeighbors") || call.contains("SVC(") || call.contains("SVR("))
            && !source.contains("Scaler")
            && !source.contains("Pipeline")
        {
            push(
                findings,
                WorkflowKind::FeatureEngineering,
                "unscaled-distance-model",
                "warning",
                format!("{file}:{line}"),
                "Distance/kernel estimator used without feature scaling in a Pipeline",
                "Wrap the estimator with StandardScaler or RobustScaler inside make_pipeline().",
            );
        }
    }
}

fn check_modeling(
    file: &str,
    source: &str,
    calls: &[(usize, String)],
    findings: &mut Vec<DomainFinding>,
) {
    for (line, call) in calls {
        if (call.contains("RandomForest")
            || call.contains("GradientBoosting")
            || call.contains("train_test_split("))
            && !call.contains("random_state=")
        {
            push(
                findings,
                WorkflowKind::Modeling,
                "unseeded-randomness",
                "warning",
                format!("{file}:{line}"),
                "Stochastic estimator or split omits random_state",
                "Pass an explicit integer random_state for reproducible model evaluation.",
            );
        }
        if call.contains("accuracy_score(")
            && (source.contains("class_weight") || source.contains("SMOTE"))
        {
            push(
                findings,
                WorkflowKind::Modeling,
                "accuracy-on-imbalanced",
                "warning",
                format!("{file}:{line}"),
                "accuracy_score evaluated on imbalanced classification problem",
                "Report PR-AUC, F1, balanced accuracy, or Brier score alongside calibration.",
            );
        }
    }
}

fn check_math_opt(
    file: &str,
    source: &str,
    calls: &[(usize, String)],
    findings: &mut Vec<DomainFinding>,
) {
    let checks_status = source.contains("LpStatus")
        || source.contains(".status")
        || source.contains(".Status")
        || source.contains(".success")
        || source.contains("OPTIMAL")
        || source.contains("optimal");
    for (line, call) in calls {
        if (call.contains(".solve(")
            || call.contains(".optimize(")
            || call.contains(".Solve(")
            || call.contains("linprog(")
            || call.contains("milp("))
            && !checks_status
        {
            push(
                findings,
                WorkflowKind::MathOpt,
                "unchecked-solver-status",
                "blocking",
                format!("{file}:{line}"),
                "Solver invoked without verifying optimal/feasible termination status",
                "Assert solver status is OPTIMAL/FEASIBLE before reading objective or decision variables.",
            );
        }
    }
    for (idx, line_text) in source.lines().enumerate() {
        if big_m_re().is_match(line_text) {
            push(
                findings,
                WorkflowKind::MathOpt,
                "huge-big-m-constant",
                "warning",
                format!("{file}:{}", idx + 1),
                "Huge Big-M constant (>= 1e9) harms LP relaxation and numerical stability",
                "Derive tight problem-specific bounds or use indicator constraints.",
            );
        }
    }
}

fn check_dspy(
    file: &str,
    source: &str,
    calls: &[(usize, String)],
    findings: &mut Vec<DomainFinding>,
) {
    for (line, call) in calls {
        if call.contains(".compile(")
            && (source.contains("BootstrapFewShot") || source.contains("MIPROv2"))
            && !source.contains("valset")
            && !source.contains("devset")
        {
            push(
                findings,
                WorkflowKind::Dspy,
                "unsplit-teleprompter",
                "blocking",
                format!("{file}:{line}"),
                "DSPy optimizer compile() without a held-out valset/devset risks prompt overfitting",
                "Split examples into disjoint trainset and valset/devset and evaluate on held-out data.",
            );
        }
    }
}
