//! Stdio JSON-RPC 2.0 MCP server for `xpo` exposing `workflow_survey`, `audit_project`,
//! `quest_plan`, and `workflow_catalog`.

use std::io::{self, BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::str::FromStr as _;

use anyhow::Result;
use serde_json::{Value, json};

use crate::audit::audit_project;
use crate::catalog::{Catalog, WorkflowKind};
use crate::ledger::survey_workflow;
use crate::quest::plan_quest;

/// Runs the line-delimited JSON-RPC 2.0 MCP server on stdin/stdout.
pub(crate) fn run_mcp_server() -> Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    for line in stdin.lock().lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("parse error: {err}") }
                });
                writeln!(out, "{}", serde_json::to_string(&resp)?)?;
                out.flush()?;
                continue;
            }
        };

        let Some(id) = req.get("id").cloned() else {
            continue;
        };
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        let resp = match handle_request(method, &params) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(err) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32603, "message": err.to_string() }
            }),
        };
        writeln!(out, "{}", serde_json::to_string(&resp)?)?;
        out.flush()?;
    }
    Ok(())
}

fn handle_request(method: &str, params: &Value) -> Result<Value> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": "xpo",
                "version": env!("CARGO_PKG_VERSION"),
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions() })),
        "tools/call" => handle_tool_call(params),
        other => anyhow::bail!("xpo-mcp: unsupported method '{other}'"),
    }
}

fn tool_definitions() -> Value {
    let readonly = json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    });
    let workflow_enum: Vec<&str> = WorkflowKind::ALL.iter().map(|w| w.as_str()).collect();
    json!([
        {
            "name": "workflow_survey",
            "description": "Survey Python paths against one of the 6 xpo domain workflows without mutating the ledger.",
            "annotations": readonly,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workflow": { "type": "string", "enum": workflow_enum },
                    "paths": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["workflow", "paths"]
            }
        },
        {
            "name": "audit_project",
            "description": "Run unified cross-tool audit composing xpd check, all 6 workflow surveys, and open SQLite ledger debt.",
            "annotations": readonly,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "paths": { "type": "array", "items": { "type": "string" } },
                    "db": { "type": "string" }
                }
            }
        },
        {
            "name": "quest_plan",
            "description": "Route a plain-language analysis goal across xpd, xpo, and xpv with executable commands.",
            "annotations": readonly,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "goal": { "type": "string" },
                    "paths": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["goal"]
            }
        },
        {
            "name": "workflow_catalog",
            "description": "Read embedded facts, questions, and playbooks for xpo analysis workflows.",
            "annotations": readonly,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workflow": { "type": "string" }
                }
            }
        }
    ])
}

fn handle_tool_call(params: &Value) -> Result<Value> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("xpo-mcp: tools/call missing tool name"))?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let text = match name {
        "workflow_survey" => call_workflow_survey(&args)?,
        "audit_project" => call_audit_project(&args)?,
        "quest_plan" => call_quest_plan(&args)?,
        "workflow_catalog" => call_workflow_catalog(&args)?,
        other => anyhow::bail!("xpo-mcp: unknown tool '{other}'"),
    };

    Ok(json!({
        "content": [{ "type": "text", "text": text }]
    }))
}

fn call_workflow_survey(args: &Value) -> Result<String> {
    let wf_str = args
        .get("workflow")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("xpo-mcp: workflow_survey requires `workflow`"))?;
    let wf = WorkflowKind::from_str(wf_str)?;
    let paths = parse_path_list(args, "paths")?;
    Ok(serde_json::to_string_pretty(&survey_workflow(wf, &paths)?)?)
}

fn call_audit_project(args: &Value) -> Result<String> {
    let paths = parse_path_list(args, "paths")?;
    let db = args
        .get("db")
        .and_then(Value::as_str)
        .unwrap_or(".xpo/ledger.sqlite");
    Ok(serde_json::to_string_pretty(&audit_project(
        &paths,
        Path::new(db),
    )?)?)
}

fn call_quest_plan(args: &Value) -> Result<String> {
    let goal = args
        .get("goal")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("xpo-mcp: quest_plan requires `goal`"))?;
    let paths = parse_path_list(args, "paths")?;
    Ok(serde_json::to_string_pretty(&plan_quest(goal, &paths))?)
}

fn call_workflow_catalog(args: &Value) -> Result<String> {
    let catalog = Catalog::load()?;
    if let Some(wf_str) = args.get("workflow").and_then(Value::as_str) {
        let wf = WorkflowKind::from_str(wf_str)?;
        Ok(serde_json::to_string_pretty(catalog.workflow(wf))?)
    } else {
        Ok(serde_json::to_string_pretty(catalog)?)
    }
}

fn parse_path_list(args: &Value, key: &str) -> Result<Vec<PathBuf>> {
    let Some(raw) = args.get(key) else {
        return Ok(Vec::new());
    };
    let arr = raw
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("xpo-mcp: `{key}` must be an array of path strings"))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("xpo-mcp: `{key}` entries must be strings"))?;
        out.push(PathBuf::from(s));
    }
    Ok(out)
}
