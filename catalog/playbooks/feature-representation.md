# Feature transforms, target scaling, grouping and sample weighting

Choose feature transforms, target scalers, grouping tiers and training weights separately and prove each choice on identical development folds, recording the evidence in the `feature-engineering` workflow of `xpo`. Keep every supervised transformer, encoder and scaler inside the outer split, pair monotone spline bases with `positive=True`, invert target transforms in original units, and route sample weights explicitly through pipelines.

Check the `packages` inventory from `uvx xpo@latest workflow survey feature-engineering` before choosing an optional library (`skrub`, `feature_engine`, `sklego`, `optbinning`, `interpret`, `category_encoders`, `utilsforecast`, `coreforecast`, `mlforecast`, `formulaic`, `fippy`, `effector`, `tslearn`); if a fitting package is missing, ask the user whether to install it before falling back to manual code. For negative-valued heavy-tailed series such as power prices, prefer `feature_engine.transformation.ArcSinhTransformer` (`asinh`, inverted with `np.sinh`), `YeoJohnsonTransformer`, or causal `mlforecast` `SeasonalRollingMean` / `SeasonalRollingStd` and `coreforecast` `LocalRobustScaler` over `log1p` or Box-Cox. For variable-length curves or DTW analog-day features, use `tslearn` (`TimeSeriesResampler`, `TimeSeriesScalerMeanVariance(per_timeseries=False)`, `TimeSeriesImputer`, `KNeighborsTimeSeries`).

Search for the task with `uvx xpd@latest find "<task>" --category features`. Read the candidate's fit, transform, missing-value, and output contracts with `uvx xpd@latest find <symbol> --exact`. Verify that a target-dependent transform only learns from training rows. When an estimator's predictions become features, build them out of fold for downstream training and use the fitted training estimator for validation.

To apply different transformers to columns, use `sklearn.compose.ColumnTransformer` with `(name, transformer, columns)` triples, for example `ColumnTransformer([("scale", StandardScaler(), ["amount"]), ("keep", "passthrough", ["count"])])`. Unlisted columns are dropped by default. Fit the transformer inside the pipeline on each training fold and reuse it to transform validation rows. For a standalone transform, call `fit_transform(X_train)` and then `transform(X_val)` on the same instance.

Use `sklego.pandas_utils.add_lags` with negative offsets for past rows after ordering by time. For genuinely irregular timestamps, complete the time grid or use time-based features before comparing lag variants.

For positional training weights, compare the `DecayEstimator` choices `exponential`, `linear`, `sigmoid`, and `stepwise` inside chronological folds. Validate the shape and ordering of custom weights. For grouped or hierarchical predictions, compare the supported `constant`, `relative`, `equal`, and `min_n_obs` shrinkage choices and record the unseen-group fallback. Find signatures under `sklego.meta._decay_utils` and `sklego.meta._shrinkage_utils`.

## Asks

- apply different transformers to columns
- choose separate feature and target scalers and transforms
- use MonotonicSplineTransformer, IntervalEncoder, LinearEmbedder, or EstimatorTransformer in a pipeline
- compare GroupedTransformer against HierarchicalRegressor with shrinkage
- add time decay sample weights with DecayEstimator or MLForecast weight_col
- pick categorical encoders and panel lag transforms for a model
- vectorize dirty tables with skrub TableVectorizer, StringEncoder, DatetimeEncoder and SquashingScaler
- cap outliers, group rare categories, select correlated features and build lags with feature_engine
- fit constrained monotonic optimal binning or WoE encoding with optbinning OptimalBinning, ContinuousOptimalBinning, or BinningProcess
- bin and inspect nonlinear feature shape functions with interpret EBMPreprocessor or ExplainableBoostingRegressor

## Code

```python
"""Separate feature transforms, target transforms, grouping tiers and sample weights."""

import numpy as np
import pandas as pd
import sklearn
from category_encoders import CatBoostEncoder, QuantileEncoder
from category_encoders.wrapper import NestedCVWrapper
from coreforecast.scalers import LocalBoxCoxScaler
from feature_engine.encoding import RareLabelEncoder
from feature_engine.outliers import Winsorizer
from feature_engine.selection import SmartCorrelatedSelection
from feature_engine.timeseries.forecasting import LagFeatures, WindowFeatures
from interpret.utils import EBMPreprocessor
from mlforecast import MLForecast
from mlforecast.lag_transforms import RollingMean
from mlforecast.target_transforms import GlobalSklearnTransformer, LocalRobustScaler
from optbinning import BinningProcess, ContinuousOptimalBinning, OptimalBinning
from sklearn.compose import ColumnTransformer, TransformedTargetRegressor
from sklearn.linear_model import Ridge
from sklearn.pipeline import Pipeline, make_pipeline
from sklearn.preprocessing import (
    FunctionTransformer,
    PowerTransformer,
    RobustScaler,
    SplineTransformer,
    StandardScaler,
)
from sklego.meta import (
    DecayEstimator,
    GroupedRegressor,
    GroupedTransformer,
    HierarchicalRegressor,
)
from sklego.preprocessing import IntervalEncoder, MonotonicSplineTransformer
from skrub import DatetimeEncoder, SquashingScaler, StringEncoder, TableVectorizer
from utilsforecast.feature_engineering import fourier, future_exog_to_historic


def separate_feature_and_target_pipeline() -> TransformedTargetRegressor:
    """Scale numeric predictors with RobustScaler, periodic splines and monotone I-splines,
    encode skewed categories out of fold, and transform the target independently."""
    preprocess = ColumnTransformer(
        [
            ("load_monotone", MonotonicSplineTransformer(n_knots=5, knots="quantile"), ["load"]),
            ("hour_periodic", SplineTransformer(n_knots=6, extrapolation="periodic"), ["hour"]),
            ("wind_robust", RobustScaler(), ["wind"]),
            (
                "zone_quantile",
                NestedCVWrapper(QuantileEncoder(cols=["zone"], quantile=0.5), cv=5, random_state=0),
                ["zone"],
            ),
        ]
    )
    regressor = Pipeline(
        [
            ("prep", preprocess),
            ("model", Ridge(alpha=1.0, positive=True)),
        ]
    )
    return TransformedTargetRegressor(
        regressor=regressor,
        transformer=PowerTransformer(method="yeo-johnson"),
    )


def supervised_monotonic_feature_pipeline() -> Pipeline:
    """Place supervised IntervalEncoder and CatBoostEncoder inside the CV pipeline."""
    preprocess = ColumnTransformer(
        [
            ("bent_load", IntervalEncoder(n_chunks=8, method="increasing"), ["load"]),
            ("ordered_zone", CatBoostEncoder(cols=["zone"], random_state=0), ["zone"]),
        ]
    )
    return Pipeline([("prep", preprocess), ("model", Ridge(alpha=1.0, positive=True))])


def grouped_transform_vs_hierarchical() -> tuple[Pipeline, HierarchicalRegressor]:
    """Compare Tier 2 grouped scaling against Tier 3 hierarchical shrinkage."""
    grouped_scale = make_pipeline(
        GroupedTransformer(StandardScaler(), groups=["hour"], use_global_model=True),
        Ridge(alpha=1.0),
    )
    hierarchical = HierarchicalRegressor(
        Ridge(alpha=1.0),
        groups=["hour"],
        shrinkage="relative",
        fallback_method="parent",
    )
    return grouped_scale, hierarchical


def decayed_and_routed_pipelines() -> tuple[GroupedRegressor, Pipeline]:
    """Nest DecayEstimator inside GroupedRegressor for panels, and route sample_weight."""
    decayed = DecayEstimator(
        Ridge(alpha=1.0),
        decay_func="exponential",
        decay_kwargs={"decay_rate": 0.99},
    )
    grouped_decay = GroupedRegressor(decayed, groups=["zone"])
    with sklearn.config_context(enable_metadata_routing=True):
        routed = Pipeline(
            [
                ("scale", StandardScaler().set_fit_request(sample_weight=False)),
                ("model", Ridge(alpha=1.0).set_fit_request(sample_weight=True)),
            ]
        )
    return grouped_decay, routed


def panel_forecast_representation(
    panel_df: pd.DataFrame, horizon: int = 24
) -> tuple[MLForecast, pd.DataFrame, pd.DataFrame, LocalBoxCoxScaler]:
    """Build Fourier and lagged historic exogenous features with reversible panel transforms."""
    with_fourier, future_fourier = fourier(panel_df, freq="h", season_length=24, k=3, h=horizon)
    train_df, future_exog = future_exog_to_historic(
        with_fourier, freq="h", features=["load"], h=horizon
    )
    local_boxcox = LocalBoxCoxScaler(method="guerrero", season_length=24)
    with sklearn.config_context(enable_metadata_routing=True):
        pipe = Pipeline(
            [
                ("scale", StandardScaler().set_fit_request(sample_weight=False)),
                ("model", Ridge(alpha=1.0).set_fit_request(sample_weight=True)),
            ]
        )
        forecaster = MLForecast(
            models={"pipe": pipe},
            freq="h",
            lags=[1, 24],
            lag_transforms={24: [RollingMean(window_size=7, groupby=["zone"])]},
            target_transforms=[
                LocalRobustScaler(scale="iqr"),
                GlobalSklearnTransformer(FunctionTransformer(np.log1p, inverse_func=np.expm1)),
            ],
        )
        forecaster.fit(train_df, static_features=["zone"], weight_col="sample_w")
    return forecaster, future_fourier, future_exog, local_boxcox


def skrub_and_feature_engine_pipeline() -> tuple[Pipeline, Pipeline]:
    """Vectorize mixed tables with skrub and cap, select, and lag features with feature_engine."""
    dirty_table_pipe = Pipeline(
        [
            (
                "vectorize",
                TableVectorizer(
                    high_cardinality=StringEncoder(n_components=16, random_state=0),
                    datetime=DatetimeEncoder(periodic_encoding="spline"),
                ),
            ),
            ("squash", SquashingScaler()),
            ("model", Ridge(alpha=1.0)),
        ]
    )
    engineered_pipe = Pipeline(
        [
            ("rare", RareLabelEncoder(tol=0.05, n_categories=5, variables=["zone"])),
            ("cap", Winsorizer(capping_method="quantiles", tail="both", fold=0.05)),
            ("lags", LagFeatures(variables=["load"], periods=[1, 24])),
            ("roll", WindowFeatures(variables=["load"], window=[24], periods=1)),
            (
                "dedup_corr",
                SmartCorrelatedSelection(
                    threshold=0.95,
                    missing_values="ignore",
                    selection_method="variance",
                ),
            ),
            ("model", Ridge(alpha=1.0)),
        ]
    )
    return dirty_table_pipe, engineered_pipe


def monotonic_binning_and_ebm_preprocessing() -> (
    tuple[Pipeline, OptimalBinning, ContinuousOptimalBinning, EBMPreprocessor]
):
    """Fit constrained monotonic WoE/mean binning inside a CV pipeline and configure EBM binning."""
    binning_process = BinningProcess(
        variable_names=["income", "utilization", "segment"],
        categorical_variables=["segment"],
        min_bin_size=0.05,
        binning_fit_params={
            "income": {"monotonic_trend": "descending"},
            "utilization": {"monotonic_trend": "ascending"},
        },
    )
    monotone_woe_pipe = Pipeline(
        [
            ("binning", binning_process),
            ("model", Ridge(alpha=1.0)),
        ]
    )
    binary_binner = OptimalBinning(name="utilization", monotonic_trend="ascending", min_bin_size=0.05)
    cont_binner = ContinuousOptimalBinning(name="load", monotonic_trend="auto_asc_desc", min_bin_size=0.05)
    ebm_prep = EBMPreprocessor(max_bins=256, binning="quantile", min_samples_bin=5)
    return monotone_woe_pipe, binary_binner, cont_binner, ebm_prep
```

## Commands

1. `uvx xpd@latest check <file> --format json` checks all bundled feature library rule packs statically before fitting.
2. `uvx xpo@latest catalog feature-engineering --format json` (MCP `workflow_catalog` with `workflow: "feature-engineering"`) lists the facts, checklist questions and recommended `packages`.
4. `uvx xpo@latest workflow survey feature-engineering <paths> --format json` (MCP `workflow_survey`) reports `findings`, `open_questions`, `coverage` and the `packages` inventory without writing the ledger.
3. `uvx xpo@latest workflow start feature-engineering <paths> --format json` (MCP `workflow_start`) records a durable run in `.xpo/ledger.sqlite` with the same findings and questions. It refuses Python files it cannot read.
5. Answer each question with evidence through `uvx xpo@latest workflow answer <run_id> <question_id> "<reason>"` (MCP `workflow_answer`), and resume with `uvx xpo@latest workflow status <run_id>` (MCP `workflow_status`).
6. `uvx xpo@latest workflow finish <run_id>` (MCP `workflow_finish`) closes the run. It refuses a run that still holds findings or unanswered questions: fix the code and start a new run, or pass `--force` to close it with them on record.

Record the fold evidence for each choice (baseline and paired variants, target profile and drift, group structure) in the answer reasons, including the ablation scorer and the feature exclusions.

## Rules

- sklearn/transformed-target-pair
- sklearn/transformed-target-pipeline-weight
- sklearn/metadata-routing
- sklearn/pipeline-fit-params
- sklego/decay-without-sample-weight
- sklego/grouped-shrinkage-arguments
- sklego/monotonic-spline-without-positive
- sklego/interval-encoder-ignored-span
- category_encoders/encoder-noise-without-seed
- coreforecast/local-robust-invalid-scale
- coreforecast/boxcox-guerrero-without-season-length
- mlforecast/global-target-without-inverse
- mlforecast/target-robust-invalid-scale
- mlforecast/weight-col-on-pipeline
- utilsforecast/future-exog-zero-horizon
- skrub/string-encoder-hashing-vocabulary
- skrub/minhash-odd-components-minmax
- feature_engine/quantiles-capping-invalid-fold
- feature_engine/forecasting-nonpositive-periods
- feature_engine/smart-corr-missing-values-raise
- optbinning/binning-before-split
- optbinning/invalid-monotonic-trend
- optbinning/user-splits-fixed-without-user-splits
- optbinning/invalid-bin-size
- optbinning/continuous-binning-woe-metric
- interpret/ebm-monotonize-with-interactions
- interpret/ebm-invalid-monotonize-args
- interpret/ebm-unseeded-random-state
