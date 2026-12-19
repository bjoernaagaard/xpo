mod checks;
mod hooks;
mod release;
mod runner;

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::checks::{CheckId, Profile};

#[derive(Debug, Parser)]
#[command(name = "xtask", about = "Native workspace automation for xpo")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run fast pre-commit checks.
    Check(FilterArgs),
    /// Auto-fix Rust and Python formatting and lint issues.
    Fix,
    /// Run the full CI gate.
    Ci(FilterArgs),
    /// Run the pre-commit hook checks against staged changes.
    PreCommit {
        /// Repository root when invoked from an index snapshot.
        #[arg(long, hide = true)]
        repo_root: Option<PathBuf>,
    },
    /// Run the pre-push hook checks (CI gate plus Python audit).
    PrePush,
    /// Run one or more named checks directly.
    Run {
        #[arg(required = true, value_enum)]
        checks: Vec<CheckId>,
    },
    /// Print the check catalog.
    List,
    /// Run release checks, artifact builds, and wheel smoke tests.
    Release {
        #[arg(default_value_t = ReleaseStage::All, value_enum)]
        stage: ReleaseStage,
    },
    /// Manage repository Git hooks.
    Hooks {
        #[command(subcommand)]
        action: HooksAction,
    },
}

#[derive(Debug, Args)]
struct FilterArgs {
    /// Run only these checks in canonical order.
    #[arg(long, value_enum, value_delimiter = ',', num_args = 1..)]
    only: Vec<CheckId>,

    /// Skip these checks.
    #[arg(long, value_enum, value_delimiter = ',', num_args = 1..)]
    skip: Vec<CheckId>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
enum ReleaseStage {
    #[default]
    All,
    Dist,
    Smoke,
}

#[derive(Debug, Subcommand)]
enum HooksAction {
    /// Configure worktree Git hooks to run .githooks/.
    Install,
    /// Show active Git hooks for pre-commit and pre-push.
    Status,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let root = runner::repo_root()?;

    match cli.command {
        Command::Check(filter) => {
            let selected = checks::select_checks(Profile::PreCommit, &filter.only, &filter.skip);
            checks::run_checks(&root, &selected)
        }
        Command::Fix => checks::run_fix(&root),
        Command::Ci(filter) => {
            let selected = checks::select_checks(Profile::Ci, &filter.only, &filter.skip);
            checks::run_checks(&root, &selected)
        }
        Command::PreCommit { repo_root } => checks::run_pre_commit(&root, repo_root.as_deref()),
        Command::PrePush => {
            let selected = checks::select_checks(Profile::PrePush, &[], &[]);
            checks::run_checks(&root, &selected)
        }
        Command::Run { checks: requested } => checks::run_checks(&root, &requested),
        Command::List => checks::print_catalog(),
        Command::Release { stage } => run_release(&root, stage),
        Command::Hooks { action } => match action {
            HooksAction::Install => hooks::install(&root),
            HooksAction::Status => hooks::status(&root),
        },
    }
}

fn run_release(root: &Path, stage: ReleaseStage) -> Result<()> {
    match stage {
        ReleaseStage::All => {
            writeln!(io::stderr(), "==> {}", CheckId::RustDeny)?;
            checks::run_one(root, CheckId::RustDeny)?;
            writeln!(io::stderr(), "==> release-dist")?;
            release::build_dist(root)?;
            writeln!(io::stderr(), "==> release-smoke")?;
            release::smoke_wheel(root)
        }
        ReleaseStage::Dist => {
            writeln!(io::stderr(), "==> release-dist")?;
            release::build_dist(root)
        }
        ReleaseStage::Smoke => {
            writeln!(io::stderr(), "==> release-smoke")?;
            release::smoke_wheel(root)
        }
    }
}
