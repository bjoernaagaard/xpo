---
name: xpo
description: >-
  Run durable Duroxide analysis workflows, cross-tool project audits, and xpd/xpo/xpv quests for
  Python data prep, time series, feature engineering, modeling, math optimization, and DSPy. Use
  when planning or tracking data-science work; don't use for standalone static linting (xpd) or
  visual chart inspection alone (xpv).
---

# Durable analysis workflows with xpo

Use `xpo` to plan cross-tool work, run read-only domain surveys, and persist evidence-backed checklist answers in `.xpo/ledger.sqlite`.

## Commands

| Goal | Command |
| --- | --- |
| Plan a cross-tool quest | `xpo quest "<goal>" --paths <paths> --format json` |
| Run unified project audit | `xpo audit <paths> --format json` |
| Read-only domain survey | `xpo workflow survey <workflow> <paths> --format json` |
| Start durable workflow ledger | `xpo workflow start <workflow> <paths> --format json` |
| Record evidence-backed answer | `xpo workflow answer <run> <qid> --reason "<proof>" --format json` |
| Close workflow run | `xpo workflow finish <run> --format json` |
| Inspect embedded catalogs | `xpo catalog [workflow] --format json` |
| Start MCP 2026-07-28 server | `xpo mcp --root .` (or `--transport http`) |

## MCP Surfaces

`xpo mcp` exposes 9 structured tools (`workflow_survey`, `audit_project`, `quest_plan`, `workflow_catalog`, `workflow_start`, `workflow_status`, `workflow_answer`, `workflow_finish`, `provider_check`), `xpo://` resources (`workflows`, `playbooks/{slug}`, `runs/{run_id}`), SEP-2640 `skill://xpo/SKILL.md`, 4 guided prompts, completions, SEP-2663 tasks (`background: true`), and MRTR elicitation.

## Workflows

`data-prep`, `time-series`, `feature-engineering`, `modeling`, `math-opt`, and `dspy`.
