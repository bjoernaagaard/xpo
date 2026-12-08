---
title: MCP Server
description: Expose xpo durable workflows, audits, quests, playbooks, and skills over MCP 2026-07-28.
---

Run `xpo mcp` (stdio default, or `--transport http --host 127.0.0.1 --port 8000` with `XPO_MCP_AUTH_TOKEN` off loopback) to serve the official Rust `rmcp` MCP `2026-07-28` server (with backward-compatible `2025-11-25`..`2024-11-05` handshakes).

## Tools (JSON Schema 2020-12 `outputSchema` + `structuredContent`)

| Tool | Purpose |
| --- | --- |
| `workflow_survey` | Survey Python paths against one of the six `xpo` domain workflows without mutating the ledger |
| `audit_project` | Roll up `xpd check`, all six workflow surveys, and open ledger debt (supports SEP-2663 `background: true` tasks) |
| `quest_plan` | Route a plain-language goal across `xpd`, `xpo`, and `xpv` |
| `workflow_catalog` | Read embedded facts, checklist questions, and full Markdown playbooks |
| `workflow_start` | Start a durable Duroxide-backed workflow ledger run in `.xpo/ledger.sqlite` (supports `background: true` tasks) |
| `workflow_status` | Inspect one durable run by `run_id` or list persisted runs |
| `workflow_answer` | Record an evidence-backed checklist answer (supports SEP-2322 MRTR elicitation when `reason` is omitted) |
| `workflow_finish` | Close an open run once findings and questions are resolved (or with `force: true`) |
| `provider_check` | Initialize/verify the bundled Duroxide SQLite provider and report metrics |

## Resources, Skills, Prompts & Completions

- **Resources & templates:** `xpo://version`, `xpo://workflows`, `xpo://workflows/{workflow}`, `xpo://playbooks`, `xpo://playbooks/{slug}`, `xpo://runs`, `xpo://runs/{run_id}`
- **SEP-2640 Skills:** `skill://xpo/SKILL.md` (`skills/list`, `skills/get`, `resources/read`)
- **Prompts & completions:** `start_quest`, `run_workflow`, `audit_repo`, `playbook_guide` with argument completion for `workflow`, `playbook`, `question_id`, and `run_id`
- **Root sandboxing:** `--root <dir>`, `XPO_MCP_ROOT`, or `XPO_MCP_USE_CLIENT_ROOTS=1` (MRTR / `roots/list`)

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
