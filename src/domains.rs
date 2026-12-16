//! Domain-specific Python AST surveys for all 6 `xpo` analysis workflows:
//! `data-prep`, `time-series`, `feature-engineering`, `modeling`, `math-opt`, and `dspy`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{Result, anyhow};
use ast_grep_core::AstGrep;
use ast_grep_language::SupportLang;
use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalog::WorkflowKind;
use crate::xpd::{self, Launcher, XPD_LATEST};

static NEG_SHIFT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.shift\(\s*-\d+").expect("valid regex"));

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
    split_conflicts: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, JsonSchema, Default)]
pub(crate) struct Coverage {
    pub(crate) attempted: usize,
    pub(crate) processed: usize,
    pub(crate) skipped: Vec<String>,
}

impl Coverage {
    pub(crate) fn complete(&self) -> bool {
        self.skipped.is_empty() && self.processed > 0
    }
}

pub(crate) fn parse_python_files(paths: &[PathBuf]) -> (Vec<ParsedPythonFile>, Coverage) {
    let mut coverage = Coverage::default();
    let mut files = BTreeSet::new();
    for path in paths {
        collect_py_recursive(path, &mut files, &mut coverage.skipped);
    }
    let mut parsed = Vec::new();
    for file in files {
        let source = match fs::read_to_string(&file) {
            Ok(s) => s,
            Err(err) => {
                coverage.skipped.push(format!("{}: {err}", file.display()));
                continue;
            }
        };
        let grep = AstGrep::new(&source, SupportLang::Python);
        let root = grep.root();
        if root.dfs().any(|node| node.kind() == "ERROR") {
            coverage
                .skipped
                .push(format!("{}: Python syntax error", file.display()));
            continue;
        }
        let mut calls = Vec::new();
        for node in root.dfs().filter(|n| n.kind() == "call") {
            let (Some(function), Some(args)) = (node.field("function"), node.field("arguments"))
            else {
                continue;
            };
            let name = function
                .field("attribute")
                .unwrap_or_else(|| function.clone());
            if name.kind() != "identifier" {
                continue;
            }
            let mut values = Vec::new();
            for arg in args
                .children()
                .filter(|a| a.is_named() && a.kind() != "comment")
            {
                let value = arg.field("value").unwrap_or_else(|| arg.clone());
                let mut value_text = match value.kind().as_ref() {
                    "false" | "true" | "none" | "integer" | "float" | "unary_operator" => {
                        value.text().replace(' ', "")
                    }
                    _ => "_".to_owned(),
                };
                if let Some(key) = arg.field("name") {
                    value_text = format!("{}={value_text}", key.text());
                }
                values.push(value_text);
            }
            calls.push((
                name.start_pos().line() + 1,
                format!(".{}({})", name.text(), values.join(",")),
            ));
        }
        parsed.push(ParsedPythonFile {
            file: file.display().to_string(),
            source,
            calls,
            split_conflicts: split_mismatches(&root),
        });
    }
    coverage.processed = parsed.len();
    coverage.attempted = parsed.len() + coverage.skipped.len();
    (parsed, coverage)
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

fn collect_py_recursive(path: &Path, out: &mut BTreeSet<PathBuf>, skipped: &mut Vec<String>) {
    if path.is_file() {
        if path.extension().is_some_and(|ext| ext == "py") {
            out.insert(path.to_path_buf());
        }
        return;
    }
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(err) => {
            skipped.push(format!("{}: {err}", path.display()));
            return;
        }
    };
    for entry in entries {
        let p = match entry {
            Ok(entry) => entry.path(),
            Err(err) => {
                skipped.push(format!("{}: {err}", path.display()));
                continue;
            }
        };
        if p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            n.starts_with('.') || matches!(n, "target" | "__pycache__" | "node_modules")
        }) {
            continue;
        }
        if p.is_symlink() && !p.is_file() {
            skipped.push(format!("{}: directory or broken symlink", p.display()));
            continue;
        }
        collect_py_recursive(&p, out, skipped);
    }
}

fn argument<'a>(call: &'a str, key: &str, index: usize) -> Option<&'a str> {
    let (_, args) = call.split_once('(')?;
    let mut args = args.strip_suffix(')')?.split(',');
    args.clone()
        .filter_map(|s| s.split_once('='))
        .find_map(|(k, v)| (k == key).then_some(v))
        .or_else(|| args.nth(index).filter(|s| !s.contains('=')))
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
        if call.starts_with(".fillna(")
            && matches!(
                argument(call, "value", 0),
                Some("0" | "0.0" | "-1" | "-999")
            )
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
        if call.starts_with(".drop_duplicates(")
            && matches!(argument(call, "subset", 0), None | Some("" | "None"))
        {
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

/// The `xpd` launcher the data-prep survey uses, refusing a bare or empty `XPD_BIN`.
pub(crate) fn xpd_launcher() -> Result<Launcher> {
    Launcher::from_env().map_err(|shown| {
        anyhow!("XPD_BIN={shown:?} is not the path of one xpd executable; unset XPD_BIN to launch uvx {XPD_LATEST}")
    })
}

/// Data-category `xpd check` issues on `paths` as data-prep findings: `kind` is the xpd rule ID,
/// an xpd `error` blocks and any other severity warns. Rules come from
/// `xpd catalog --category data`, so generic Python lint stays out of the data-prep ledger.
pub(crate) fn xpd_data_prep_findings(
    launcher: &Launcher,
    paths: &[PathBuf],
    project: &Path,
) -> Result<Vec<DomainFinding>> {
    let rules = xpd::category_rules(launcher, "data", project)?;
    let (_, issues) = xpd::check(launcher, paths).map_err(|err| anyhow!(err.message))?;
    let shown = launcher.shown();
    let text = |issue: &Value, key: &str| {
        issue
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    Ok(issues
        .iter()
        .filter_map(|issue| {
            let (package, rule) = (text(issue, "package"), text(issue, "rule"));
            let url = rules.get(&(package.clone(), rule.clone()))?;
            let file = text(issue, "file");
            let line = issue.get("line").and_then(Value::as_u64).unwrap_or_default();
            let named = format!("{package}/{rule}");
            let fix = match issue.get("fix").and_then(Value::as_str) {
                Some("safe") => format!("Run `{shown} fix {file} --rule {named}`."),
                Some("unsafe") => format!(
                    "Review `{shown} fix {file} --rule {named} --unsafe --review`; the rewrite may change behavior."
                ),
                _ => url.as_ref().map_or_else(
                    || format!("See `{shown} catalog --rule {named}`."),
                    |url| format!("See {url}."),
                ),
            };
            Some(DomainFinding {
                workflow: WorkflowKind::DataPrep,
                kind: rule,
                severity: if text(issue, "severity") == "error" {
                    FindingSeverity::Blocking
                } else {
                    FindingSeverity::Warning
                },
                location: format!("{file}:{line}"),
                detail: text(issue, "message"),
                fix,
            })
        })
        .collect())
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
        if (call.starts_with(".train_test_split(") && !call.contains("shuffle=False"))
            || (call.starts_with(".KFold(") && call.contains("shuffle=True"))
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
        if call.starts_with(".rolling(") && argument(call, "center", 2) == Some("True") {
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

type PythonNode<'a> = ast_grep_core::Node<'a, ast_grep_core::tree_sitter::StrDoc<SupportLang>>;

fn splitter(node: &PythonNode<'_>) -> bool {
    node.kind() == "call"
        && node.field("function").is_some_and(|f| {
            matches!(
                f.text().rsplit('.').next(),
                Some("TimeSeriesSplit" | "GroupKFold" | "StratifiedGroupKFold")
            )
        })
}

fn split_mismatches(root: &PythonNode<'_>) -> Vec<usize> {
    let mut random = BTreeSet::new();
    let mut bound = BTreeSet::new();
    let mut conflicts = Vec::new();
    for node in root
        .dfs()
        .filter(|n| matches!(n.kind().as_ref(), "assignment" | "call"))
    {
        let scope = node
            .ancestors()
            .find(|n| {
                matches!(
                    n.kind().as_ref(),
                    "function_definition" | "class_definition" | "lambda"
                )
            })
            .map(|n| n.range().start);
        if node.kind() == "assignment" {
            if let Some(left) = node.field("left").filter(|n| n.kind() == "identifier") {
                let key = (scope, left.text().into_owned());
                bound.remove(&key);
                random.retain(|(owner, x, y)| *owner != scope || (x != &key.1 && y != &key.1));
                if node.field("right").as_ref().is_some_and(splitter) {
                    bound.insert(key);
                }
            }
            continue;
        }
        let (Some(f), Some(args)) = (node.field("function"), node.field("arguments")) else {
            continue;
        };
        let name = f.field("attribute").unwrap_or_else(|| f.clone());
        let offset = match name.text().as_ref() {
            "cross_val_score" | "cross_validate" => 1,
            "train_test_split" | "split" => 0,
            _ => continue,
        };
        let mut positional = args
            .children()
            .filter(|a| a.is_named() && a.kind() != "comment");
        let (Some(x), Some(y)) = (positional.nth(offset), positional.next()) else {
            continue;
        };
        if x.kind() != "identifier" || y.kind() != "identifier" {
            continue;
        }
        let key = (scope, x.text().into_owned(), y.text().into_owned());
        let keyword = |key: &str| {
            args.children()
                .find(|a| a.field("name").is_some_and(|n| n.text() == key))
                .and_then(|a| a.field("value"))
        };
        if name.text() == "train_test_split" {
            if keyword("shuffle").is_none_or(|v| v.kind() == "true") {
                random.insert(key);
            }
            continue;
        }
        let cv = if offset == 1 {
            keyword("cv")
        } else {
            f.field("object")
        };
        if random.contains(&key)
            && cv.is_some_and(|v| splitter(&v) || bound.contains(&(scope, v.text().into_owned())))
        {
            conflicts.push(name.start_pos().line() + 1);
        }
    }
    conflicts
}

fn check_modeling(parsed: &ParsedPythonFile, findings: &mut Vec<DomainFinding>) {
    for &line in &parsed.split_conflicts {
        push_finding(
            findings,
            &FindingSpec {
                workflow: WorkflowKind::Modeling,
                kind: "split-mismatch",
                severity: FindingSeverity::Warning,
                detail: "A random holdout and grouped or chronological validation use the same inputs",
                fix: "Respect the same group or time boundary in both holdout and validation.",
            },
            &parsed.file,
            line,
        );
    }
    for (line, call) in &parsed.calls {
        if (call.contains("RandomForest")
            || call.contains("GradientBoosting")
            || (call.starts_with(".train_test_split(") && !call.contains("shuffle=False")))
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
