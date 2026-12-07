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

## Workflows

`data-prep`, `time-series`, `feature-engineering`, `modeling`, `math-opt`, and `dspy`.
