---
title: xpo
description: Durable Duroxide analysis and workflow orchestrator for Python data science, forecasting, modeling, mathematical optimization, and DSPy.
---

`xpo` runs durable SQLite + Duroxide 0.2.1 review workflows, rolls up cross-tool project audits with `xpd`, and plans goal-driven quests across `xpd`, `xpo`, and `xpv`.

## Install

```sh
uvx xpo commands --format json
```

## Quick start

```sh
# Survey a project without mutating the ledger
xpo workflow survey modeling src/ --format json

# Start a durable workflow run
xpo workflow start time-series forecast.py --format json

# Roll up xpd static findings, domain surveys, and open ledger debt
xpo audit src/ --format json

# Plan a cross-tool quest across xpd, xpo, and xpv
xpo quest "forecast demand and verify chart" --paths src/ --format json
```

## Companion tools

- **`xpd`**: static Python linter and library index.
- **`xpv`**: stateless 19-book chart, table, and view inspector.
