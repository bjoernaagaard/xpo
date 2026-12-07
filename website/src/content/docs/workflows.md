---
title: Workflows
description: Six domain analysis workflows and seven embedded playbooks in xpo.
---

`xpo` embeds six structured review workflows backed by Python AST surveys and durable SQLite ledgers:

1. **`data-prep`**: cleaning, joins, schema validation, and copy-on-write pipelines.
2. **`time-series`**: forecasting splits, leakage guards, seasonality, and backtesting.
3. **`feature-engineering`**: leakage-safe scaling, encoding, and nonlinear transforms inside CV folds.
4. **`modeling`**: model selection, calibration, uncertainty, and reproducible serialization contracts.
5. **`math-opt`**: LP/MILP/convex modeling, feasibility diagnostics, and solver tolerances.
6. **`dspy`**: signature contracts, evaluation metrics, and optimizer trace checks.

Inspect any workflow catalog:

```sh
xpo catalog --format json
xpo catalog time-series --format json
```
