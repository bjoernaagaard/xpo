//! Packages inventory: which of a workflow's recommended packages the project's `.venv` holds,
//! read with `uv pip list --format json --python <venv>`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, Result, anyhow, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::catalog::PackageSpec;

/// What to do about a missing recommended package, shown with every inventory.
const MISSING_PACKAGE_POLICY: &str = "Prefer an installed package over hand-written code. When a missing package fits the task, ask the user whether to install it (for example with `uv add <package>`) before writing that code by hand.";

/// A recommended package the project environment has.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct InstalledPackage {
    pub(crate) package: String,
    pub(crate) import: String,
    pub(crate) version: String,
    pub(crate) purpose: String,
}

/// A recommended package the project environment lacks.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct MissingPackage {
    pub(crate) package: String,
    pub(crate) import: String,
    pub(crate) purpose: String,
}

/// The workflow's recommended packages split into installed and missing ones.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct WorkflowPackages {
    /// The `.venv` directory read, the nearest one at or above the surveyed paths; `null` when
    /// there is none, and then every package is missing.
    pub(crate) venv: Option<String>,
    pub(crate) installed: Vec<InstalledPackage>,
    pub(crate) missing: Vec<MissingPackage>,
    pub(crate) policy: String,
    /// Why `uv pip list` could not read `venv`; every package is then listed as missing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ListedDistribution {
    name: String,
    version: String,
}

/// The directory a survey of `paths` belongs to: the first path's directory, or the current
/// directory when no path is given.
pub(crate) fn project_dir(paths: &[PathBuf]) -> PathBuf {
    let first = paths
        .first()
        .map_or_else(|| PathBuf::from("."), Clone::clone);
    let absolute = std::path::absolute(&first).unwrap_or(first);
    if absolute.is_file() {
        absolute
            .parent()
            .map_or_else(|| absolute.clone(), Path::to_path_buf)
    } else {
        absolute
    }
}

/// The nearest `.venv` holding a `pyvenv.cfg` at or above `start`.
fn find_venv(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .map(|dir| dir.join(".venv"))
        .find(|venv| venv.join("pyvenv.cfg").is_file())
}

/// PEP 503 normalized distribution name: lowercase, with runs of `-`, `_` and `.` as one `-`.
fn normalized(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if matches!(c, '-' | '_' | '.') {
            if !out.ends_with('-') {
                out.push('-');
            }
        } else {
            out.push(c.to_ascii_lowercase());
        }
    }
    out
}

fn list_distributions(venv: &Path) -> Result<BTreeMap<String, String>> {
    let output = Command::new("uv")
        .args(["pip", "list", "--format", "json", "--python"])
        .arg(venv)
        .output()
        .map_err(|err| {
            anyhow!("failed to invoke uv pip list: {err}; install uv so it is on PATH")
        })?;
    if !output.status.success() {
        bail!(
            "uv pip list {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let listed: Vec<ListedDistribution> =
        serde_json::from_slice(&output.stdout).context("uv pip list printed no package list")?;
    Ok(listed
        .into_iter()
        .map(|d| (normalized(&d.name), d.version))
        .collect())
}

/// Splits `specs` into installed and missing packages for the project at `project`, or `None`
/// when the workflow recommends no package.
pub(crate) fn inventory(specs: &[PackageSpec], project: &Path) -> Option<WorkflowPackages> {
    if specs.is_empty() {
        return None;
    }
    let venv = find_venv(project);
    let (distributions, error) = match venv.as_deref().map(list_distributions) {
        Some(Ok(listed)) => (listed, None),
        Some(Err(err)) => (BTreeMap::new(), Some(format!("{err:#}"))),
        None => (BTreeMap::new(), None),
    };
    let mut installed = Vec::new();
    let mut missing = Vec::new();
    for spec in specs {
        match distributions.get(&normalized(&spec.package)) {
            Some(version) => installed.push(InstalledPackage {
                package: spec.package.clone(),
                import: spec.import.clone(),
                version: version.clone(),
                purpose: spec.purpose.clone(),
            }),
            None => missing.push(MissingPackage {
                package: spec.package.clone(),
                import: spec.import.clone(),
                purpose: spec.purpose.clone(),
            }),
        }
    }
    Some(WorkflowPackages {
        venv: venv.map(|v| v.display().to_string()),
        installed,
        missing,
        policy: MISSING_PACKAGE_POLICY.to_owned(),
        error,
    })
}
