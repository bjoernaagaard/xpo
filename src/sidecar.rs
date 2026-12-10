//! Exports `xpo`'s 7 analysis playbooks and 6 domain workflow catalogs as a `schema_version: 2`
//! sidecar index JSON consumable by `xpd find --index` and `$XDG_DATA_HOME/xpd/indexes.d/`.

use std::fs;
use std::path::Path;

use anyhow::{Context as _, Result};
use serde::Serialize;

use crate::catalog::{Catalog, ensure_parent_dir};

#[derive(Debug, Serialize)]
struct SidecarEntry {
    kind: &'static str,
    package: &'static str,
    name: String,
    summary: String,
    parameters: Vec<String>,
    members: Vec<String>,
    rules: Vec<String>,
}

#[derive(Debug, Serialize)]
struct SidecarIndex {
    schema_version: u32,
    package: &'static str,
    version: &'static str,
    entries: Vec<SidecarEntry>,
}

/// Builds the full `xpo` sidecar index JSON string.
pub(crate) fn build_sidecar_json() -> Result<String> {
    serde_json::to_string_pretty(&build_sidecar_index()?)
        .context("xpo-sidecar: failed to serialize sidecar JSON")
}

fn build_sidecar_index() -> Result<SidecarIndex> {
    let catalog = Catalog::load()?;
    let mut entries = Vec::with_capacity(catalog.playbooks.len() + catalog.workflows.len());
    for pb in &catalog.playbooks {
        entries.push(SidecarEntry {
            kind: "recipe",
            package: "xpo",
            name: format!("xpo/recipe/{}", pb.slug),
            summary: format!("{} — {}", pb.title, pb.summary),
            parameters: Vec::new(),
            members: Vec::new(),
            rules: Vec::new(),
        });
    }
    for wf in &catalog.workflows {
        entries.push(SidecarEntry {
            kind: "recipe",
            package: "xpo",
            name: format!("xpo/workflow/{}", wf.slug),
            summary: format!("xpo workflow {} — {}", wf.slug, wf.summary),
            parameters: Vec::new(),
            members: Vec::new(),
            rules: wf.questions.iter().map(|q| q.id.clone()).collect(),
        });
    }
    Ok(SidecarIndex {
        schema_version: 2,
        package: "xpo",
        version: env!("CARGO_PKG_VERSION"),
        entries,
    })
}

/// Writes the `xpo` sidecar index JSON to `path`, creating parent directories when needed,
/// and returns the number of entries written.
pub(crate) fn write_sidecar_file(path: &Path) -> Result<usize> {
    let index = build_sidecar_index()?;
    let json = serde_json::to_string_pretty(&index)
        .context("xpo-sidecar: failed to serialize sidecar JSON")?;
    ensure_parent_dir(path)?;
    fs::write(path, &json)
        .with_context(|| format!("xpo-sidecar: failed to write {}", path.display()))?;
    Ok(index.entries.len())
}
