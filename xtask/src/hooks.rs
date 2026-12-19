use std::io::{self, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::runner;

pub(crate) fn install(root: &Path) -> Result<()> {
    runner::run(runner::command("git", root).args([
        "config",
        "extensions.worktreeConfig",
        "true",
    ]))?;
    runner::run(runner::command("git", root).args([
        "config",
        "--worktree",
        "core.hooksPath",
        ".githooks",
    ]))?;
    runner::run(runner::command("git", root).args([
        "config",
        "--worktree",
        "hook.hk-pre-push.event",
        "",
    ]))?;
    writeln!(
        io::stderr(),
        "Installed worktree Git hooks in .githooks and cleared worktree hk-pre-push event."
    )?;
    Ok(())
}

pub(crate) fn status(root: &Path) -> Result<()> {
    let mut stdout = io::stdout().lock();
    for event in ["pre-commit", "pre-push"] {
        writeln!(stdout, "{event}:")?;
        let output = runner::command("git", root)
            .args(["hook", "list", "--show-scope", event])
            .output()
            .with_context(|| format!("failed to run `git hook list --show-scope {event}`"))?;
        match output.status.code() {
            Some(0) => {
                stdout.write_all(&output.stdout)?;
            }
            Some(1) => {
                writeln!(stdout, "  (none)")?;
            }
            _ => {
                let stderr = String::from_utf8_lossy(&output.stderr);
                bail!(
                    "`git hook list --show-scope {event}` exited with {}: {}",
                    output.status,
                    stderr.trim()
                );
            }
        }
    }
    Ok(())
}
