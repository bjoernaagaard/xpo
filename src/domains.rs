//! Domain-specific Python AST surveys for all 6 `xpo` analysis workflows:
//! `data-prep`, `time-series`, `feature-engineering`, `modeling`, `math-opt`, and `dspy`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use ast_grep_core::AstGrep;
use ast_grep_language::SupportLang;
use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::catalog::WorkflowKind;

#[expect(clippy::expect_used, reason = "compile-time constant regex")]
static NEG_SHIFT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.shift\(\s*-\d+").expect("valid regex"));

#[expect(clippy::expect_used, reason = "compile-time constant regex")]
static BIG_M_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b1e(?:9|10|11|12)\b|\b9999999+\b").expect("valid regex"));

/// Severity tier of a domain AST survey finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum FindingSeverity {
    Blocking,
    Warning,
}

/// One mechanical finding detected during a workflow survey.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub(crate) struct DomainFinding {
    pub(crate) workflow: WorkflowKind,
    pub(crate) kind: String,
    pub(crate) severity: FindingSeverity,
    pub(crate) location: String,
    pub(crate) detail: String,
    pub(crate) fix: String,
}

/// Pre-parsed Python source and call nodes so multi-workflow audits parse each file once.
#[derive(Debug)]
pub(crate) struct ParsedPythonFile {
    file: String,
    source: String,
    calls: Vec<(usize, String)>,
}

/// Reads and parses Python files once with `ast-grep` for one or more workflow scans.
pub(crate) fn parse_python_files(files: &[PathBuf]) -> Vec<ParsedPythonFile> {
    let mut parsed = Vec::with_capacity(files.len());
    for file in files {
        let Ok(source) = fs::read_to_string(file) else {
            continue;
        };
        let grep = AstGrep::new(&source, SupportLang::Python);
        let root = grep.root();
        let mut calls = Vec::new();
        for node in root.dfs() {
            if node.kind() == "call" {
                calls.push((node.start_pos().line() + 1, node.text().to_string()));
            }
        }
        parsed.push(ParsedPythonFile {
            file: file.display().to_string(),
            source,
            calls,
        });
    }
    parsed
}

/// Scans Python files with `ast-grep` for domain findings belonging to `workflow`.
pub(crate) fn scan_workflow(workflow: WorkflowKind, files: &[PathBuf]) -> Vec<DomainFinding> {
    let parsed = parse_python_files(files);
    scan_parsed_files(workflow, &parsed)
}

/// Evaluates `workflow` checks against pre-parsed Python files without re-reading disk.
pub(crate) fn scan_parsed_files(
    workflow: WorkflowKind,
    parsed_files: &[ParsedPythonFile],
) -> Vec<DomainFinding> {
    let mut findings = Vec::new();
    for file in parsed_files {
        match workflow {
            WorkflowKind::DataPrep => check_data_prep(file, &mut findings),
            WorkflowKind::TimeSeries => check_time_series(file, &mut findings),
            WorkflowKind::FeatureEngineering => check_feature_eng(file, &mut findings),
            WorkflowKind::Modeling => check_modeling(file, &mut findings),
            WorkflowKind::MathOpt => check_math_opt(file, &mut findings),
            WorkflowKind::Dspy => check_dspy(file, &mut findings),
        }
    }
    let mut seen = BTreeSet::new();
    findings
        .into_iter()
        .filter(|f| seen.insert((f.kind.clone(), f.location.clone())))
        .collect()
}

/// Collects `.py` files from a mix of file and directory paths, sorted and deduplicated.
pub(crate) fn collect_python_files(paths: &[PathBuf]) -> Vec<PathBuf> {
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

struct FindingSpec<'a> {
    workflow: WorkflowKind,
    kind: &'a str,
    severity: FindingSeverity,
    detail: &'a str,
    fix: &'a str,
}

fn push_finding(
    findings: &mut Vec<DomainFinding>,
    spec: &FindingSpec<'_>,
    file: &str,
    line: usize,
) {
    findings.push(DomainFinding {
        workflow: spec.workflow,
        kind: spec.kind.to_string(),
        severity: spec.severity,
        location: format!("{file}:{line}"),
        detail: spec.detail.to_string(),
        fix: spec.fix.to_string(),
    });
}

fn check_data_prep(parsed: &ParsedPythonFile, findings: &mut Vec<DomainFinding>) {
    for (line, call) in &parsed.calls {
        if call.contains(".fillna(0)")
            || call.contains(".fillna(-999")
            || call.contains(".fillna(-1)")
        {
            push_finding(
                findings,
                &FindingSpec {
                    workflow: WorkflowKind::DataPrep,
                    kind: "sentinel-or-zero-imputation",
                    severity: FindingSeverity::Blocking,
                    detail: "Blanket zero/sentinel fillna conflates missing values with real observations",
                    fix: "Use an explicit imputer inside a Pipeline plus a missingness indicator column.",
                },
                &parsed.file,
                *line,
            );
        }
        if call.contains(".drop_duplicates()") {
            push_finding(
                findings,
                &FindingSpec {
                    workflow: WorkflowKind::DataPrep,
                    kind: "unscoped-drop-duplicates",
                    severity: FindingSeverity::Warning,
                    detail: "drop_duplicates() without subset= silently drops full rows without declaring key semantics",
                    fix: "Pass explicit subset=[key_cols] and log duplicate share first.",
                },
                &parsed.file,
                *line,
            );
        }
    }
}

fn check_time_series(parsed: &ParsedPythonFile, findings: &mut Vec<DomainFinding>) {
    for (line, call) in &parsed.calls {
        if NEG_SHIFT_RE.is_match(call) {
            push_finding(
                findings,
                &FindingSpec {
                    workflow: WorkflowKind::TimeSeries,
                    kind: "future-shift-leakage",
                    severity: FindingSeverity::Blocking,
                    detail: "Negative .shift(-k) looks ahead into future timestamps",
                    fix: "Restrict feature lags to non-negative shifts and isolate target alignment outside feature code.",
                },
                &parsed.file,
                *line,
            );
        }
        if (call.contains("train_test_split(") && !call.contains("shuffle=False"))
            || (call.contains("KFold(") && call.contains("shuffle=True"))
        {
            push_finding(
                findings,
                &FindingSpec {
                    workflow: WorkflowKind::TimeSeries,
                    kind: "random-temporal-split",
                    severity: FindingSeverity::Blocking,
                    detail: "Randomized split leaks future observations into training folds",
                    fix: "Use TimeSeriesSplit or chronological cutoff with shuffle=False.",
                },
                &parsed.file,
                *line,
            );
        }
        if call.contains(".rolling(") && call.contains("center=True") {
            push_finding(
                findings,
                &FindingSpec {
                    workflow: WorkflowKind::TimeSeries,
                    kind: "centered-rolling-leakage",
                    severity: FindingSeverity::Blocking,
                    detail: "Centered rolling window uses future observations in causal features",
                    fix: "Drop center=True for causal forecasting features.",
                },
                &parsed.file,
                *line,
            );
        }
    }
}

fn check_feature_eng(parsed: &ParsedPythonFile, findings: &mut Vec<DomainFinding>) {
    let split_line = parsed
        .calls
        .iter()
        .find(|(_, c)| c.contains("train_test_split(") || c.contains("TimeSeriesSplit("))
        .map(|(l, _)| *l);
    for (line, call) in &parsed.calls {
        if call.contains(".fit_transform(")
            && let Some(sl) = split_line
            && *line < sl
        {
            push_finding(
                findings,
                &FindingSpec {
                    workflow: WorkflowKind::FeatureEngineering,
                    kind: "fit-transform-before-split",
                    severity: FindingSeverity::Blocking,
                    detail: "Transformer fit_transform() runs before train/test split, leaking test statistics",
                    fix: "Fit transformers strictly inside a sklearn Pipeline on training folds only.",
                },
                &parsed.file,
                *line,
            );
        }
        if (call.contains("KNeighbors") || call.contains("SVC(") || call.contains("SVR("))
            && !parsed.source.contains("Scaler")
            && !parsed.source.contains("Pipeline")
        {
            push_finding(
                findings,
                &FindingSpec {
                    workflow: WorkflowKind::FeatureEngineering,
                    kind: "unscaled-distance-model",
                    severity: FindingSeverity::Warning,
                    detail: "Distance/kernel estimator used without feature scaling in a Pipeline",
                    fix: "Wrap the estimator with StandardScaler or RobustScaler inside make_pipeline().",
                },
                &parsed.file,
                *line,
            );
        }
    }
}

fn check_modeling(parsed: &ParsedPythonFile, findings: &mut Vec<DomainFinding>) {
    for (line, call) in &parsed.calls {
        if (call.contains("RandomForest")
            || call.contains("GradientBoosting")
            || call.contains("train_test_split("))
            && !call.contains("random_state=")
        {
            push_finding(
                findings,
                &FindingSpec {
                    workflow: WorkflowKind::Modeling,
                    kind: "unseeded-randomness",
                    severity: FindingSeverity::Warning,
                    detail: "Stochastic estimator or split omits random_state",
                    fix: "Pass an explicit integer random_state for reproducible model evaluation.",
                },
                &parsed.file,
                *line,
            );
        }
        if call.contains("accuracy_score(")
            && (parsed.source.contains("class_weight") || parsed.source.contains("SMOTE"))
        {
            push_finding(
                findings,
                &FindingSpec {
                    workflow: WorkflowKind::Modeling,
                    kind: "accuracy-on-imbalanced",
                    severity: FindingSeverity::Warning,
                    detail: "accuracy_score evaluated on imbalanced classification problem",
                    fix: "Report PR-AUC, F1, balanced accuracy, or Brier score alongside calibration.",
                },
                &parsed.file,
                *line,
            );
        }
    }
}

fn check_math_opt(parsed: &ParsedPythonFile, findings: &mut Vec<DomainFinding>) {
    let checks_status = parsed.source.contains("LpStatus")
        || parsed.source.contains(".status")
        || parsed.source.contains(".Status")
        || parsed.source.contains(".success")
        || parsed.source.contains("OPTIMAL")
        || parsed.source.contains("optimal");
    for (line, call) in &parsed.calls {
        if (call.contains(".solve(")
            || call.contains(".optimize(")
            || call.contains(".Solve(")
            || call.contains("linprog(")
            || call.contains("milp("))
            && !checks_status
        {
            push_finding(
                findings,
                &FindingSpec {
                    workflow: WorkflowKind::MathOpt,
                    kind: "unchecked-solver-status",
                    severity: FindingSeverity::Blocking,
                    detail: "Solver invoked without verifying optimal/feasible termination status",
                    fix: "Assert solver status is OPTIMAL/FEASIBLE before reading objective or decision variables.",
                },
                &parsed.file,
                *line,
            );
        }
    }
    for (idx, line_text) in parsed.source.lines().enumerate() {
        if BIG_M_RE.is_match(line_text) {
            push_finding(
                findings,
                &FindingSpec {
                    workflow: WorkflowKind::MathOpt,
                    kind: "huge-big-m-constant",
                    severity: FindingSeverity::Warning,
                    detail: "Huge Big-M constant (>= 1e9) harms LP relaxation and numerical stability",
                    fix: "Derive tight problem-specific bounds or use indicator constraints.",
                },
                &parsed.file,
                idx + 1,
            );
        }
    }
}

fn check_dspy(parsed: &ParsedPythonFile, findings: &mut Vec<DomainFinding>) {
    for (line, call) in &parsed.calls {
        if call.contains(".compile(")
            && (parsed.source.contains("BootstrapFewShot") || parsed.source.contains("MIPROv2"))
            && !parsed.source.contains("valset")
            && !parsed.source.contains("devset")
        {
            push_finding(
                findings,
                &FindingSpec {
                    workflow: WorkflowKind::Dspy,
                    kind: "unsplit-teleprompter",
                    severity: FindingSeverity::Blocking,
                    detail: "DSPy optimizer compile() without a held-out valset/devset risks prompt overfitting",
                    fix: "Split examples into disjoint trainset and valset/devset and evaluate on held-out data.",
                },
                &parsed.file,
                *line,
            );
        }
    }
}
