use std::ffi::OsString;
use std::fmt;
use std::io::{self, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use serde::Deserialize;

use crate::runner;

const RUFF_SPEC: &str = "ruff==0.17.7";
const TY_SPEC: &str = "ty==1.5.0";
const SCRIPT_HEADER_PATTERN: &str = r"^(#|//) Gap: .+\n(#|//) Upstream: https?://\S+";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub(crate) enum CheckId {
    RustFmt,
    Toml,
    PyRuff,
    PyRuffFormat,
    PyTy,
    ScriptHeaders,
    RustClippy,
    RustDeny,
    RustDoc,
    RustDoctest,
    RustNextest,
    RustSmokeRelease,
    Docs,
    Contract,
    PyAudit,
}

impl fmt::Display for CheckId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = self
            .to_possible_value()
            .expect("every CheckId variant has a clap value");
        f.write_str(value.get_name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Profile {
    PreCommit,
    Ci,
    PrePush,
}

impl Profile {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::PreCommit => "pre-commit",
            Self::Ci => "ci",
            Self::PrePush => "pre-push",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CheckMeta {
    pub(crate) id: CheckId,
    pub(crate) profile: Profile,
    pub(crate) summary: &'static str,
}

pub(crate) const CHECKS: &[CheckMeta] = &[
    CheckMeta {
        id: CheckId::RustFmt,
        profile: Profile::PreCommit,
        summary: "Verify Rust formatting across the workspace",
    },
    CheckMeta {
        id: CheckId::Toml,
        profile: Profile::PreCommit,
        summary: "Lint TOML files with tombi",
    },
    CheckMeta {
        id: CheckId::PyRuff,
        profile: Profile::PreCommit,
        summary: "Lint Python helpers with ruff",
    },
    CheckMeta {
        id: CheckId::PyRuffFormat,
        profile: Profile::PreCommit,
        summary: "Check Python helper formatting with ruff",
    },
    CheckMeta {
        id: CheckId::PyTy,
        profile: Profile::PreCommit,
        summary: "Type-check Python helpers with ty",
    },
    CheckMeta {
        id: CheckId::ScriptHeaders,
        profile: Profile::PreCommit,
        summary: "Verify ADR 0008 Gap/Upstream headers on bespoke scripts",
    },
    CheckMeta {
        id: CheckId::RustClippy,
        profile: Profile::PreCommit,
        summary: "Run clippy across the workspace with warnings denied",
    },
    CheckMeta {
        id: CheckId::RustDeny,
        profile: Profile::Ci,
        summary: "Audit dependencies, advisories, and licenses with cargo-deny",
    },
    CheckMeta {
        id: CheckId::RustDoc,
        profile: Profile::Ci,
        summary: "Build rustdoc without dependencies and deny warnings",
    },
    CheckMeta {
        id: CheckId::RustDoctest,
        profile: Profile::Ci,
        summary: "Run Rust documentation tests",
    },
    CheckMeta {
        id: CheckId::RustNextest,
        profile: Profile::Ci,
        summary: "Run the workspace test suite with cargo-nextest",
    },
    CheckMeta {
        id: CheckId::RustSmokeRelease,
        profile: Profile::Ci,
        summary: "Run the release-mode smoke integration tests",
    },
    CheckMeta {
        id: CheckId::Docs,
        profile: Profile::Ci,
        summary: "Install website dependencies and build documentation",
    },
    CheckMeta {
        id: CheckId::Contract,
        profile: Profile::Ci,
        summary: "Verify xpd and xpv companion CLI/MCP contracts",
    },
    CheckMeta {
        id: CheckId::PyAudit,
        profile: Profile::PrePush,
        summary: "Audit changed Python helpers with xpd against origin/main",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TreeScope {
    Worktree,
    IndexSnapshot,
}

struct CheckContext<'a> {
    repo_root: &'a Path,
    work_dir: &'a Path,
    target_dir: Option<PathBuf>,
    scope: TreeScope,
}

#[derive(Debug, Deserialize)]
struct CargoMetadata {
    target_directory: PathBuf,
}

#[derive(Debug, Deserialize)]
struct CargoMessage {
    reason: String,
    #[serde(default)]
    target: Option<CargoTarget>,
    #[serde(default)]
    executable: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
struct CargoTarget {
    name: String,
}

pub(crate) fn select_checks(profile: Profile, only: &[CheckId], skip: &[CheckId]) -> Vec<CheckId> {
    CHECKS
        .iter()
        .filter(|meta| {
            let included = if only.is_empty() {
                meta.profile <= profile
            } else {
                only.contains(&meta.id)
            };
            included && !skip.contains(&meta.id)
        })
        .map(|meta| meta.id)
        .collect()
}

pub(crate) fn run_checks(root: &Path, checks: &[CheckId]) -> Result<()> {
    let ctx = CheckContext {
        repo_root: root,
        work_dir: root,
        target_dir: None,
        scope: TreeScope::Worktree,
    };
    run_checks_in(&ctx, checks)
}

pub(crate) fn run_pre_commit(work_dir: &Path, repo_root_override: Option<&Path>) -> Result<()> {
    let selected = select_checks(Profile::PreCommit, &[], &[]);
    if let Some(repo_root) = repo_root_override {
        let ctx = CheckContext {
            repo_root,
            work_dir,
            target_dir: None,
            scope: TreeScope::IndexSnapshot,
        };
        return run_checks_in(&ctx, &selected);
    }

    if !needs_index_snapshot(work_dir)? {
        return run_checks(work_dir, &selected);
    }

    let snapshot = tempfile::tempdir().context("failed to create staged index snapshot")?;
    let mut prefix = OsString::from("--prefix=");
    prefix.push(snapshot.path());
    prefix.push("/");
    let mut checkout = runner::command("git", work_dir);
    checkout
        .args(["checkout-index", "--all", "--force"])
        .arg(prefix);
    runner::run(&mut checkout)?;

    let target_dir = cargo_target_directory(work_dir)?;
    let ctx = CheckContext {
        repo_root: work_dir,
        work_dir: snapshot.path(),
        target_dir: Some(target_dir),
        scope: TreeScope::IndexSnapshot,
    };
    run_checks_in(&ctx, &selected)
}

pub(crate) fn run_one(root: &Path, check: CheckId) -> Result<()> {
    let ctx = CheckContext {
        repo_root: root,
        work_dir: root,
        target_dir: None,
        scope: TreeScope::Worktree,
    };
    run_one_in(&ctx, check)
}

fn run_checks_in(ctx: &CheckContext<'_>, checks: &[CheckId]) -> Result<()> {
    for &check in checks {
        writeln!(io::stderr(), "==> {check}")?;
        run_one_in(ctx, check)?;
    }
    Ok(())
}

fn run_one_in(ctx: &CheckContext<'_>, check: CheckId) -> Result<()> {
    let dir = ctx.work_dir;
    match check {
        CheckId::RustFmt => {
            runner::run(runner::command("cargo", dir).args(["fmt", "--all", "--", "--check"]))
        }
        CheckId::Toml => runner::run(runner::command("tombi", dir).arg("lint")),
        CheckId::PyRuff => runner::run(runner::command("uvx", dir).args([
            RUFF_SPEC,
            "check",
            "--force-exclude",
            "py",
        ])),
        CheckId::PyRuffFormat => runner::run(runner::command("uvx", dir).args([
            RUFF_SPEC,
            "format",
            "--force-exclude",
            "--check",
            "py",
        ])),
        CheckId::PyTy => runner::run(runner::command("uvx", dir).args([TY_SPEC, "check", "py"])),
        CheckId::ScriptHeaders => check_script_headers(ctx),
        CheckId::RustClippy => {
            let mut cmd = runner::command("cargo", dir);
            cmd.args([
                "clippy",
                "--workspace",
                "--all-targets",
                "--all-features",
                "--",
                "-D",
                "warnings",
            ]);
            if let Some(target_dir) = &ctx.target_dir {
                cmd.env("CARGO_TARGET_DIR", target_dir);
            }
            runner::run(&mut cmd)
        }
        CheckId::RustDeny => runner::run(runner::command("cargo", dir).args([
            "deny",
            "--locked",
            "--workspace",
            "check",
        ])),
        CheckId::RustDoc => runner::run(
            runner::command("cargo", dir)
                .args(["doc", "--no-deps", "--quiet"])
                .env("RUSTDOCFLAGS", "-D warnings"),
        ),
        CheckId::RustDoctest => {
            let mut cmd = runner::command("cargo", dir);
            cmd.args(["test", "--doc", "--quiet"]);
            runner::clean_git_env(&mut cmd);
            runner::run(&mut cmd)
        }
        CheckId::RustNextest => {
            let mut cmd = runner::command("cargo", dir);
            cmd.args(["nextest", "run", "--workspace"]);
            runner::clean_git_env(&mut cmd);
            runner::run(&mut cmd)
        }
        CheckId::RustSmokeRelease => {
            let mut cmd = runner::command("cargo", dir);
            cmd.args(["nextest", "run", "--release", "--test", "smoke"]);
            runner::clean_git_env(&mut cmd);
            runner::run(&mut cmd)
        }
        CheckId::Docs => {
            runner::run(runner::command("npm", dir).args(["ci", "--prefix", "website"]))?;
            runner::run(runner::command("npm", dir).args(["run", "build", "--prefix", "website"]))
        }
        CheckId::Contract => run_contract(ctx),
        CheckId::PyAudit => {
            let mut cmd = runner::command("uvx", dir);
            cmd.args(["xpd@latest", "audit", "py", "--since", "origin/main"]);
            runner::clean_git_env(&mut cmd);
            runner::run(&mut cmd)
        }
    }
}

pub(crate) fn run_fix(root: &Path) -> Result<()> {
    writeln!(io::stderr(), "==> cargo fmt --all")?;
    runner::run(runner::command("cargo", root).args(["fmt", "--all"]))?;

    writeln!(io::stderr(), "==> ruff check --fix")?;
    runner::run(runner::command("uvx", root).args([
        RUFF_SPEC,
        "check",
        "--force-exclude",
        "--fix",
        "py",
    ]))?;

    writeln!(io::stderr(), "==> ruff format")?;
    runner::run(runner::command("uvx", root).args([RUFF_SPEC, "format", "--force-exclude", "py"]))
}

pub(crate) fn print_catalog() -> Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{:<20} {:<12} SUMMARY", "ID", "PROFILE")?;
    for meta in CHECKS {
        let id = meta.id.to_string();
        writeln!(
            out,
            "{id:<20} {:<12} {}",
            meta.profile.as_str(),
            meta.summary
        )?;
    }
    Ok(())
}

fn needs_index_snapshot(root: &Path) -> Result<bool> {
    let unstaged = runner::command("git", root)
        .args(["diff", "--quiet"])
        .status()
        .context("failed to run `git diff --quiet`")?;
    match unstaged.code() {
        Some(0) => {}
        Some(1) => return Ok(true),
        _ => bail!("`git diff --quiet` exited with {unstaged}"),
    }

    let untracked = runner::run_captured(runner::command("git", root).args([
        "ls-files",
        "-z",
        "--others",
        "--exclude-standard",
    ]))?;
    Ok(!untracked.stdout.is_empty())
}

fn cargo_target_directory(root: &Path) -> Result<PathBuf> {
    let output = runner::run_captured(runner::command("cargo", root).args([
        "metadata",
        "--format-version=1",
        "--no-deps",
    ]))?;
    let metadata: CargoMetadata =
        serde_json::from_slice(&output.stdout).context("failed to parse `cargo metadata` JSON")?;
    Ok(metadata.target_directory)
}

fn build_xpo_binary(dir: &Path) -> Result<PathBuf> {
    let output = runner::command("cargo", dir)
        .args([
            "build",
            "--locked",
            "--quiet",
            "--bin",
            "xpo",
            "--message-format=json-render-diagnostics",
        ])
        .stderr(Stdio::inherit())
        .output()
        .context("failed to spawn `cargo build --bin xpo`")?;
    if !output.status.success() {
        bail!("`cargo build --bin xpo` exited with {}", output.status);
    }

    for line in output.stdout.split(|&byte| byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let message: CargoMessage = serde_json::from_slice(line)
            .context("failed to parse Cargo compiler-artifact JSON message")?;
        if message.reason == "compiler-artifact"
            && message
                .target
                .as_ref()
                .is_some_and(|target| target.name == "xpo")
            && let Some(executable) = message.executable
        {
            return Ok(executable);
        }
    }

    bail!("Cargo reported no xpo executable")
}

fn run_contract(ctx: &CheckContext<'_>) -> Result<()> {
    let bin = build_xpo_binary(ctx.work_dir)?;
    let mut cmd = runner::command(ctx.work_dir.join("scripts/contract"), ctx.work_dir);
    cmd.env("XPO_BIN", &bin);
    runner::clean_git_env(&mut cmd);
    runner::run(&mut cmd)
}

fn check_script_headers(ctx: &CheckContext<'_>) -> Result<()> {
    let mut ls_files = runner::command("git", ctx.repo_root);
    ls_files.args(["ls-files", "-z", "--cached"]);
    if ctx.scope == TreeScope::Worktree {
        ls_files.args(["--others", "--exclude-standard"]);
    }
    ls_files.args(["--", "scripts", "website/scripts"]);
    let listed = runner::run_captured(&mut ls_files)?;
    let files = parse_nul_paths(&listed.stdout);
    if files.is_empty() {
        return Ok(());
    }

    let output = runner::command("rg", ctx.work_dir)
        .args([
            "--no-config",
            "-U",
            "--files-without-match",
            SCRIPT_HEADER_PATTERN,
            "--",
        ])
        .args(&files)
        .output()
        .context("failed to spawn `rg` for script header check")?;

    match output.status.code() {
        Some(1) => Ok(()),
        Some(0) => {
            let missing = String::from_utf8_lossy(&output.stdout);
            bail!(
                "scripts missing ADR 0008 Gap/Upstream header:\n{}",
                missing.trim_end()
            );
        }
        _ => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!(
                "`rg` script header check exited with {}: {}",
                output.status,
                stderr.trim()
            );
        }
    }
}

fn parse_nul_paths(bytes: &[u8]) -> Vec<OsString> {
    bytes
        .split(|&byte| byte == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| OsString::from_vec(entry.to_vec()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_covers_all_variants() {
        let variants = CheckId::value_variants();
        assert_eq!(
            CHECKS.len(),
            variants.len(),
            "CHECKS table must cover every CheckId variant"
        );
        for &variant in variants {
            assert!(
                CHECKS.iter().any(|meta| meta.id == variant),
                "missing CHECKS entry for {variant:?}"
            );
        }
    }

    #[test]
    fn select_checks_boundary_table() {
        struct Case<'a> {
            name: &'a str,
            profile: Profile,
            only: &'a [CheckId],
            skip: &'a [CheckId],
            want: &'a [CheckId],
        }

        let cases = [
            Case {
                name: "pre-commit selects fast checks in canonical order",
                profile: Profile::PreCommit,
                only: &[],
                skip: &[],
                want: &[
                    CheckId::RustFmt,
                    CheckId::Toml,
                    CheckId::PyRuff,
                    CheckId::PyRuffFormat,
                    CheckId::PyTy,
                    CheckId::ScriptHeaders,
                    CheckId::RustClippy,
                ],
            },
            Case {
                name: "ci includes pre-commit and ci checks without py-audit",
                profile: Profile::Ci,
                only: &[],
                skip: &[],
                want: &[
                    CheckId::RustFmt,
                    CheckId::Toml,
                    CheckId::PyRuff,
                    CheckId::PyRuffFormat,
                    CheckId::PyTy,
                    CheckId::ScriptHeaders,
                    CheckId::RustClippy,
                    CheckId::RustDeny,
                    CheckId::RustDoc,
                    CheckId::RustDoctest,
                    CheckId::RustNextest,
                    CheckId::RustSmokeRelease,
                    CheckId::Docs,
                    CheckId::Contract,
                ],
            },
            Case {
                name: "pre-push adds py-audit after ci checks",
                profile: Profile::PrePush,
                only: &[],
                skip: &[],
                want: &[
                    CheckId::RustFmt,
                    CheckId::Toml,
                    CheckId::PyRuff,
                    CheckId::PyRuffFormat,
                    CheckId::PyTy,
                    CheckId::ScriptHeaders,
                    CheckId::RustClippy,
                    CheckId::RustDeny,
                    CheckId::RustDoc,
                    CheckId::RustDoctest,
                    CheckId::RustNextest,
                    CheckId::RustSmokeRelease,
                    CheckId::Docs,
                    CheckId::Contract,
                    CheckId::PyAudit,
                ],
            },
            Case {
                name: "only overrides profile and preserves canonical table order",
                profile: Profile::PreCommit,
                only: &[CheckId::Contract, CheckId::RustFmt, CheckId::Contract],
                skip: &[],
                want: &[CheckId::RustFmt, CheckId::Contract],
            },
            Case {
                name: "skip removes checks from profile selection",
                profile: Profile::PreCommit,
                only: &[],
                skip: &[CheckId::PyRuff, CheckId::PyRuffFormat, CheckId::PyTy],
                want: &[
                    CheckId::RustFmt,
                    CheckId::Toml,
                    CheckId::ScriptHeaders,
                    CheckId::RustClippy,
                ],
            },
            Case {
                name: "skip overrides only when both name the same check",
                profile: Profile::Ci,
                only: &[CheckId::Toml, CheckId::Docs],
                skip: &[CheckId::Docs],
                want: &[CheckId::Toml],
            },
        ];

        for case in cases {
            let got = select_checks(case.profile, case.only, case.skip);
            assert_eq!(got, case.want, "case: {}", case.name);
        }
    }

    #[test]
    fn parse_nul_paths_boundary_table() {
        struct Case<'a> {
            name: &'a str,
            input: &'a [u8],
            want: &'a [&'a str],
        }

        let cases = [
            Case {
                name: "empty output",
                input: b"",
                want: &[],
            },
            Case {
                name: "single path with trailing nul",
                input: b"scripts/contract\0",
                want: &["scripts/contract"],
            },
            Case {
                name: "multiple paths including spaces",
                input: b"scripts/a b.sh\0website/scripts/generate.mjs\0",
                want: &["scripts/a b.sh", "website/scripts/generate.mjs"],
            },
        ];

        for case in cases {
            let got = parse_nul_paths(case.input);
            let want: Vec<OsString> = case.want.iter().map(OsString::from).collect();
            assert_eq!(got, want, "case: {}", case.name);
        }
    }
}
