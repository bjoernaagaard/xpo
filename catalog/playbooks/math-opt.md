# Review numerical optimization and portfolio solves

Use `xpd math-opt` to audit the objective, constraints, solver evidence, and portfolio evaluation of a numerical optimization problem. Check the `packages` inventory it prints (`cvxpy`, `pymoo`, `skfolio`, `scipy`); if a fitting package is missing, ask the user whether to install it before falling back to manual code.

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

1. List problems with `xpd math-opt <paths> --limit 0 --format json`. Add a Python or command adapter to record solver evidence.
2. Commit inputs and run `xpd math-opt start <paths> --check "<solution check>"`. Use checks that evaluate the actual solution at meaningful tolerances.
3. Run `xpd math-opt plan plan.json` with finding IDs, design question IDs, and reasoned answers. Use `xpd math-opt approve <fix>` for an interface change.
4. Commit a fix and run `xpd math-opt gate <fix>`. Use `xpd math-opt status` to resume or `xpd math-opt drop <fix> --reason "<reason>"` after restoring the last kept commit.
5. Record any remaining answers with `xpd math-opt plan -` and close with `xpd math-opt finish`.

Use `xpd find 'walk forward portfolio cross validation' --package skfolio`, `xpd api skfolio.model_selection.WalkForward`, `xpd api pymoo.optimize.minimize`, and `xpd api cvxpy/non-dcp-problem` to check supported calls and patterns.

## Rules

- cvxpy/non-dcp-problem
- cvxpy/unchecked-solver-status
- cvxpy/constraint-unit-mismatch
- pymoo/unseeded-run
- pymoo/hv-reference-point
- skfolio/skfolio-fit-on-holdout
- skfolio/skfolio-cpcv-zero-purge
- skfolio/skfolio-shuffled-returns-split
