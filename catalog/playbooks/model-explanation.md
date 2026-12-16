# Model explanation, predictive feature importance, and feature-response curves

Separate explanation jobs on held-out validation rows after the `modeling` workflow of `xpo`: use glassbox models (`interpret.glassbox.ExplainableBoostingRegressor` / `ExplainableBoostingClassifier` `explain_global()` and `explain_local()`, or `optbinning.scorecard.Counterfactual` for scorecard recourse) when intrinsic additive transparency fits, `shap.TreeExplainer` to break one tree prediction into signed feature contributions, `fippy.Explainer` (`loco`, `cfi`, `sage`) to measure what a feature or feature group adds to held-out accuracy, and `effector.ALE`, `effector.RHALE`, and `find_regions` (or `interpret.blackbox.LimeTabular` / `PartialDependence` seeded with training background rows) to trace how the model responds as a feature moves across operating regimes.

Check `packages.installed` and `packages.missing` from `uvx xpo@latest workflow survey modeling` first; if `interpret`, `optbinning`, `shap`, `fippy`, or `effector` is missing, ask the user whether to install it (for example `uv add interpret optbinning shap fippy effector`) before falling back to manual perturbation code.

## Asks

- explain a single tree model prediction with shap TreeExplainer waterfall and beeswarm plots
- measure held-out predictive feature or feature-group importance with fippy loco, cfi, and sage
- plot accumulated local effects (ALE or RHALE) and find heterogeneous interaction regions with effector
- check whether a model responds differently to a predictor across operating regimes
- inspect glassbox EBM global shape functions and local contributions with interpret
- generate counterfactual recourse explanations for a fitted optbinning Scorecard

## Code

```python
"""Local TreeSHAP attributions, held-out fippy LOCO/CFI/SAGE, and effector ALE/RHALE regions."""

from typing import Any

import effector
import fippy
import matplotlib.pyplot as plt
import numpy as np
import pandas as pd
import shap
from fippy import FeatureGroup
from fippy.losses import absolute_error
from fippy.samplers import GaussianSampler
from interpret.blackbox import LimeTabular
from interpret.glassbox import ExplainableBoostingRegressor
from optbinning.scorecard import Counterfactual, Scorecard
from sklearn.base import RegressorMixin


def explain_tree_predictions(
    model: RegressorMixin,
    X_train: pd.DataFrame,
    X_val: pd.DataFrame,
    row_index: int,
) -> tuple[shap.Explanation, plt.Axes, plt.Axes]:
    """Compute interventional TreeSHAP from training background rows and render waterfall + beeswarm."""
    background = shap.sample(X_train, min(100, len(X_train)), random_state=0)
    explainer = shap.TreeExplainer(
        model,
        background,
        feature_perturbation="interventional",
        model_output="raw",
    )
    explanation = explainer(X_val)

    _, ax_waterfall = plt.subplots(figsize=(8, 5))
    shap.plots.waterfall(explanation[row_index], show=False)

    _, ax_beeswarm = plt.subplots(figsize=(8, 5))
    shap.plots.beeswarm(explanation, ax=ax_beeswarm, plot_size=None, show=False)
    return explanation, ax_waterfall, ax_beeswarm


def measure_predictive_importance(
    fitted_model: Any,
    unfitted_learner: RegressorMixin,
    X_train: pd.DataFrame,
    y_train: np.ndarray,
    X_val: pd.DataFrame,
    y_val: np.ndarray,
    wind_columns: list[str],
    load_columns: list[str],
) -> tuple[fippy.ExplanationResult, fippy.ExplanationResult, fippy.ExplanationResult]:
    """Measure held-out MAE loss change with fippy LOCO, conditional permutation (CFI), and SAGE."""
    groups = [
        FeatureGroup("wind_feed", wind_columns),
        FeatureGroup("load_feed", load_columns),
    ]
    sampler = GaussianSampler(X_train)
    explainer = fippy.Explainer(
        fitted_model.predict,
        X_train,
        loss=absolute_error,
        sampler=sampler,
        features=groups,
    )
    explainer.set_y_train(y_train)

    loco_result = explainer.loco(X_val, y_val, learner=unfitted_learner)
    cfi_result = explainer.cfi(X_val, y_val, n_repeats=5)
    sage_result = explainer.sage(X_val, y_val, distribution="conditional", n_samples=50)
    return loco_result, cfi_result, sage_result


def inspect_feature_response_curves(
    fitted_model: Any,
    X_val: pd.DataFrame,
    feature_name: str,
) -> tuple[effector.ALE, effector.RHALE, effector.Partition]:
    """Fit fixed-bin ALE and adaptive-bin RHALE, then find regimes where the response differs."""
    data, schema = effector.from_dataframe(X_val)

    ale = effector.ALE(data, fitted_model.predict, schema=schema, random_state=0)
    ale.fit("all", binning_method="fixed")

    rhale = effector.RHALE(data, fitted_model.predict, schema=schema, random_state=0)
    rhale.fit("all", binning_method="dp")

    regions = ale.find_regions(feature=feature_name)
    return ale, rhale, regions


def explain_glassbox_ebm_and_counterfactual(
    X_train: pd.DataFrame,
    y_train: np.ndarray,
    X_val: pd.DataFrame,
    y_val: np.ndarray,
    fitted_model: Any,
    fitted_scorecard: Scorecard,
) -> tuple[Any, Any, Any, Counterfactual]:
    """Inspect intrinsic EBM global/local explanations, training-background LIME, and scorecard counterfactuals."""
    ebm = ExplainableBoostingRegressor(interactions=0, random_state=0).fit(X_train, y_train)
    ebm.monotonize(0, increasing=True)
    global_exp = ebm.explain_global()
    local_exp = ebm.explain_local(X_val.iloc[:5], y_val[:5])

    lime = LimeTabular(fitted_model, X_train)
    lime_local = lime.explain_local(X_val.iloc[:5], y_val[:5])

    cf = Counterfactual(scorecard=fitted_scorecard)
    return global_exp, local_exp, lime_local, cf
```

## Commands

1. Run `uvx xpd@latest find "<task>"` or `uvx xpd@latest find shap.TreeExplainer --exact`, `uvx xpd@latest find fippy.Explainer --exact`, and `uvx xpd@latest find effector.ALE --exact` to confirm exact signatures before writing explanation code.
2. Run `uvx xpd@latest check <paths> --format json` to catch SHAP background leakage, raw-array plot calls, scalar fippy losses, missing `set_y_train`, missing conditional samplers, and invalid effector binners statically.
3. Record the model-explanation evidence as the answer to the `model-explanation` question of a `modeling` run: `uvx xpo@latest workflow answer <run_id> model-explanation "<evidence>"` (MCP `workflow_answer`).

## Rules

- shap/tree-explainer-path-dependent-model-output
- shap/tree-explainer-interventional-without-data
- shap/explainer-background-from-test
- shap/beeswarm-ax-with-plot-size
- shap/plot-raw-shap-values
- fippy/scalar-loss-function
- fippy/conditional-without-sampler
- fippy/loco-missing-set-y-train
- fippy/importance-on-training-rows
- effector/ale-non-fixed-binning
- effector/mask-and-rule-conflict
- effector/find-regions-feature-conflict
- effector/unseeded-random-state
- interpret/ebm-monotonize-with-interactions
- interpret/ebm-invalid-monotonize-args
- interpret/ebm-unseeded-random-state
- interpret/blackbox-background-from-test
