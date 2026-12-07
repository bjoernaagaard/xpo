---
title: Commands
description: CLI reference for xpo workflow, audit, quest, catalog, provider, sidecar, and MCP commands.
---

## `xpo workflow survey|start|status|answer|finish`

Run read-only Python AST domain surveys or persist a durable Duroxide 0.2.1 + SQLite review ledger (`.xpo/ledger.sqlite`) with findings and evidence-backed checklist answers.

## `xpo audit <paths>`

Compose `xpd check --format json`, all six domain workflow surveys, and open SQLite ledger debt into one unified audit rollup.

## `xpo quest "<goal>" --paths <paths>`

Route a plain-language goal across `xpd` (static linting and discovery), `xpo` (durable workflows), and `xpv` (visual chart and table inspection).

## `xpo catalog [workflow]`

Inspect embedded facts, checklist questions, and playbooks for all six workflows and seven analysis playbooks.

## `xpo provider check --db <sqlite>`

Verify the bundled Duroxide SQLite provider and all 13 schema migrations.

## `xpo sidecar --out <path>`

Export a `schema_version: 2` sidecar index JSON auto-discovered by `xpd find`.

## `xpo commands --format json`

Emit the machine-readable CLI manifest for coding agents.

## `xpo mcp`

Start the stdio JSON-RPC 2.0 MCP server.
