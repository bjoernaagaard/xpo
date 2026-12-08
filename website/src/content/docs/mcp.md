---
title: MCP Server
description: Expose xpo workflow, audit, quest, and catalog tools over stdio JSON-RPC 2.0 MCP.
---

Run `xpo mcp` to expose four stdio JSON-RPC 2.0 tools:

| Tool | Purpose |
| --- | --- |
| `workflow_survey` | Survey Python paths against one of the six `xpo` domain workflows without mutating the ledger |
| `audit_project` | Roll up `xpd check`, all six workflow surveys, and open ledger debt |
| `quest_plan` | Route a plain-language goal across `xpd`, `xpo`, and `xpv` |
| `workflow_catalog` | Read embedded facts, checklist questions, and playbooks |

## Client configuration (`mcp.json`)

```json
{
  "mcpServers": {
    "xpo": {
      "type": "stdio",
      "command": "uvx",
      "args": ["xpo@0.1.1", "mcp"]
    }
  }
}
```
