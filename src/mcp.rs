//! Stdio JSON-RPC 2.0 MCP server for `xpa` exposing `workflow_survey`, `audit_project`,
//! `quest_plan`, and `workflow_catalog`.

use std::io::{self, BufRead as _, Write as _};
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::{Value, json};

use crate::audit::audit_project;
use crate::catalog::{Catalog, WorkflowKind};
use crate::ledger::survey_workflow;
use crate::quest::plan_quest;

/// Runs the line-delimited JSON-RPC 2.0 MCP server on stdin/stdout.
pub fn run_mcp() -> Result<()> {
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
                "name": "xpa",
                "version": env!("CARGO_PKG_VERSION"),
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions() })),
        "tools/call" => handle_tool_call(params),
        other => anyhow::bail!("xpa-mcp: unsupported method '{other}'"),
    }
}

fn tool_definitions() -> Value {
    let readonly = json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    });
    json!([
        {
            "name": "workflow_survey",
            "description": "Survey Python paths against one of the 6 xpa domain workflows without mutating the ledger.",
            "annotations": readonly,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workflow": { "type": "string", "enum": ["data-prep", "time-series", "feature-engineering", "modeling", "math-opt", "dspy"] },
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
            "description": "Route a plain-language analysis goal across xpd, xpa, and xpv with executable commands.",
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
            "description": "Read embedded facts, questions, and playbooks for xpa analysis workflows.",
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
        .ok_or_else(|| anyhow::anyhow!("xpa-mcp: tools/call missing tool name"))?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let text = match name {
        "workflow_survey" => {
            let wf_str = args
                .get("workflow")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("workflow_survey requires `workflow`"))?;
            let wf = WorkflowKind::ALL
                .iter()
                .copied()
                .find(|w| w.as_str() == wf_str)
                .ok_or_else(|| anyhow::anyhow!("unknown workflow '{wf_str}'"))?;
            let paths = string_list(&args, "paths");
            serde_json::to_string_pretty(&survey_workflow(wf, &paths)?)?
        }
        "audit_project" => {
            let paths = string_list(&args, "paths");
            let db = args
                .get("db")
                .and_then(Value::as_str)
                .unwrap_or(".xpa/ledger.sqlite");
            serde_json::to_string_pretty(&audit_project(&paths, Path::new(db))?)?
        }
        "quest_plan" => {
            let goal = args
                .get("goal")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("quest_plan requires `goal`"))?;
            let paths = string_list(&args, "paths");
            serde_json::to_string_pretty(&plan_quest(goal, &paths))?
        }
        "workflow_catalog" => {
            let catalog = Catalog::load()?;
            if let Some(wf_str) = args.get("workflow").and_then(Value::as_str) {
                let wf = WorkflowKind::ALL
                    .iter()
                    .copied()
                    .find(|w| w.as_str() == wf_str)
                    .ok_or_else(|| anyhow::anyhow!("unknown workflow '{wf_str}'"))?;
                serde_json::to_string_pretty(catalog.workflow(wf))?
            } else {
                serde_json::to_string_pretty(catalog)?
            }
        }
        other => anyhow::bail!("xpa-mcp: unknown tool '{other}'"),
    };

    Ok(json!({
        "content": [{ "type": "text", "text": text }]
    }))
}

fn string_list(args: &Value, key: &str) -> Vec<PathBuf> {
    args.get(key)
        .and_then(Value::as_array)
        .map_or_default(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(PathBuf::from)
                .collect()
        })
}
