# Review numerical optimization and portfolio solves

Use the `math-opt` workflow of `xpo` to audit the objective, constraints, solver evidence, and portfolio evaluation of a numerical optimization problem. Check the `packages` inventory its survey returns (`cvxpy`, `pymoo`, `skfolio`, `scipy`, `pymc`); if a fitting package is missing, ask the user whether to install it before falling back to manual code.

## Asks

- audit numerical optimization and portfolio solves
- check CVXPY DCP and solver acceptance
- review skfolio backtest leakage
- assess pymoo Pareto front convergence

## Code

```python
import cvxpy as cp

x = cp.Variable()
problem = cp.Problem(cp.Minimize(cp.abs(x)), [x >= 1])
```

## Commands

1. `uvx xpo@latest catalog math-opt --format json` (MCP `workflow_catalog` with `workflow: "math-opt"`) lists the facts, checklist questions and recommended `packages`.
2. `uvx xpo@latest workflow survey math-opt <paths> --format json` (MCP `workflow_survey`) reports `findings`, `open_questions`, `coverage` and the `packages` inventory without writing the ledger.
3. `uvx xpo@latest workflow start math-opt <paths> --format json` (MCP `workflow_start`) records a durable run in `.xpo/ledger.sqlite` with the same findings and questions. It refuses Python files it cannot read.
4. Answer each question with evidence through `uvx xpo@latest workflow answer <run_id> <question_id> "<reason>"` (MCP `workflow_answer`), and resume with `uvx xpo@latest workflow status <run_id>` (MCP `workflow_status`).
5. `uvx xpo@latest workflow finish <run_id>` (MCP `workflow_finish`) closes the run. It refuses a run that still holds findings or unanswered questions: fix the code and start a new run, or pass `--force` to close it with them on record.

Use `uvx xpd@latest find 'walk forward portfolio cross validation' --package skfolio`, `uvx xpd@latest find skfolio.model_selection.WalkForward --exact`, `uvx xpd@latest find pymoo.optimize.minimize --exact`, and `uvx xpd@latest find cvxpy/non-dcp-problem --exact` to check supported calls and patterns. Answer solver questions with checks that evaluate the actual solution at meaningful tolerances.

## Rules

- cvxpy/non-dcp-problem
- cvxpy/unchecked-solver-status
- cvxpy/constraint-unit-mismatch
- pymoo/unseeded-run
- pymoo/hv-reference-point
- skfolio/skfolio-fit-on-holdout
- skfolio/skfolio-cpcv-zero-purge
- skfolio/skfolio-shuffled-returns-split
