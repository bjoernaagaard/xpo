# Model selection, validation, asymmetric scoring and MAPIE uncertainty

Use the `modeling` workflow of `xpo` after its `feature-engineering` workflow to choose model families, compare global vs grouped or hierarchical predictors, select time-series or purged splitters, configure nested CV optimizers (including Optuna), align custom or asymmetric scorers with business costs, calibrate probabilities, and make an explicit MAPIE conformal uncertainty decision.

## Asks

- review model selection, validation splits, baselines, and calibration
- choose between linear, tree, boosting, and grouped or hierarchical predictors
- pick time-series splitters beyond scikit-learn (TimeGapSplit, WalkForward, CombinatorialPurgedCV)
- optimize hyperparameters with nested GridSearchCV, Optuna, or AutoMLForecast without leakage
- build a custom asymmetric loss scorer and tune classification thresholds
- add MAPIE conformal prediction intervals, prediction sets, or ACI time-series uncertainty
- fit regularized GLMs with glum, conditional quantile forests with quantile_forest, CV tuning with optuna_integration, and evaluation reports with skore
- fit monotonic glassbox models with interpret ExplainableBoostingClassifier/Regressor or optbinning Scorecard
- calibrate binary, multiclass, or regression predictions with standalone venn_abers VennAbersCalibrator and VennAbers
- decompose weighted proper scores into miscalibration, discrimination, and uncertainty and plot Murphy or reliability diagrams with model_diagnostics
- fit Bayesian hierarchical or Gaussian-process models with PyMC 6 (pymc[nutpie]) and draw held-out posterior predictive uncertainty via pm.set_data and pm.sample_posterior_predictive

## Code

```python
"""Model family comparison, purged time-series splitting, asymmetric loss, Optuna, MAPIE, and PyMC."""

import numpy as np
import optuna
import pandas as pd
import pymc as pm
from glum import GeneralizedLinearRegressor, GeneralizedLinearRegressorCV
from interpret.glassbox import ExplainableBoostingClassifier, ExplainableBoostingRegressor
from mapie.classification import SplitConformalClassifier
from mapie.regression import (
    ConformalizedQuantileRegressor,
    CrossConformalRegressor,
    TimeSeriesRegressor,
)
from mapie.subsample import BlockBootstrap
from model_diagnostics.calibration import compute_bias, plot_reliability_diagram
from model_diagnostics.scoring import PinballLoss, SquaredError, decompose, plot_murphy_diagram
from optbinning import BinningProcess, Scorecard
from optuna_integration.sklearn import OptunaSearchCV
from quantile_forest import RandomForestQuantileRegressor
from sklearn.calibration import CalibratedClassifierCV
from sklearn.ensemble import HistGradientBoostingRegressor
from sklearn.frozen import FrozenEstimator
from sklearn.linear_model import LogisticRegression, Ridge
from sklearn.metrics import make_scorer
from sklearn.model_selection import TimeSeriesSplit, TunedThresholdClassifierCV, cross_val_score
from sklearn.pipeline import make_pipeline
from sklearn.preprocessing import RobustScaler, StandardScaler
from skfolio.model_selection import CombinatorialPurgedCV, WalkForward
from sklego.linear_model import ImbalancedLinearRegression
from sklego.meta import GroupedRegressor, HierarchicalRegressor
from sklego.model_selection import TimeGapSplit
from skore import ComparisonReport, CrossValidationReport
from venn_abers import VennAbers, VennAbersCalibrator


def asymmetric_penalty(y_true: np.ndarray, y_pred: np.ndarray) -> float:
    """Penalize over-prediction 4x harder than under-prediction."""
    diff = np.asarray(y_pred) - np.asarray(y_true)
    return float(np.mean(np.where(diff > 0, 4.0 * diff, -diff)))


asymmetric_scorer = make_scorer(asymmetric_penalty, greater_is_better=False)


def candidate_families() -> dict[str, object]:
    """Compare scaled linear, asymmetric linear, boosting, and grouped/hierarchical models."""
    return {
        "scaled_ridge": make_pipeline(RobustScaler(), Ridge(alpha=1.0)),
        "asymmetric_linear": make_pipeline(
            RobustScaler(),
            ImbalancedLinearRegression(overestimation_punishment_factor=4.0),
        ),
        "hist_gbdt": HistGradientBoostingRegressor(loss="absolute_error", random_state=0),
        "grouped_ridge": GroupedRegressor(
            make_pipeline(StandardScaler(), Ridge(alpha=1.0)),
            groups=["zone"],
            use_global_model=True,
        ),
        "hierarchical_ridge": HierarchicalRegressor(
            make_pipeline(StandardScaler(), Ridge(alpha=1.0)),
            groups=["region", "zone"],
            shrinkage="relative",
            fallback_method="parent",
        ),
    }


def forward_splitters(dates: pd.Series) -> dict[str, object]:
    """Purged and calendar-duration time-series splitters beyond KFold."""
    return {
        "ts_gap": TimeSeriesSplit(n_splits=4, gap=24),
        "time_gap": TimeGapSplit(
            date_series=dates,
            train_duration=pd.Timedelta(days=60),
            valid_duration=pd.Timedelta(days=14),
            gap_duration=pd.Timedelta(days=1),
            window="expanding",
        ),
        "walk_forward": WalkForward(train_size=120, test_size=24, purged_size=24),
        "cpcv": CombinatorialPurgedCV(n_folds=6, n_test_folds=2, purged_size=24, embargo_size=12),
    }


def nested_optuna_study(X_train: np.ndarray, y_train: np.ndarray) -> optuna.Study:
    """Seed Optuna's sampler and run inner forward CV inside the outer training partition."""
    inner_cv = TimeSeriesSplit(n_splits=3, gap=12)

    def objective(trial: optuna.Trial) -> float:
        alpha = trial.suggest_float("alpha", 1e-3, 1e2, log=True)
        model = make_pipeline(RobustScaler(), Ridge(alpha=alpha))
        scores = cross_val_score(model, X_train, y_train, cv=inner_cv, scoring=asymmetric_scorer)
        return float(np.mean(scores))

    study = optuna.create_study(
        direction="maximize",
        sampler=optuna.samplers.TPESampler(seed=0),
    )
    study.optimize(objective, n_trials=20)
    return study


def mapie_uncertainty_options(
    X_fit: np.ndarray, y_fit: np.ndarray, X_cal: np.ndarray, y_cal: np.ndarray
) -> tuple[CrossConformalRegressor, ConformalizedQuantileRegressor, TimeSeriesRegressor]:
    """Match MAPIE 1.6 conformal method to data geometry (cross, heteroscedastic CQR, ACI)."""
    cross = CrossConformalRegressor(
        estimator=make_pipeline(RobustScaler(), Ridge(alpha=1.0)),
        confidence_level=[0.8, 0.9],
        cv=5,
        random_state=0,
    ).fit_conformalize(X_fit, y_fit)
    cqr = (
        ConformalizedQuantileRegressor(
            estimator=HistGradientBoostingRegressor(loss="quantile", random_state=0),
            confidence_level=0.9,
        )
        .fit(X_fit, y_fit)
        .conformalize(X_cal, y_cal)
    )
    aci = TimeSeriesRegressor(
        estimator=make_pipeline(RobustScaler(), Ridge(alpha=1.0)),
        method="aci",
        cv=BlockBootstrap(n_resamplings=30, n_blocks=10, random_state=0),
        agg_function="median",
        random_state=0,
    ).fit(X_fit, y_fit)
    return cross, cqr, aci


def calibrated_and_conformal_classifier(
    X_fit: np.ndarray,
    y_fit: np.ndarray,
    X_cal: np.ndarray,
    y_cal: np.ndarray,
    X_conf: np.ndarray,
    y_conf: np.ndarray,
) -> tuple[CalibratedClassifierCV, TunedThresholdClassifierCV, SplitConformalClassifier]:
    """Calibrate probabilities with FrozenEstimator, tune threshold, and conformalize on disjoint rows."""
    base = make_pipeline(StandardScaler(), LogisticRegression(random_state=0)).fit(X_fit, y_fit)
    calibrated = CalibratedClassifierCV(FrozenEstimator(base), method="sigmoid").fit(X_cal, y_cal)
    tuned = TunedThresholdClassifierCV(base, cv="prefit", refit=False, scoring="f1").fit(X_cal, y_cal)
    conformal = SplitConformalClassifier(
        estimator=base, confidence_level=[0.8, 0.9], prefit=True
    ).conformalize(X_conf, y_conf)
    return calibrated, tuned, conformal


def glm_quantile_forest_search_and_skore(
    X_train: pd.DataFrame, y_train: np.ndarray
) -> tuple[
    GeneralizedLinearRegressor,
    GeneralizedLinearRegressorCV,
    RandomForestQuantileRegressor,
    OptunaSearchCV,
    ComparisonReport,
]:
    """Compare regularized glum GLMs, quantile forests, OptunaSearchCV, and skore CV reports."""
    glm = GeneralizedLinearRegressor(
        family="gamma",
        alpha=0.1,
        scale_predictors=True,
    )
    glm_cv = GeneralizedLinearRegressorCV(
        family="tweedie",
        l1_ratio=0.5,
        scale_predictors=True,
        cv=TimeSeriesSplit(n_splits=3, gap=12),
    )
    qrf = RandomForestQuantileRegressor(n_estimators=200, random_state=0)
    search = OptunaSearchCV(
        make_pipeline(RobustScaler(), Ridge()),
        {"ridge__alpha": optuna.distributions.FloatDistribution(1e-3, 1e2, log=True)},
        cv=TimeSeriesSplit(n_splits=3, gap=12),
        n_trials=20,
        random_state=0,
    )
    splitter = TimeSeriesSplit(n_splits=3, gap=12)
    report = ComparisonReport(
        [
            CrossValidationReport(glm, X=X_train, y=y_train, splitter=splitter),
            CrossValidationReport(qrf, X=X_train, y=y_train, splitter=splitter),
        ]
    )
    return glm, glm_cv, qrf, search, report


def glassbox_scorecard_and_venn_abers(
    X_fit: pd.DataFrame,
    y_fit: np.ndarray,
    p_cal: np.ndarray,
    y_cal: np.ndarray,
    p_test: np.ndarray,
) -> tuple[
    ExplainableBoostingRegressor,
    ExplainableBoostingClassifier,
    Scorecard,
    VennAbersCalibrator,
    np.ndarray,
]:
    """Build monotone glassbox EBM, optbinning Scorecard, and standalone Venn-Abers calibrators."""
    ebm_reg = ExplainableBoostingRegressor(
        monotone_constraints=[1, 0, -1],
        interactions="3x",
        random_state=0,
    )
    ebm_clf = ExplainableBoostingClassifier(interactions=0, random_state=0).fit(X_fit, y_fit)
    ebm_clf.monotonize(0, increasing=True)

    bp = BinningProcess(variable_names=list(X_fit.columns), min_bin_size=0.05)
    scorecard = Scorecard(
        binning_process=bp,
        estimator=LogisticRegression(random_state=0),
        scaling_method="pdo_odds",
        scaling_method_params={"pdo": 20, "odds": 50, "scorecard_points": 600},
        rounding=True,
    )
    cvap = VennAbersCalibrator(
        estimator=LogisticRegression(random_state=0),
        inductive=False,
        n_splits=5,
        random_state=0,
    )
    va = VennAbers().fit(p_cal, y_cal)
    p_calibrated, _ = va.predict_proba(p_test)
    return ebm_reg, ebm_clf, scorecard, cvap, p_calibrated


def score_decomposition_and_diagnostics(
    X_val: pd.DataFrame,
    y_val: np.ndarray,
    y_pred_val: np.ndarray,
    w_val: np.ndarray,
) -> tuple[object, object]:
    """Decompose weighted held-out loss into miscalibration/discrimination/uncertainty and check conditional bias."""
    score_table = decompose(
        y_val,
        y_pred_val,
        weights=w_val,
        scoring_function=SquaredError(),
    )
    quantile_table = decompose(
        y_val,
        y_pred_val,
        weights=w_val,
        scoring_function=PinballLoss(level=0.9),
        functional="quantile",
        level=0.9,
    )
    bias_table = compute_bias(
        y_val,
        y_pred_val,
        feature=X_val.iloc[:, 0],
        weights=w_val,
        functional="mean",
    )
    plot_murphy_diagram(y_val, y_pred_val, weights=w_val, functional="mean")
    plot_reliability_diagram(y_val, y_pred_val, weights=w_val, functional="mean")
    return (score_table, quantile_table), bias_table


def pymc_hierarchical_posterior_predictive(
    X_fit: np.ndarray,
    y_fit: np.ndarray,
    group_fit: np.ndarray,
    X_val: np.ndarray,
    group_val: np.ndarray,
    n_groups: int,
) -> tuple[object, object]:
    """Fit a non-centered hierarchical PyMC 6 model with nutpie and draw held-out predictive samples."""
    coords = {"group": np.arange(n_groups), "obs": np.arange(len(y_fit))}
    with pm.Model(coords=coords) as model:
        x = pm.Data("x", X_fit, dims="obs")
        g = pm.Data("group_idx", group_fit, dims="obs")
        mu_a = pm.Normal("mu_a", mu=0.0, sigma=1.0)
        sigma_a = pm.HalfNormal("sigma_a", sigma=1.0)
        z_a = pm.Normal("z_a", mu=0.0, sigma=1.0, dims="group")
        a = pm.Deterministic("a", mu_a + z_a * sigma_a, dims="group")
        beta = pm.Normal("beta", mu=0.0, sigma=1.0)
        sigma = pm.HalfNormal("sigma", sigma=1.0)
        pm.Normal("y", mu=a[g] + beta * x, sigma=sigma, observed=y_fit, dims="obs")
        idata = pm.sample(
            draws=1000,
            tune=400,
            chains=4,
            nuts_sampler="nutpie",
            nuts={"backend": "numba"},
            random_seed=0,
        )
    with model:
        pm.set_data({"x": X_val, "group_idx": group_val}, coords={"obs": np.arange(len(X_val))})
        preds = pm.sample_posterior_predictive(idata, predictions=True, random_seed=0)
    return idata, preds
```

## Commands

1. `uvx xpo@latest catalog modeling --format json` (MCP `workflow_catalog` with `workflow: "modeling"`) lists the facts, checklist questions and recommended `packages`.
2. `uvx xpo@latest workflow survey modeling <paths> --format json` (MCP `workflow_survey`) reports `findings`, `open_questions`, `coverage` and the `packages` inventory without writing the ledger. Inspect `packages.installed` and `packages.missing` first; when a missing recommended package (`glum`, `interpret`, `optbinning`, `skore`, `model-diagnostics`, `optuna-integration`, `mapie`, `quantile-forest`, `venn-abers`, `pymc`, `shap`, `fippy`, `effector`, etc.) fits the task, ask the user whether to add it (for example `uv add <package>` or `uv add "pymc[nutpie]"`) before falling back to hand-rolled manual code.
3. `uvx xpo@latest workflow start modeling <paths> --format json` (MCP `workflow_start`) records a durable run in `.xpo/ledger.sqlite` with the same findings and questions. It refuses Python files it cannot read.
4. Answer each question with evidence through `uvx xpo@latest workflow answer <run_id> <question_id> "<reason>"` (MCP `workflow_answer`), and resume with `uvx xpo@latest workflow status <run_id>` (MCP `workflow_status`).
5. `uvx xpo@latest workflow finish <run_id>` (MCP `workflow_finish`) closes the run. It refuses a run that still holds findings or unanswered questions: fix the code and start a new run, or pass `--force` to close it with them on record.

Answer the checklist with measured evidence on development folds: estimator profile and candidate families, residuals (bias, heteroscedasticity, extrapolation), group performance, weight diagnostics (Kish ESS, `max_to_median_ratio`), purge gap, Brier/log-loss/ECE calibration, and MAPIE conformal or quantile-forest coverage. Keep the final test set out of that evidence. For local prediction attribution, held-out predictive feature importance, and feature-response curves, see the `model-explanation` playbook (xpo MCP `workflow_catalog` with `playbook: "model-explanation"`).

For compatible pipelines, cite the `xpd check`, `xpd equiv`, and xpd MCP `discovery_gate` results at the reviewed commit.

## Rules

- sklearn/manual-cv-loop
- sklearn/unscaled-pipeline-estimator
- sklearn/make-scorer-loss-direction
- sklearn/tuned-threshold-prefit-refit
- sklearn/class-weight-balanced-uncalibrated
- lightgbm/cv-regression-stratified
- lightgbm/early-stop-on-test
- lightgbm/lightgbm-manual-cv-loop
- lightgbm/sample-weight-without-eval-weight
- xgboost/cv-shuffled-time-series
- xgboost/early-stop-on-test
- xgboost/sample-weight-without-eval-weight
- optuna/unseeded-sampler
- optuna/log-distribution-nonpositive-low
- optuna/log-with-step
- optuna_integration/optuna-search-cv-deprecated-distributions
- optuna_integration/lightgbm-tuner-cv-regression-stratified
- glum/scale-predictors-without-intercept
- glum/tweedie-invalid-power
- glum/monotonic-constraints-without-formula
- quantile_forest/unseeded-quantile-forest
- quantile_forest/quantile-out-of-range
- skore/comparison-report-too-few
- skore/evaluate-invalid-string-splitter
- sklego/grouped-shrinkage-arguments
- sklego/thresholder-score
- sklego/zero-inflated-roles
- skfolio/skfolio-cpcv-zero-purge
- mapie/calibrate-on-training-rows
- mapie/aci-without-infinite-bounds
- mlforecast/intervals-without-calibration
- optbinning/binning-before-split
- optbinning/invalid-monotonic-trend
- optbinning/scorecard-scaling-config
- interpret/ebm-monotonize-with-interactions
- interpret/ebm-invalid-interactions
- interpret/ebm-unseeded-random-state
- venn_abers/venn-abers-on-training-rows
- venn_abers/cross-missing-n-splits
- venn_abers/inductive-missing-cal-size
- venn_abers/stratify-without-shuffle
- venn_abers/unseeded-calibration-split
- model_diagnostics/weights-keyword-argument
- model_diagnostics/decompose-custom-missing-functional
- model_diagnostics/invalid-functional-or-level
- model_diagnostics/diagnostics-on-training-rows
- model_diagnostics/unseeded-stochastic-diagnostics
- pymc/unseeded-sampling
- pymc/single-chain-or-unchecked-convergence
- pymc/removed-data-container
- pymc/removed-sd-parameter
- pymc/deprecated-return-inferencedata-false
- pymc/deprecated-nuts-sampler-kwargs
- pymc/deprecated-root-namespace
