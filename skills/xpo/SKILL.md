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

## Verify scope

Return the plan or survey for inspection. Repeat `--paths` per quest target and validate structured arguments instead of executing generated shell text. Compare files scanned with the requested scope. Stop on missing or zero coverage even on exit 0.
Only start or update a ledger when requested. Check the existing database and run status first. Answer only returned open IDs with evidence. Recheck status before finishing. Report run ID, coverage, findings and unresolved questions. Never force completion.

## Commands

| Goal | Command |
| --- | --- |
| Plan a cross-tool quest | `uvx xpo@latest quest "<goal>" --paths "<path>" --format json` |
| Run unified project audit | `uvx xpo@latest audit <paths> --format json` |
| Read-only domain survey | `uvx xpo@latest workflow survey <workflow> <paths> --format json` |
| Start durable workflow ledger | `uvx xpo@latest workflow start <workflow> <paths> --format json` |
| Check run state | `uvx xpo@latest workflow status <run> --format json` |
| Record evidence-backed answer | `uvx xpo@latest workflow answer <run> <qid> "<proof>" --format json` |
| Close workflow run | `uvx xpo@latest workflow finish <run> --format json` |
| Inspect embedded catalogs | `uvx xpo@latest catalog [workflow] --format json` |
| Start MCP 2026-07-28 server | `uvx xpo@latest mcp --root .` (or `--transport http`) |

## MCP Surfaces

`xpo mcp` exposes 10 structured tools (`workflow_survey`, `audit_project`, `quest_plan`, `workflow_catalog`, `workflow_start`, `workflow_status`, `workflow_answer`, `workflow_finish`, `provider_check`, `sidecar`), `xpo://` resources (`workflows`, `playbooks/{slug}`, `runs/{run_id}`), 4 guided prompts, completions, SEP-2663 tasks (`background: true`), and MRTR elicitation.

## Workflows

`data-prep`, `time-series`, `feature-engineering`, `modeling`, `math-opt`, and `dspy`.
