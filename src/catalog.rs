//! Embedded catalogs for the 6 analysis workflows and 7 analysis playbooks.

use std::sync::OnceLock;

use anyhow::{Context as _, Result};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

static CATALOG: OnceLock<Catalog> = OnceLock::new();

/// One of the 6 domain analysis workflows owned by `xpa`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize, ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
pub enum WorkflowKind {
    DataPrep,
    TimeSeries,
    FeatureEngineering,
    Modeling,
    MathOpt,
    Dspy,
}

impl WorkflowKind {
    /// Every domain workflow in canonical execution order.
    pub const ALL: &'static [Self] = &[
        Self::DataPrep,
        Self::TimeSeries,
        Self::FeatureEngineering,
        Self::Modeling,
        Self::MathOpt,
        Self::Dspy,
    ];

    /// Kebab-case wire identifier.
    pub const fn as_str(self) -> &'static str {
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
    pub const fn summary(self) -> &'static str {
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

    /// Embedded YAML text for this workflow.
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
    pub const fn facts_script(self) -> &'static str {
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

/// One fact measurement specification in a workflow YAML catalog.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FactSpec {
    pub id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub how: String,
}

/// One judgment or gate question in a workflow YAML catalog.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct QuestionSpec {
    pub id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub why: String,
}

impl QuestionSpec {
    /// Returns the best non-empty prompt text across catalog schema variants.
    pub fn prompt(&self) -> &str {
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

#[derive(Debug, Deserialize)]
struct RawWorkflowYaml {
    #[serde(default)]
    facts: Vec<FactSpec>,
    #[serde(default)]
    questions: Vec<QuestionSpec>,
}

/// Loaded metadata for one domain workflow.
#[derive(Debug, Clone, Serialize)]
pub struct WorkflowCatalog {
    pub id: WorkflowKind,
    pub slug: String,
    pub summary: String,
    pub facts_script: String,
    pub facts: Vec<FactSpec>,
    pub questions: Vec<QuestionSpec>,
}

/// Embedded Markdown analysis playbook.
#[derive(Debug, Clone, Serialize)]
pub struct Playbook {
    pub slug: String,
    pub title: String,
    pub summary: String,
    #[serde(skip_serializing)]
    pub body: &'static str,
}

/// All 6 workflow catalogs and 7 playbooks embedded in `xpa`.
#[derive(Debug, Clone, Serialize)]
pub struct Catalog {
    pub workflows: Vec<WorkflowCatalog>,
    pub playbooks: Vec<Playbook>,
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
    /// Loads and caches all embedded workflow catalogs and playbooks.
    pub fn load() -> Result<&'static Self> {
        if let Some(cached) = CATALOG.get() {
            return Ok(cached);
        }
        let mut workflows = Vec::with_capacity(WorkflowKind::ALL.len());
        for &kind in WorkflowKind::ALL {
            let parsed: RawWorkflowYaml = serde_saphyr::from_str(kind.raw_yaml())
                .with_context(|| format!("failed to parse catalog/{}.yml", kind.as_str()))?;
            workflows.push(WorkflowCatalog {
                id: kind,
                slug: kind.as_str().to_string(),
                summary: kind.summary().to_string(),
                facts_script: kind.facts_script().to_string(),
                facts: parsed.facts,
                questions: parsed.questions,
            });
        }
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
        let _ = CATALOG.set(Self {
            workflows,
            playbooks,
        });
        Ok(CATALOG.get().expect("catalog initialized"))
    }

    /// Returns the catalog for a specific workflow kind.
    pub fn workflow(&self, kind: WorkflowKind) -> &WorkflowCatalog {
        self.workflows
            .iter()
            .find(|w| w.id == kind)
            .expect("all 6 WorkflowKind variants are embedded")
    }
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
