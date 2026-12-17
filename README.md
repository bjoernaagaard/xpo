# xpo

Durable Duroxide analysis and workflow orchestrator for Python data science, forecasting, ML modeling, mathematical optimization, and DSPy projects.

## Commands

- `uvx xpo@latest workflow survey <workflow> <paths>`: Read-only domain survey across `data-prep`, `time-series`, `feature-engineering`, `modeling`, `math-opt`, and `dspy`.
- `uvx xpo@latest workflow start|status|answer|finish`: Durable SQLite + Duroxide 0.2.1 ledger lifecycle persisting findings and evidence-backed checklist answers.
- `uvx xpo@latest audit <paths>`: Unified multi-workflow audit composing `uvx xpd@latest check --format json`, all 6 domain workflow surveys, and open SQLite ledger debt.
- `uvx xpo@latest quest "<goal>" --paths <paths>`: Routes goals across `xpd` (static lint/find), `xpo` (durable workflows), and `xpv` (visual chart/table inspection).
- `uvx xpo@latest catalog [workflow]`: Inspect embedded catalogs for all 6 workflows and 7 analysis playbooks.
- `uvx xpo@latest provider check --db <sqlite>`: Verify bundled Duroxide SQLite provider and 13 migrations.
- `uvx xpo@latest sidecar --out <path>`: Export `schema_version: 2` sidecar index JSON auto-discovered by `xpd find` (the MCP `sidecar` tool writes `.xpd/indexes/xpo.json` by default).
- `uvx xpo@latest mcp [--root DIR] [--transport stdio|http] [--host 127.0.0.1] [--port 8000]`: Official Rust `rmcp` MCP `2026-07-28` server (10 structured tools, self-contained instructions, `xpo://` resources & templates, 4 prompts, completions, SEP-2663 tasks, MRTR elicitation/roots, and opt-in Streamable HTTP with `XPO_MCP_AUTH_TOKEN`).

## Development and documentation

Run published tools with `uvx xpd@latest`, `uvx xpo@latest` and `uvx xpv@latest`. Use a checkout binary only to test unreleased changes. To test a local scanner, set `XPD_BIN` to its absolute path.

`npm ci --prefix website && npm run build --prefix website` builds the CLI from this checkout and verifies the exported site against Cargo. Run `node website/scripts/check-version.mjs --live` after installing the website dependencies to compare the public pages with the latest release. The GitHub mirror runs hosted CI on main. Locally, `git push` runs the full gate (`hk check --all --profile ci`, including the docs build) through the hk `pre-push` hook. Production documentation follows package publication; see [docs/releasing.md](docs/releasing.md).
