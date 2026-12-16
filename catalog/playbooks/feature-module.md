# A feature engineering module

A feature module in the house style has one function for each feature. The function is named for the column it returns, each parameter names the feature or the input column it reads, and each has a type. Apache Hamilton can run the same module as it is, building the dataflow from the function and parameter names.

## Asks

- write a feature engineering module
- add features for a model
- engineer features from columns
- build model features as functions
- create lag and rolling features

## Code

```python
"""Features of hourly power prices for a model, with one function for each feature.

Each function is named for the column it returns, and each parameter names the feature or the
input column it reads, so Apache Hamilton builds the dataflow from the names.

    inputs: published_price, load, wind
    ├── residual_load()          load that wind does not cover
    ├── price_day_mean()         the mean price of the last 24 hours
    ├── price_above_day_mean()   how far the price is above that mean
    └── scarcity()               the price for each unit of residual load
"""

import pandas as pd

HOURS_IN_DAY = 24


def residual_load(load: pd.Series, wind: pd.Series) -> pd.Series:
    return load - wind


def price_day_mean(published_price: pd.Series) -> pd.Series:
    return published_price.shift(1).rolling(HOURS_IN_DAY).mean()


def price_above_day_mean(published_price: pd.Series, price_day_mean: pd.Series) -> pd.Series:
    return published_price - price_day_mean


def scarcity(published_price: pd.Series, residual_load: pd.Series) -> pd.Series:
    return published_price / residual_load.where(residual_load > 0)
```

## Domain mechanism

Load minus offered wind approximates demand left to other suppliers. Greater residual demand can move the market up the supply curve. Compare load and wind forecast vintages and units. See `mazzi2018pricetaker` p. 2177 and `reguant2014online` p. 5, § B. Capacity and marginal fuel can change the effect. See `aid2015electricity` pp. 60–62.

Use `published_price` only when the provider made it available before the cutoff. If the price in the delivery period is the target, investigate a historical or earlier-market value. Treat the historical mean and its deviation as distinct hypotheses. The scarcity ratio is a proxy to investigate, including behavior near zero and during low-wind or capacity-constrained periods. Group historical windows by entity in panel data.

## Commands

1. `uvx xpd@latest check <file> --format json` (xpd MCP `check`) reports the issues of the module, and the code is done when it reports 0 issues.
2. `uvx xpd@latest equiv old.py new.py` proves that the features equal the columns of the code they replace.
3. `uvx xpo@latest catalog feature-engineering --format json` (MCP `workflow_catalog` with `workflow: "feature-engineering"`) lists the facts, checklist questions and recommended `packages`.
4. `uvx xpo@latest workflow survey feature-engineering <paths> --format json` (MCP `workflow_survey`) reports `findings`, `open_questions`, `coverage` and the `packages` inventory without writing the ledger.
5. `uvx xpo@latest workflow start feature-engineering <paths> --format json` (MCP `workflow_start`) records a durable run in `.xpo/ledger.sqlite` with the same findings and questions. It refuses Python files it cannot read.
6. Answer each question with evidence through `uvx xpo@latest workflow answer <run_id> <question_id> "<reason>"` (MCP `workflow_answer`), and resume with `uvx xpo@latest workflow status <run_id>` (MCP `workflow_status`).
7. `uvx xpo@latest workflow finish <run_id>` (MCP `workflow_finish`) closes the run. It refuses a run that still holds findings or unanswered questions: fix the code and start a new run, or pass `--force` to close it with them on record.

## Rules

- hamilton/node-mutates-input
- pandas/frame-column-write
- pandas/row-loop
- python/pass-through-function
