//! Launcher for the published `xpd` CLI: `uvx xpd@latest`, or the one executable in `XPD_BIN`.
//!
//! `xpo` composes `xpd` over its CLI JSON only: `check --format json` for `audit` and the
//! data-prep survey, and `catalog --category data --format json` to pick data-prep rules.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, Result, anyhow, bail};
use serde::Deserialize;
use serde_json::Value;

/// Published scanner launched when `XPD_BIN` is unset, as separate `uvx` arguments.
pub(crate) const XPD_LATEST: &str = "xpd@latest";

/// How `xpo` launches `xpd`.
#[derive(Debug, Clone)]
pub(crate) struct Launcher {
    /// Program launched: `uvx`, or the single executable path given in `XPD_BIN`.
    pub(crate) program: PathBuf,
    /// Separate arguments placed before the subcommand: `["xpd@latest"]` for `uvx`.
    pub(crate) args: Vec<String>,
    /// Whether `XPD_BIN` chose the program.
    pub(crate) overridden: bool,
}

impl Launcher {
    /// Reads `XPD_BIN`. A bare name or empty `XPD_BIN` is refused rather than looked up on
    /// `PATH`; the error carries the value as given.
    pub(crate) fn from_env() -> Result<Self, String> {
        match std::env::var_os("XPD_BIN").map(PathBuf::from) {
            None => Ok(Self {
                program: PathBuf::from("uvx"),
                args: vec![XPD_LATEST.to_owned()],
                overridden: false,
            }),
            Some(path) if path.parent().is_some_and(|dir| !dir.as_os_str().is_empty()) => {
                Ok(Self {
                    program: path,
                    args: Vec::new(),
                    overridden: true,
                })
            }
            Some(path) => Err(path.display().to_string()),
        }
    }

    /// A command that runs `xpd <subcommand>`.
    pub(crate) fn command(&self, subcommand: &str) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args(&self.args).arg(subcommand);
        cmd
    }

    /// The launch prefix as one line, such as `uvx xpd@latest`.
    pub(crate) fn shown(&self) -> String {
        std::iter::once(self.program.display().to_string())
            .chain(self.args.iter().cloned())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// What to change when the launch itself fails.
    pub(crate) const fn hint(&self) -> &'static str {
        if self.overridden {
            "check the XPD_BIN executable path"
        } else {
            "install uv so uvx is on PATH, or set XPD_BIN to the path of an xpd executable"
        }
    }
}

/// One rule from `xpd catalog --format json`.
#[derive(Debug, Deserialize)]
struct CatalogRule {
    package: String,
    rule: String,
    #[serde(default)]
    url: Option<String>,
}

/// Rules in one `xpd catalog --category` listing, keyed by `(package, rule)` with their doc URL.
pub(crate) type RuleUrls = BTreeMap<(String, String), Option<String>>;

/// Lists the rules `xpd catalog --category <category>` publishes, with the project's own rules
/// read from `project` as `xpd` reads them.
pub(crate) fn category_rules(
    launcher: &Launcher,
    category: &str,
    project: &Path,
) -> Result<RuleUrls> {
    let shown = launcher.shown();
    let output = launcher
        .command("catalog")
        .args(["--category", category, "--format", "json"])
        .current_dir(project)
        .output()
        .map_err(|err| {
            anyhow!(
                "failed to invoke {shown} catalog: {err}; {}",
                launcher.hint()
            )
        })?;
    if !output.status.success() {
        bail!(
            "{shown} catalog {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let rules: Vec<CatalogRule> = serde_json::from_slice(&output.stdout)
        .with_context(|| format!("{shown} catalog printed no rule list"))?;
    Ok(rules
        .into_iter()
        .map(|r| ((r.package, r.rule), r.url))
        .collect())
}

/// A refused `xpd check` run: the message and the exit code, when the process ran.
#[derive(Debug)]
pub(crate) struct CheckError {
    pub(crate) exit_code: Option<i32>,
    pub(crate) message: String,
}

/// Runs `xpd check <paths> --format json` and returns the exit code and its `issues`.
///
/// Exit 1 without any issue, any other exit code, or anything but an `issues` array of objects is
/// refused, so a broken scanner never reads as a clean one.
pub(crate) fn check(
    launcher: &Launcher,
    paths: &[PathBuf],
) -> Result<(Option<i32>, Vec<Value>), CheckError> {
    let shown = launcher.shown();
    let output = launcher
        .command("check")
        .args(paths)
        .args(["--format", "json"])
        .output()
        .map_err(|err| CheckError {
            exit_code: None,
            message: format!("failed to invoke {shown}: {err}; {}", launcher.hint()),
        })?;
    let parsed = serde_json::from_slice::<Value>(&output.stdout);
    let issues = parsed
        .as_ref()
        .ok()
        .and_then(|v| v.get("issues"))
        .and_then(Value::as_array);
    let exit_code = output.status.code();
    match issues {
        Some(items)
            if items.iter().all(Value::is_object)
                && (exit_code == Some(0) || (exit_code == Some(1) && !items.is_empty())) =>
        {
            Ok((exit_code, items.clone()))
        }
        _ => Err(CheckError {
            exit_code,
            message: format!(
                "{shown} {}: {}: {}",
                output.status,
                parsed.as_ref().err().map_or_else(
                    || "invalid issues envelope or status".to_owned(),
                    ToString::to_string
                ),
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        }),
    }
}

/// Runs `xpd map <paths> --format json` and returns its `pipelines`, the step-to-column map of
/// each step pipeline, verbatim.
pub(crate) fn pipelines(launcher: &Launcher, paths: &[PathBuf]) -> Result<Vec<Value>> {
    let shown = launcher.shown();
    let output = launcher
        .command("map")
        .args(paths)
        .args(["--format", "json"])
        .output()
        .map_err(|err| anyhow!("failed to invoke {shown} map: {err}; {}", launcher.hint()))?;
    if !output.status.success() {
        bail!(
            "{shown} map {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let map: Value = serde_json::from_slice(&output.stdout)
        .with_context(|| format!("{shown} map printed no JSON"))?;
    match map.get("pipelines").and_then(Value::as_array) {
        Some(pipelines) if pipelines.iter().all(Value::is_object) => Ok(pipelines.clone()),
        _ => bail!("{shown} map printed no pipelines array; xpo needs xpd 12.1.0 or later"),
    }
}
