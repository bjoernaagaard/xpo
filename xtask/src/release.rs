use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::Stdio;

use anyhow::{Context, Result, bail};

use crate::runner;

#[cfg(target_os = "linux")]
const LINUX_TARGETS: &[(&str, &str)] = &[
    ("x86_64-unknown-linux-gnu", "2014"),
    ("aarch64-unknown-linux-gnu", "2014"),
    ("x86_64-unknown-linux-musl", "musllinux_1_2"),
    ("aarch64-unknown-linux-musl", "musllinux_1_2"),
];

#[cfg(any(target_os = "linux", target_os = "macos"))]
const MATURIN_SPEC: &str = "maturin==1.16.0";
#[cfg(target_os = "linux")]
const ZIGLANG_SPEC: &str = "ziglang==0.17.1";
#[cfg(target_os = "linux")]
const PATCHELF_SPEC: &str = "patchelf==0.19.3.0";

const MCP_META: &str = r#"{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"release-smoke","version":"1.0"},"io.modelcontextprotocol/clientCapabilities":{}}"#;
const MCP_REQUIRED_TOKENS: &[&str] = &["2026-07-28", "workflow_survey", "workflow_start"];

pub(crate) fn build_dist(root: &Path) -> Result<()> {
    let dist_dir = root.join("dist");
    match fs::remove_dir_all(&dist_dir) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err).with_context(|| format!("failed to clean {}", dist_dir.display()));
        }
    }
    fs::create_dir_all(&dist_dir)
        .with_context(|| format!("failed to create {}", dist_dir.display()))?;

    build_platform_artifacts(root)
}

#[cfg(target_os = "linux")]
fn build_platform_artifacts(root: &Path) -> Result<()> {
    for &(target, manylinux) in LINUX_TARGETS {
        runner::run(runner::command("rustup", root).args(["target", "add", target]))?;
        runner::run(
            runner::command("uv", root)
                .args([
                    "run",
                    "--no-project",
                    "--isolated",
                    "--with",
                    MATURIN_SPEC,
                    "--with",
                    ZIGLANG_SPEC,
                    "--with",
                    PATCHELF_SPEC,
                    "--",
                    "sh",
                    "-c",
                    r#"CARGO_ZIGBUILD_PYTHON_PATH="$(command -v python)" maturin build --release --zig --target "$1" --manylinux "$2" --out dist"#,
                    "sh",
                    target,
                    manylinux,
                ])
                .env("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS", "")
                .env("CARGO_BUILD_RUSTFLAGS", "")
                .env("RUSTFLAGS", ""),
        )?;
    }

    runner::run(runner::command("uvx", root).args([
        "--from",
        MATURIN_SPEC,
        "maturin",
        "sdist",
        "--out",
        "dist",
    ]))
}

#[cfg(target_os = "macos")]
fn build_platform_artifacts(root: &Path) -> Result<()> {
    runner::run(
        runner::command("uvx", root)
            .args([
                "--from",
                MATURIN_SPEC,
                "maturin",
                "build",
                "--release",
                "--out",
                "dist",
            ])
            .env("MACOSX_DEPLOYMENT_TARGET", "11.0"),
    )
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn build_platform_artifacts(_root: &Path) -> Result<()> {
    bail!("release dist builds are supported only on Linux and macOS hosts");
}

pub(crate) fn smoke_wheel(root: &Path) -> Result<()> {
    let venv = tempfile::tempdir().context("failed to create temporary smoke-test venv")?;
    let venv_path = venv.path();
    let venv_python = venv_path.join("bin/python");
    let xpo_bin = venv_path.join("bin/xpo");

    runner::run(
        runner::command("uv", root)
            .args(["venv", "-q"])
            .arg(venv_path),
    )?;
    runner::run(
        runner::command("uv", root)
            .args(["pip", "install", "-q", "--python"])
            .arg(&venv_python)
            .args(["--no-index", "--find-links", "dist", "--no-deps", "xpo"]),
    )?;

    runner::run_captured(runner::command(&xpo_bin, root).args(["commands", "--format", "json"]))?;
    runner::run_captured(runner::command(&xpo_bin, root).args(["catalog", "--format", "json"]))?;

    let mut child = runner::command(&xpo_bin, root)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to spawn `{} mcp`", xpo_bin.display()))?;

    let payload = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"server/discover\",\"params\":{{\"_meta\":{MCP_META}}}}}\n\
         {{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\",\"params\":{{\"_meta\":{MCP_META}}}}}\n"
    );
    {
        let mut stdin = child
            .stdin
            .take()
            .context("xpo mcp child process has no stdin handle")?;
        stdin
            .write_all(payload.as_bytes())
            .context("failed to write JSON-RPC probe to xpo mcp")?;
    }

    let output = child
        .wait_with_output()
        .context("failed waiting for xpo mcp smoke probe")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("xpo mcp exited with {}: {}", output.status, stderr.trim());
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    for token in MCP_REQUIRED_TOKENS {
        if !stdout.contains(token) {
            bail!("release smoke: MCP output lacks {token}");
        }
    }

    Ok(())
}
