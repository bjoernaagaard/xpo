# xpo

Durable Duroxide analysis and workflow orchestrator for Python data science, forecasting, ML modeling, mathematical optimization, and DSPy projects.

## Commands

- `xpo workflow survey <workflow> <paths>`: Read-only domain survey across `data-prep`, `time-series`, `feature-engineering`, `modeling`, `math-opt`, and `dspy`.
- `xpo workflow start|status|answer|finish`: Durable SQLite + Duroxide 0.2.1 ledger lifecycle persisting findings and evidence-backed checklist answers.
- `xpo audit <paths>`: Unified multi-workflow audit composing `xpd check --format json`, all 6 domain workflow surveys, and open SQLite ledger debt.
- `xpo quest "<goal>" --paths <paths>`: Routes goals across `xpd` (static lint/find), `xpo` (durable workflows), and `xpv` (visual chart/table inspection).
- `xpo catalog [workflow]`: Inspect embedded catalogs for all 6 workflows and 7 analysis playbooks.
- `xpo provider check --db <sqlite>`: Verify bundled Duroxide SQLite provider and 13 migrations.
- `xpo sidecar --out <path>`: Export `schema_version: 2` sidecar index JSON auto-discovered by `xpd find` (the MCP `sidecar` tool writes `.xpd/indexes/xpo.json` by default).
- `xpo mcp [--root DIR] [--transport stdio|http] [--host 127.0.0.1] [--port 8000]`: Official Rust `rmcp` MCP `2026-07-28` server (10 structured tools, self-contained instructions, `xpo://` resources & templates, 4 prompts, completions, SEP-2663 tasks, MRTR elicitation/roots, and opt-in Streamable HTTP with `XPO_MCP_AUTH_TOKEN`).
