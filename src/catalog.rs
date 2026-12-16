//! Embedded catalogs for the 6 analysis workflows and 7 analysis playbooks.

use std::fs;
use std::path::Path;
use std::str::FromStr;
use std::sync::OnceLock;

use anyhow::{Context as _, Result, anyhow, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

static CATALOG: OnceLock<Result<Catalog, String>> = OnceLock::new();

/// One of the 6 domain analysis workflows owned by `xpo`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum WorkflowKind {
    DataPrep,
    TimeSeries,
    FeatureEngineering,
    Modeling,
    MathOpt,
    Dspy,
}

impl WorkflowKind {
    /// Every domain workflow in canonical execution order.
    pub(crate) const ALL: &'static [Self] = &[
        Self::DataPrep,
        Self::TimeSeries,
        Self::FeatureEngineering,
        Self::Modeling,
        Self::MathOpt,
        Self::Dspy,
    ];

    /// Kebab-case wire identifier.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::DataPrep => "data-prep",
            Self::TimeSeries => "time-series",
            Self::FeatureEngineering => "feature-engineering",
            Self::Modeling => "modeling",
            Self::MathOpt => "math-opt",
            Self::Dspy => "dspy",
        }
    }

    /// Short human description.
    pub(crate) const fn summary(self) -> &'static str {
        match self {
            Self::DataPrep => {
                "Tabular schema, missingness, sentinels, duplicates, and preprocessing transforms"
            }
            Self::TimeSeries => {
                "Temporal splits, horizon leakage, stationarity, and forecast evaluation"
            }
            Self::FeatureEngineering => {
                "Leak-free feature transforms, encoding, scaling, and drift guards"
            }
            Self::Modeling => {
                "Cross-validation, calibration, baselines, metrics, and generalization checks"
            }
            Self::MathOpt => {
                "Linear/MIP solver formulation, status checks, scaling, and infeasibility diagnostics"
            }
            Self::Dspy => {
                "DSPy signature design, optimizer evaluation splits, and metric integrity"
            }
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::DataPrep => 0,
            Self::TimeSeries => 1,
            Self::FeatureEngineering => 2,
            Self::Modeling => 3,
            Self::MathOpt => 4,
            Self::Dspy => 5,
        }
    }

    const fn raw_yaml(self) -> &'static str {
        match self {
            Self::DataPrep => include_str!("../catalog/data-prep.yml"),
            Self::TimeSeries => include_str!("../catalog/time-series.yml"),
            Self::FeatureEngineering => include_str!("../catalog/feature-engineering.yml"),
            Self::Modeling => include_str!("../catalog/modeling.yml"),
            Self::MathOpt => include_str!("../catalog/math-opt.yml"),
            Self::Dspy => include_str!("../catalog/dspy.yml"),
        }
    }

    /// Associated Python fact extractor script under `py/`.
    pub(crate) const fn facts_script(self) -> &'static str {
        match self {
            Self::DataPrep => "py/data_facts.py",
            Self::TimeSeries => "py/series_facts.py",
            Self::FeatureEngineering => "py/feature_facts.py",
            Self::Modeling => "py/model_facts.py",
            Self::MathOpt => "py/solver_facts.py",
            Self::Dspy => "py/dspy_facts.py",
        }
    }
}

impl FromStr for WorkflowKind {
    type Err = anyhow::Error;

    fn from_str(slug: &str) -> Result<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|w| w.as_str() == slug)
            .ok_or_else(|| anyhow!("xpo-catalog: unknown workflow '{slug}'"))
    }
}

/// One fact measurement specification in a workflow YAML catalog.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub(crate) struct FactSpec {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) how: String,
}

/// One judgment or gate question in a workflow YAML catalog.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub(crate) struct QuestionSpec {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) question: String,
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) why: String,
}

impl QuestionSpec {
    /// Returns the best non-empty prompt text across catalog schema variants.
    pub(crate) fn prompt(&self) -> &str {
        if !self.text.is_empty() {
            &self.text
        } else if !self.question.is_empty() {
            &self.question
        } else if !self.title.is_empty() {
            &self.title
        } else {
            &self.id
        }
    }
}

/// One Python package a workflow recommends, as `packages` in its YAML catalog.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub(crate) struct PackageSpec {
    /// Distribution name, as `uv pip list` prints it (`scikit-learn`).
    pub(crate) package: String,
    /// Import name (`sklearn`).
    pub(crate) import: String,
    /// What the workflow uses the package for.
    pub(crate) purpose: String,
}

#[derive(Debug, Deserialize)]
struct RawWorkflowYaml {
    #[serde(default)]
    facts: Vec<FactSpec>,
    #[serde(default)]
    questions: Vec<QuestionSpec>,
    #[serde(default)]
    packages: Vec<PackageSpec>,
}

/// Loaded metadata for one domain workflow.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct WorkflowCatalog {
    pub(crate) id: WorkflowKind,
    pub(crate) slug: String,
    pub(crate) summary: String,
    pub(crate) facts_script: String,
    pub(crate) facts: Vec<FactSpec>,
    pub(crate) questions: Vec<QuestionSpec>,
    pub(crate) packages: Vec<PackageSpec>,
}

/// Embedded Markdown analysis playbook.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct Playbook {
    pub(crate) slug: String,
    pub(crate) title: String,
    pub(crate) summary: String,
    #[serde(skip_serializing)]
    #[schemars(skip)]
    pub(crate) body: &'static str,
}

/// All 6 workflow catalogs and 7 playbooks embedded in `xpo`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct Catalog {
    pub(crate) workflows: [WorkflowCatalog; 6],
    pub(crate) playbooks: Vec<Playbook>,
}

const PLAYBOOK_SPECS: &[(&str, &str)] = &[
    (
        "dspy-program",
        include_str!("../catalog/playbooks/dspy-program.md"),
    ),
    (
        "feature-module",
        include_str!("../catalog/playbooks/feature-module.md"),
    ),
    (
        "feature-representation",
        include_str!("../catalog/playbooks/feature-representation.md"),
    ),
    ("math-opt", include_str!("../catalog/playbooks/math-opt.md")),
    (
        "model-explanation",
        include_str!("../catalog/playbooks/model-explanation.md"),
    ),
    ("modeling", include_str!("../catalog/playbooks/modeling.md")),
    (
        "nixtla-forecasting",
        include_str!("../catalog/playbooks/nixtla-forecasting.md"),
    ),
];

impl Catalog {
    /// Loads and caches all embedded workflow catalogs and playbooks without panicking.
    pub(crate) fn load() -> Result<&'static Self> {
        let cached = CATALOG.get_or_init(|| Self::parse_embedded().map_err(|err| err.to_string()));
        cached.as_ref().map_err(|msg| anyhow!("{msg}"))
    }

    fn parse_embedded() -> Result<Self> {
        let workflows = [
            parse_workflow_catalog(WorkflowKind::DataPrep)?,
            parse_workflow_catalog(WorkflowKind::TimeSeries)?,
            parse_workflow_catalog(WorkflowKind::FeatureEngineering)?,
            parse_workflow_catalog(WorkflowKind::Modeling)?,
            parse_workflow_catalog(WorkflowKind::MathOpt)?,
            parse_workflow_catalog(WorkflowKind::Dspy)?,
        ];
        let playbooks = PLAYBOOK_SPECS
            .iter()
            .map(|&(slug, body)| {
                let (title, summary) = extract_md_meta(slug, body);
                Playbook {
                    slug: slug.to_string(),
                    title,
                    summary,
                    body,
                }
            })
            .collect();
        Ok(Self {
            workflows,
            playbooks,
        })
    }

    /// Returns the catalog for a specific workflow kind.
    pub(crate) const fn workflow(&self, kind: WorkflowKind) -> &WorkflowCatalog {
        &self.workflows[kind.index()]
    }

    /// Returns the embedded playbook matching `slug`, if any.
    pub(crate) fn playbook(&self, slug: &str) -> Option<&Playbook> {
        self.playbooks.iter().find(|p| p.slug == slug)
    }
}

fn parse_workflow_catalog(kind: WorkflowKind) -> Result<WorkflowCatalog> {
    let parsed: RawWorkflowYaml = serde_saphyr::from_str(kind.raw_yaml())
        .with_context(|| format!("xpo-catalog: failed to parse catalog/{}.yml", kind.as_str()))?;
    Ok(WorkflowCatalog {
        id: kind,
        slug: kind.as_str().to_string(),
        summary: kind.summary().to_string(),
        facts_script: kind.facts_script().to_string(),
        facts: parsed.facts,
        questions: parsed.questions,
        packages: parsed.packages,
    })
}

fn extract_md_meta(slug: &str, body: &str) -> (String, String) {
    let mut title = slug.to_string();
    let mut summary = String::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == "---" {
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("# ") {
            title = h.trim().to_string();
        } else if summary.is_empty() && !trimmed.starts_with('#') && !trimmed.starts_with("title:")
        {
            summary = trimmed.chars().take(180).collect();
            break;
        }
    }
    if summary.is_empty() {
        summary.clone_from(&title);
    }
    (title, summary)
}

/// Creates the parent directory of `path` when it has a non-empty parent component.
pub(crate) fn ensure_parent_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("xpo failed to create directory {}", parent.display()))?;
    }
    Ok(())
}

/// Ensures `reason` is non-empty after trimming whitespace.
pub(crate) fn require_non_empty_reason(reason: &str) -> Result<&str> {
    let trimmed = reason.trim();
    if trimmed.is_empty() {
        bail!("xpo-ledger: answer reason must not be empty");
    }
    Ok(trimmed)
}
