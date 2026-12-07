# A feature engineering module

A feature module in the house style has one function for each feature. The function is named for the column it returns, each parameter names the feature or the input column it reads, and each has a type. `xpd feature-engineering` reads the module as a dataflow without running it, and Apache Hamilton can run the same module as it is.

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
input column it reads. `xpd feature-engineering` reads the module as a dataflow without running it.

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

1. `xpd profile <data file>` prints the dtype, the nulls and the unique values of each column that a feature reads.
2. `xpd feature-engineering <file> --format json` lists each feature with the names it reads under `read.graph`. `inputs` are the columns that the caller passes, and a warning names an input that is one edit from a feature name.
3. `xpd check <file> --format json` reports the issues of the module, and the code is done when it reports 0 issues.
4. `xpd equiv old.py new.py` proves that the features equal the columns of the code they replace.

5. Declare candidates and owners in `feature-engineering.json`. Run `xpd feature-engineering start` with a development adapter and a project check. List with bare `xpd feature-engineering`, then use `xpd feature-engineering plan` to record evidence and fixes.
6. Commit each fix and run `xpd feature-engineering gate`. Use `xpd feature-engineering approve` for an approved interface change and `xpd feature-engineering drop` for an abandoned fix after reverting the change. Check `xpd feature-engineering status` and close with `xpd feature-engineering finish` once the current checklist is answered.

## Rules

- hamilton/node-mutates-input
- pandas/frame-column-write
- pandas/row-loop
- python/pass-through-function
