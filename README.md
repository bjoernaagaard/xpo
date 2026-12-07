# xpa

Durable Duroxide analysis and workflow orchestrator for Python data science, forecasting, ML modeling, mathematical optimization, and DSPy projects.

## Commands

- `xpa workflow survey <workflow> <paths>`: Read-only domain survey across `data-prep`, `time-series`, `feature-engineering`, `modeling`, `math-opt`, and `dspy`.
- `xpa workflow start|status|answer|finish`: Durable SQLite + Duroxide 0.2.1 ledger lifecycle persisting findings and evidence-backed checklist answers.
- `xpa audit <paths>`: Unified multi-workflow audit composing `xpd check --format json`, all 6 domain workflow surveys, and open SQLite ledger debt.
- `xpa quest "<goal>" --paths <paths>`: Routes goals across `xpd` (static lint/find), `xpa` (durable workflows), and `xpv` (visual chart/table inspection).
- `xpa catalog [workflow]`: Inspect embedded catalogs for all 6 workflows and 7 analysis playbooks.
- `xpa provider check --db <sqlite>`: Verify bundled Duroxide SQLite provider and 13 migrations.
- `xpa sidecar --out <path>`: Export `schema_version: 2` sidecar index JSON auto-discovered by `xpd find`.
- `xpa mcp`: Stdio JSON-RPC 2.0 MCP server (`workflow_survey`, `audit_project`, `quest_plan`, `workflow_catalog`).
