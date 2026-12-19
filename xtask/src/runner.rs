use std::env;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use anyhow::{Context, Result, bail};

pub(crate) fn command(program: impl AsRef<OsStr>, dir: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(dir);
    cmd
}

pub(crate) fn clean_git_env(cmd: &mut Command) -> &mut Command {
    for (key, _) in env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            cmd.env_remove(key);
        }
    }
    cmd
}

pub(crate) fn repo_root() -> Result<PathBuf> {
    if let Some(manifest_dir) = env::var_os("CARGO_MANIFEST_DIR")
        && let Some(root) = Path::new(&manifest_dir).parent()
        && is_workspace_root(root)
    {
        return Ok(root.to_path_buf());
    }

    let cwd = env::current_dir().context("failed to read current working directory")?;
    for dir in cwd.ancestors() {
        if is_workspace_root(dir) {
            return Ok(dir.to_path_buf());
        }
    }

    bail!("workspace Cargo.toml not found from {}", cwd.display())
}

fn is_workspace_root(dir: &Path) -> bool {
    dir.join("Cargo.toml").is_file() && dir.join("xtask/Cargo.toml").is_file()
}

pub(crate) fn run(cmd: &mut Command) -> Result<()> {
    let display = display_command(cmd);
    let status = cmd
        .status()
        .with_context(|| format!("failed to spawn `{display}`"))?;
    if !status.success() {
        bail!("`{display}` exited with {status}");
    }
    Ok(())
}

pub(crate) fn run_captured(cmd: &mut Command) -> Result<Output> {
    let display = display_command(cmd);
    let output = cmd
        .output()
        .with_context(|| format!("failed to spawn `{display}`"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        if detail.is_empty() {
            bail!("`{display}` exited with {}", output.status);
        }
        bail!("`{display}` exited with {}: {detail}", output.status);
    }
    Ok(output)
}

fn display_command(cmd: &Command) -> String {
    let mut parts = Vec::new();
    parts.push(cmd.get_program().to_string_lossy().into_owned());
    for arg in cmd.get_args() {
        parts.push(arg.to_string_lossy().into_owned());
    }
    parts.join(" ")
}
