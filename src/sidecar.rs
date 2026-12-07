//! Exports `xpa`'s 7 analysis playbooks and 6 domain workflow catalogs as a `schema_version: 2`
//! sidecar index JSON consumable by `xpd find --index` and `$XDG_DATA_HOME/xpd/indexes.d/`.

use std::fs;
use std::io::Write as _;

use anyhow::{Context as _, Result};
use serde::Serialize;

use crate::catalog::Catalog;
use crate::cli::SidecarArgs;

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

/// Builds the full `xpa` sidecar index JSON string.
pub fn build_sidecar_json() -> Result<String> {
    let catalog = Catalog::load()?;
    let mut entries = Vec::with_capacity(catalog.playbooks.len() + catalog.workflows.len());
    for pb in &catalog.playbooks {
        entries.push(SidecarEntry {
            kind: "recipe",
            package: "xpa",
            name: format!("xpa/recipe/{}", pb.slug),
            summary: format!("{} — {}", pb.title, pb.summary),
            parameters: Vec::new(),
            members: Vec::new(),
            rules: Vec::new(),
        });
    }
    for wf in &catalog.workflows {
        entries.push(SidecarEntry {
            kind: "recipe",
            package: "xpa",
            name: format!("xpa/workflow/{}", wf.slug),
            summary: format!("xpa workflow {} — {}", wf.slug, wf.summary),
            parameters: Vec::new(),
            members: Vec::new(),
            rules: wf.questions.iter().map(|q| q.id.clone()).collect(),
        });
    }
    let index = SidecarIndex {
        schema_version: 2,
        package: "xpa",
        version: env!("CARGO_PKG_VERSION"),
        entries,
    };
    serde_json::to_string_pretty(&index).context("xpa-sidecar: failed to serialize sidecar JSON")
}

/// Runs `xpa sidecar`.
pub fn run_sidecar(args: &SidecarArgs) -> Result<()> {
    let json = build_sidecar_json()?;
    if let Some(path) = &args.out {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, &json)
            .with_context(|| format!("xpa-sidecar: failed to write {}", path.display()))?;
    } else {
        let mut out = anstream::stdout().lock();
        writeln!(out, "{json}")?;
    }
    Ok(())
}
