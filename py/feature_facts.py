"""Measure baseline and candidate features, target drift, group structure and variants in folds."""

from __future__ import annotations

import hashlib
import importlib
import json
import random
import runpy
import sys
from contextlib import AbstractContextManager, nullcontext, redirect_stdout
from itertools import combinations
from pathlib import Path
from typing import Any, Protocol

import numpy as np
import pandas as pd

MINIMUM_SPLITS = 2
MINIMUM_PAIRS = 3
CORRELATION_THRESHOLD = 0.95
MIN_SKEW_COUNT = 3
OUTLIER_IQR_MULTIPLIER = 1.5
SMALL_GROUP_THRESHOLD = 30
MIN_GROUP_SPREAD_SIZE = 2
MIN_GROUP_CORR_SIZE = 5
MIN_HALF_SPLIT_SIZE = 4
VARIANT_CATEGORIES = frozenset({"feature-transforms", "target-transforms", "grouping", "weighting"})


def fingerprint(value: object) -> str:
    encoded = json.dumps(value, default=str, separators=(",", ":")).encode()
    return hashlib.sha256(encoded).hexdigest()


def require(condition: object, reason: str) -> None:
    if not condition:
        raise ValueError(reason)


def split_evidence(
    frame: pd.DataFrame, train: pd.Index, validation: pd.Index, config: dict[str, Any]
) -> dict[str, Any]:
    require(len(train) > 0 and len(validation) > 0, "inner fold has an empty side")
    require(train.is_unique and validation.is_unique, "inner fold contains duplicate row IDs")
    require(
        train.isin(frame.index).all() and validation.isin(frame.index).all(),
        "inner fold contains unknown row IDs",
    )
    require(train.intersection(validation).empty, "inner fold train and validation rows overlap")
    evidence: dict[str, Any] = {"overlap": 0}
    mode = config["mode"]
    if mode in ("time", "both"):
        prediction = pd.to_datetime(frame[config["prediction_time"]], utc=True)
        published = pd.to_datetime(frame[config["label_available_time"]], utc=True)
        cutoff = prediction.loc[validation].min()
        require(
            prediction.notna().all()
            and prediction.is_monotonic_increasing
            and prediction.loc[train].is_monotonic_increasing
            and prediction.loc[validation].is_monotonic_increasing,
            "prediction timestamps must be present and sorted",
        )
        latest_train = prediction.loc[train].max()
        require(
            latest_train < cutoff, "inner training prediction timestamps reach validation cutoff"
        )
        train_labels = published.loc[train]
        latest_label = train_labels.max()
        require(
            train_labels.notna().all() and latest_label <= cutoff,
            "inner training label was unavailable at validation cutoff",
        )
        evidence.update(
            train_latest=latest_train.isoformat(),
            validation_cutoff=cutoff.isoformat(),
            train_label_latest=latest_label.isoformat(),
        )
    if mode in ("group", "both"):
        groups = frame[config["group"]]
        tr, va = groups.loc[train], groups.loc[validation]
        require(tr.notna().all() and va.notna().all(), "inner fold has a missing group")
        require(set(tr).isdisjoint(va), "inner training and validation groups overlap")
        evidence["group_overlap"] = 0
    return evidence


def unseen_levels(train: pd.Series, validation: pd.Series) -> dict[str, Any]:
    known = train.dropna()
    observed = validation.dropna()
    count = int((~observed.isin(known)).sum())
    return {
        "numerator": count,
        "denominator": len(observed),
        "rate": count / len(observed) if len(observed) else None,
        "missing": len(validation) - len(observed),
        "reason": None if len(observed) else "No nonmissing validation levels",
    }


def numeric_distribution(usable: pd.Series) -> dict[str, Any]:
    array = usable.to_numpy(dtype=float)
    q1, median, q3 = np.quantile(array, [0.25, 0.5, 0.75])
    iqr = float(q3 - q1)
    centered = array - float(array.mean())
    variance = float(np.mean(centered**2))
    skew = (
        float(np.mean(centered**3) / (variance**1.5))
        if len(array) >= MIN_SKEW_COUNT and variance > 0.0
        else 0.0
    )
    low = q1 - OUTLIER_IQR_MULTIPLIER * iqr
    high = q3 + OUTLIER_IQR_MULTIPLIER * iqr
    outliers = int(np.sum((array < low) | (array > high)))
    return {
        "min": float(np.min(array)),
        "max": float(np.max(array)),
        "median": float(median),
        "iqr": iqr,
        "skew": skew,
        "zero_share": float(np.mean(array == 0.0)),
        "outlier_share": outliers / len(array),
    }


def target_relationship(usable: pd.Series, train_y: pd.Series) -> dict[str, float | None]:
    if not pd.api.types.is_numeric_dtype(train_y):
        return {"pearson_r": None, "spearman_rho": None, "nonlinearity_gap": None}
    clean_y = train_y.replace([np.inf, -np.inf], np.nan).dropna()
    pairs = pd.concat([usable, clean_y], axis=1, join="inner")
    if len(pairs) < MINIMUM_PAIRS or min(pairs.nunique()) < MINIMUM_SPLITS:
        return {"pearson_r": None, "spearman_rho": None, "nonlinearity_gap": None}
    pearson = float(np.clip(pairs.iloc[:, 0].corr(pairs.iloc[:, 1]), -1.0, 1.0))
    ranks = pairs.rank()
    spearman = float(np.clip(ranks.iloc[:, 0].corr(ranks.iloc[:, 1]), -1.0, 1.0))
    if not (np.isfinite(pearson) and np.isfinite(spearman)):
        return {"pearson_r": None, "spearman_rho": None, "nonlinearity_gap": None}
    return {
        "pearson_r": pearson,
        "spearman_rho": spearman,
        "nonlinearity_gap": float(abs(spearman) - abs(pearson)),
    }


def training_stability(
    values: pd.Series, train_y: pd.Series, *, categorical: bool
) -> tuple[dict[str, Any], pd.Series]:
    usable = values.dropna() if categorical else values.replace([np.inf, -np.inf], np.nan).dropna()
    result: dict[str, Any] = {
        "usable_count": len(usable),
        "missing_share": 1 - len(usable) / len(values),
    }
    if categorical:
        return {**result, "levels": usable.nunique()}, usable
    if not len(usable):
        return {
            **result,
            "median": None,
            "iqr": None,
            "reason": "No finite training values",
        }, usable
    stats = numeric_distribution(usable)
    relation = target_relationship(usable, train_y)
    return {
        **result,
        "median": stats["median"],
        "iqr": stats["iqr"],
        "min": stats["min"],
        "skew": stats["skew"],
        "zero_share": stats["zero_share"],
        "outlier_share": stats["outlier_share"],
        **relation,
        "reason": None,
    }, usable


def baseline_stability(tr: pd.DataFrame, baseline: list[str], train_y: pd.Series) -> dict[str, Any]:
    profiles: dict[str, Any] = {}
    for column in baseline:
        if column not in tr.columns:
            continue
        series = tr[column]
        categorical = not pd.api.types.is_numeric_dtype(series)
        profiles[column], _ = training_stability(series, train_y, categorical=categorical)
    return profiles


def intra_fold_drift(usable: pd.Series) -> dict[str, float | None]:
    if len(usable) < MIN_HALF_SPLIT_SIZE:
        return {"early_vs_late_median_shift": None, "early_vs_late_iqr_ratio": None}
    array = usable.to_numpy(dtype=float)
    half = len(array) // 2
    early, late = array[:half], array[half:]
    e_q1, e_med, e_q3 = np.quantile(early, [0.25, 0.5, 0.75])
    l_q1, l_med, l_q3 = np.quantile(late, [0.25, 0.5, 0.75])
    early_iqr = float(e_q3 - e_q1)
    late_iqr = float(l_q3 - l_q1)
    return {
        "early_vs_late_median_shift": float(l_med - e_med),
        "early_vs_late_iqr_ratio": float(late_iqr / early_iqr) if early_iqr > 0.0 else None,
    }


def target_profile(train_y: pd.Series, validation_y: pd.Series) -> dict[str, Any]:
    base: dict[str, Any] = {
        "usable_count": 0,
        "missing_share": 1.0,
        "min": None,
        "max": None,
        "median": None,
        "iqr": None,
        "skew": None,
        "zero_share": None,
        "outlier_share": None,
        "has_negative": False,
        "has_nonpositive": False,
        "positive_only": False,
        "early_vs_late_median_shift": None,
        "early_vs_late_iqr_ratio": None,
        "val_vs_train_median_shift": None,
        "reason": None,
    }
    if not pd.api.types.is_numeric_dtype(train_y):
        return {**base, "reason": "Non-numeric target"}
    usable = train_y.replace([np.inf, -np.inf], np.nan).dropna()
    missing_share = 1 - len(usable) / len(train_y)
    if not len(usable):
        return {**base, "missing_share": missing_share, "reason": "No finite target values"}
    stats = numeric_distribution(usable)
    minimum = stats["min"]
    val_usable = (
        validation_y.replace([np.inf, -np.inf], np.nan).dropna()
        if pd.api.types.is_numeric_dtype(validation_y)
        else pd.Series(dtype=float)
    )
    val_shift = float(val_usable.median()) - stats["median"] if len(val_usable) else None
    return {
        "usable_count": len(usable),
        "missing_share": missing_share,
        **stats,
        "has_negative": minimum < 0.0,
        "has_nonpositive": minimum <= 0.0,
        "positive_only": minimum > 0.0,
        **intra_fold_drift(usable),
        "val_vs_train_median_shift": val_shift,
        "reason": None,
    }


def resolved_group_columns(config: dict[str, Any], manifest: dict[str, Any]) -> list[str]:
    ordered: list[str] = []
    sources: list[str] = [
        *config.get("group_columns", []),
        *manifest.get("pipeline", {}).get("group_cols", []),
    ]
    if config.get("group"):
        sources.append(config["group"])
    for column in sources:
        if column and column not in ordered:
            ordered.append(column)
    return ordered


def column_group_heterogeneity(
    frame: pd.DataFrame, *, numeric_target: bool
) -> tuple[float | None, float | None]:
    spreads: list[float] = []
    rhos: list[float] = []
    for _, part in frame.groupby("g", sort=False):
        if len(part) >= MIN_GROUP_SPREAD_SIZE:
            q1, q3 = np.quantile(part["x"].to_numpy(dtype=float), [0.25, 0.75])
            spread = float(q3 - q1)
            if spread > 0.0:
                spreads.append(spread)
        if (
            numeric_target
            and len(part) >= MIN_GROUP_CORR_SIZE
            and part["x"].nunique() >= MINIMUM_SPLITS
            and part["y"].nunique() >= MINIMUM_SPLITS
        ):
            rho = float(np.clip(part["x"].rank().corr(part["y"].rank()), -1.0, 1.0))
            if np.isfinite(rho):
                rhos.append(rho)
    scale_ratio = float(max(spreads) / min(spreads)) if len(spreads) >= MINIMUM_SPLITS else None
    corr_range = float(max(rhos) - min(rhos)) if len(rhos) >= MINIMUM_SPLITS else None
    return scale_ratio, corr_range


def group_predictor_heterogeneity(
    train_groups: pd.Series,
    tr: pd.DataFrame,
    train_y: pd.Series,
    group_col: str,
) -> tuple[float | None, float | None]:
    max_scale_ratio: float | None = None
    max_corr_range: float | None = None
    numeric_target = pd.api.types.is_numeric_dtype(train_y)
    for column in tr.columns:
        if column == group_col or not pd.api.types.is_numeric_dtype(tr[column]):
            continue
        frame = pd.DataFrame({"g": train_groups, "x": tr[column], "y": train_y})
        frame = frame.replace([np.inf, -np.inf], np.nan).dropna()
        if len(frame) < MINIMUM_PAIRS:
            continue
        ratio, corr_range = column_group_heterogeneity(frame, numeric_target=numeric_target)
        if ratio is not None:
            max_scale_ratio = ratio if max_scale_ratio is None else max(max_scale_ratio, ratio)
        if corr_range is not None:
            max_corr_range = (
                corr_range if max_corr_range is None else max(max_corr_range, corr_range)
            )
    return max_scale_ratio, max_corr_range


def group_column_stats(
    groups: tuple[pd.Series, pd.Series],
    tr: pd.DataFrame,
    train_y: pd.Series,
    group_col: str,
) -> dict[str, Any]:
    train_groups, validation_groups = groups
    known = train_groups.dropna()
    counts = known.value_counts()
    group_count = len(counts)
    sizes = counts.to_numpy(dtype=float)
    observed_val = validation_groups.dropna()
    unseen_groups = int((~observed_val.isin(known)).sum())
    eta_squared: float | None = None
    spread_ratio: float | None = None
    if pd.api.types.is_numeric_dtype(train_y) and group_count >= MINIMUM_SPLITS:
        paired = pd.DataFrame({"g": train_groups, "y": train_y}).replace([np.inf, -np.inf], np.nan)
        paired = paired.dropna()
        if len(paired) >= MINIMUM_PAIRS:
            y_all = paired["y"].to_numpy(dtype=float)
            grand_mean = float(y_all.mean())
            ss_total = float(np.sum((y_all - grand_mean) ** 2))
            if ss_total > 0.0:
                grouped = paired.groupby("g", sort=False)["y"]
                ss_between = float(
                    sum(
                        len(series) * (float(series.mean()) - grand_mean) ** 2
                        for _, series in grouped
                    )
                )
                eta_squared = float(np.clip(ss_between / ss_total, 0.0, 1.0))
                spreads = []
                for _, series in grouped:
                    if len(series) >= MIN_GROUP_SPREAD_SIZE:
                        q1, q3 = np.quantile(series.to_numpy(dtype=float), [0.25, 0.75])
                        spread = float(q3 - q1)
                        if spread > 0.0:
                            spreads.append(spread)
                if len(spreads) >= MINIMUM_SPLITS:
                    spread_ratio = float(max(spreads) / min(spreads))
    feature_scale_ratio, within_group_corr_range = (
        group_predictor_heterogeneity(train_groups, tr, train_y, group_col)
        if group_count >= MINIMUM_SPLITS
        else (None, None)
    )
    return {
        "group_count": group_count,
        "min_group_size": int(sizes.min()) if group_count else 0,
        "median_group_size": float(np.median(sizes)) if group_count else 0.0,
        "small_groups": int(np.sum(sizes < SMALL_GROUP_THRESHOLD)) if group_count else 0,
        "target_eta_squared": eta_squared,
        "target_spread_ratio": spread_ratio,
        "feature_scale_ratio": feature_scale_ratio,
        "within_group_corr_range": within_group_corr_range,
        "unseen_groups": unseen_groups,
    }


def measure_groups(
    config: dict[str, Any],
    manifest: dict[str, Any],
    frames: tuple[pd.DataFrame, pd.DataFrame, pd.DataFrame],
    indices: tuple[pd.Index, pd.Index],
    train_y: pd.Series,
) -> dict[str, Any]:
    frame, tr, va = frames
    train, validation = indices
    result: dict[str, Any] = {}
    for column in resolved_group_columns(config, manifest):
        if column in tr.columns and column in va.columns:
            tr_col, va_col = tr[column], va[column]
        elif column in frame.columns:
            tr_col, va_col = frame.loc[train, column], frame.loc[validation, column]
        else:
            msg = f"declared group column {column!r} not found in development or feature matrices"
            raise ValueError(msg)
        result[column] = group_column_stats((tr_col, va_col), tr, train_y, column)
    return result


def collinearity(numeric: dict[str, pd.Series]) -> dict[str, Any]:
    edges = []
    components: list[set[str]] = []
    for left, right in combinations(sorted(numeric), 2):
        pairs = pd.concat([numeric[left], numeric[right]], axis=1, join="inner")
        if len(pairs) < MINIMUM_PAIRS or min(pairs.nunique()) < MINIMUM_SPLITS:
            continue
        ranks = pairs.rank()
        coefficient = float(np.clip(ranks.iloc[:, 0].corr(ranks.iloc[:, 1]), -1, 1))
        if abs(coefficient) < CORRELATION_THRESHOLD:
            continue
        edges.append(
            {"left": left, "right": right, "coefficient": coefficient, "pairs": len(pairs)}
        )
        component = {left, right}
        disjoint = []
        for previous in components:
            if previous.isdisjoint(component):
                disjoint.append(previous)
            else:
                component.update(previous)
        components = [*disjoint, component]
    return {"edges": edges, "components": sorted(sorted(component) for component in components)}


class Fittable(Protocol):
    def fit(self, features: pd.DataFrame, target: pd.Series, **kwargs: object) -> object: ...


def routing_context(*, enabled: bool) -> AbstractContextManager[None]:
    if not enabled:
        return nullcontext()
    sklearn = importlib.import_module("sklearn")
    return sklearn.config_context(enable_metadata_routing=True)


def score_estimator(
    config: dict[str, Any],
    estimator: Fittable,
    columns: list[str],
    data: tuple[tuple[pd.DataFrame, pd.Series], tuple[pd.DataFrame, pd.Series]],
    *,
    fit_kwargs: dict[str, Any] | None = None,
) -> float:
    (train_features, train_y), (validation_features, validation_y) = data
    estimator.fit(train_features.loc[:, columns], train_y, **(fit_kwargs or {}))
    return float(config["score"](estimator, validation_features.loc[:, columns], validation_y))


def summarize_feature_weights(weights: object, *, eval_weighted: bool) -> dict[str, Any]:
    array = np.asarray(weights, dtype=float).ravel()
    count = int(array.size)
    finite_mask = np.isfinite(array)
    nonfinite_count = int(np.sum(~finite_mask))
    finite = array[finite_mask]
    negative_count = int(np.sum(finite < 0.0))
    zero_share = float(np.sum(finite == 0.0) / count) if count > 0 else None
    positive = finite[finite > 0.0]
    max_to_median_ratio: float | None = None
    if positive.size > 0:
        ratio = float(np.max(positive) / np.median(positive))
        max_to_median_ratio = ratio if np.isfinite(ratio) else None
    ess: float | None = None
    ess_share: float | None = None
    if count > 0 and nonfinite_count == 0 and negative_count == 0:
        total = float(np.sum(finite))
        sum_sq = float(np.sum(np.square(finite)))
        if sum_sq > 0.0:
            raw_ess = (total * total) / sum_sq
            if np.isfinite(raw_ess):
                ess = float(raw_ess)
                ess_share = float(raw_ess / count)
        else:
            ess = 0.0
            ess_share = 0.0
    return {
        "n": count,
        "nonfinite_count": nonfinite_count,
        "negative_count": negative_count,
        "zero_share": zero_share,
        "max_to_median_ratio": max_to_median_ratio,
        "ess": ess,
        "ess_share": ess_share,
        "eval_weighted": eval_weighted,
    }


def resolve_fold_weights(
    config: dict[str, Any], frame: pd.DataFrame, train: pd.Index
) -> object | None:
    spec = config.get("sample_weight")
    if spec is None:
        return None
    if callable(spec):
        return spec(frame.loc[train])
    if isinstance(spec, str):
        require(spec in frame.columns, f"sample_weight column {spec!r} not found in development")
        return frame.loc[train, spec]
    if isinstance(spec, pd.Series):
        return spec.loc[train]
    array = np.asarray(spec)
    require(len(array) == len(frame), "sample_weight length must match development rows")
    positions = frame.index.get_indexer(train)
    return array[positions]


def score_variant(
    config: dict[str, Any],
    columns: list[str],
    train: tuple[pd.DataFrame, pd.Series],
    validation: tuple[pd.DataFrame, pd.Series],
    *,
    fit_kwargs: dict[str, Any] | None = None,
) -> float:
    random.seed(0)
    estimator = config["make_estimator"](columns)
    return score_estimator(config, estimator, columns, (train, validation), fit_kwargs=fit_kwargs)


def parse_variant_spec(
    name: str, spec: object, default_columns: list[str], raw_train: pd.DataFrame
) -> tuple[list[str], Any, dict[str, Any], bool, str | None, bool]:
    if callable(spec):
        return default_columns, spec, {}, False, None, False
    if not isinstance(spec, dict):
        msg = f"variant {name!r} must be a callable or a mapping"
        raise TypeError(msg)
    columns = list(spec.get("columns") or default_columns)
    maker = spec["make_estimator"]
    fit_kwargs: dict[str, Any] = {}
    if "fit_params" in spec:
        fit_kwargs.update(spec["fit_params"](raw_train))
    if "sample_weight" in spec:
        fit_kwargs["sample_weight"] = spec["sample_weight"](raw_train)
    metadata_routing = bool(spec.get("metadata_routing", False))
    category = spec.get("category")
    if category is not None:
        require(
            category in VARIANT_CATEGORIES,
            f"variant {name!r} has unsupported category {category!r}",
        )
    eval_weighted = bool(spec.get("eval_weighted", False))
    return columns, maker, fit_kwargs, metadata_routing, category, eval_weighted


def measure_variants(
    config: dict[str, Any],
    baseline: tuple[list[str], float],
    raw_train: pd.DataFrame,
    data: tuple[tuple[pd.DataFrame, pd.Series], tuple[pd.DataFrame, pd.Series]],
    *,
    base_fit_kwargs: dict[str, Any] | None = None,
) -> dict[str, Any]:
    baseline_cols, baseline_score = baseline
    train, validation = data
    specs = config.get("variants") or {}
    if not specs:
        return {}
    default_columns = list(config.get("variant_columns") or baseline_cols)
    reference_cache: dict[tuple[str, ...], float] = {tuple(baseline_cols): baseline_score}
    results: dict[str, Any] = {}
    for name, spec in specs.items():
        columns, maker, fit_kwargs, routed, category, eval_weighted = parse_variant_spec(
            name, spec, default_columns, raw_train
        )
        key = tuple(columns)
        if key not in reference_cache:
            reference_cache[key] = score_variant(
                config, columns, train, validation, fit_kwargs=base_fit_kwargs
            )
        reference_score = reference_cache[key]
        random.seed(0)
        with routing_context(enabled=routed):
            estimator = maker(columns)
            score = score_estimator(
                config, estimator, columns, (train, validation), fit_kwargs=fit_kwargs
            )
        improvement = (
            reference_score - score if config["direction"] == "loss" else score - reference_score
        )
        entry: dict[str, Any] = {
            "score": score,
            "reference_score": reference_score,
            "improvement": improvement,
        }
        if category is not None:
            entry["category"] = category
        if fit_kwargs.get("sample_weight") is not None:
            entry["weight_diagnostics"] = summarize_feature_weights(
                fit_kwargs["sample_weight"], eval_weighted=eval_weighted
            )
        results[name] = entry
    return results


def measure_fold(
    config: dict[str, Any],
    manifest: dict[str, Any],
    frame: pd.DataFrame,
    train: pd.Index,
    validation: pd.Index,
) -> dict[str, Any]:
    target = manifest["target"]
    train_y, validation_y = frame.loc[train, target], frame.loc[validation, target]
    predictors = frame.drop(columns=target)
    random.seed(0)
    tr, va, categories = config["build_features"](
        predictors.loc[train], train_y.copy(), predictors.loc[validation]
    )
    require(
        tr.index.equals(train) and va.index.equals(validation),
        "feature matrices changed fold row IDs",
    )
    require(
        tr.columns.is_unique and va.columns.is_unique, "feature matrices have duplicate columns"
    )
    fold_weights = resolve_fold_weights(config, frame, train)
    base_fit_kwargs = {"sample_weight": fold_weights} if fold_weights is not None else None
    baseline = manifest["baseline"]
    baseline_score = score_variant(
        config, baseline, (tr, train_y), (va, validation_y), fit_kwargs=base_fit_kwargs
    )
    stability, unseen, numeric, ablation = {}, {}, {}, {}
    for feature in manifest["features"]:
        if feature["kind"] != "feature":
            continue
        feature_id, column = feature["id"], feature["column"]
        categorical = feature_id in categories
        if categorical:
            raw_train, raw_validation = categories[feature_id]
            require(
                raw_train.index.equals(train) and raw_validation.index.equals(validation),
                "categorical levels changed fold row IDs",
            )
            unseen[feature_id] = unseen_levels(raw_train, raw_validation)
        else:
            raw_train = tr[column]
            require(
                pd.api.types.is_numeric_dtype(raw_train), "categorical feature needs raw levels"
            )
        stability[feature_id], usable = training_stability(
            raw_train, train_y, categorical=categorical
        )
        if not categorical:
            numeric[feature_id] = usable
        score = score_variant(
            config,
            [*baseline, column],
            (tr, train_y),
            (va, validation_y),
            fit_kwargs=base_fit_kwargs,
        )
        improvement = (
            baseline_score - score if config["direction"] == "loss" else score - baseline_score
        )
        ablation[feature_id] = {"score": score, "improvement": improvement}
    result: dict[str, Any] = {
        "baseline_score": baseline_score,
        "baseline_stability": baseline_stability(tr, baseline, train_y),
        "target_profile": target_profile(train_y, validation_y),
        "group_structure": measure_groups(
            config, manifest, (frame, tr, va), (train, validation), train_y
        ),
        "variants": measure_variants(
            config,
            (baseline, baseline_score),
            frame.loc[train],
            ((tr, train_y), (va, validation_y)),
            base_fit_kwargs=base_fit_kwargs,
        ),
        "stability": stability,
        "unseen": unseen,
        "clusters": collinearity(numeric),
        "ablation": ablation,
    }
    if fold_weights is not None:
        result["weight_diagnostics"] = summarize_feature_weights(
            fold_weights, eval_weighted=bool(config.get("eval_weighted", False))
        )
    return result


def measure_features(config: dict[str, Any], manifest: dict[str, Any]) -> dict[str, Any]:
    frame = config["development"]
    require(frame.index.is_unique and not frame.index.hasnans, "development needs unique row IDs")
    require(frame.columns.is_unique, "development has duplicate columns")
    mode, direction = config["mode"], config["direction"]
    require(mode in ("time", "group", "both", "iid"), "unsupported inner split mode")
    require(
        mode != "iid" or bool(config.get("justification", "").strip()), "IID needs justification"
    )
    require(direction in ("loss", "gain"), "metric direction must be loss or gain")
    splits = [(pd.Index(train), pd.Index(validation)) for train, validation in config["splits"]]
    memberships = [(train.tolist(), validation.tolist()) for train, validation in splits]
    require(
        len({fingerprint(pair) for pair in memberships}) == len(splits) >= MINIMUM_SPLITS,
        "development needs at least two distinct inner splits",
    )
    boundaries = [split_evidence(frame, train, validation, config) for train, validation in splits]
    development_hash = pd.util.hash_pandas_object(frame, index=True).tolist()
    return {
        "schema_version": 1,
        "protocol": {
            "development_fingerprint": fingerprint([frame.columns.tolist(), development_hash]),
            "split_fingerprint": fingerprint(memberships),
            "development_rows": len(frame),
            "mode": mode,
            "baseline": manifest["baseline"],
            "metric": config["metric"],
            "direction": direction,
            "justification": config.get("justification"),
        },
        "folds": [
            {
                "id": index,
                "train_count": len(train),
                "validation_count": len(validation),
                "boundary": boundary,
                **measure_fold(config, manifest, frame, train, validation),
            }
            for index, ((train, validation), boundary) in enumerate(
                zip(splits, boundaries, strict=True), start=1
            )
        ],
    }


def main() -> None:
    adapter = Path(sys.argv[1])
    sys.path.insert(0, str(adapter.parent))
    with redirect_stdout(sys.stderr):
        manifest = json.loads(Path("feature-engineering.json").read_text(encoding="utf-8"))
        config = runpy.run_path(str(adapter))["review"]()
        facts = measure_features(config, manifest)
    print(json.dumps(facts, allow_nan=False))


if __name__ == "__main__":
    try:
        main()
    except (AttributeError, ImportError, KeyError, OSError, TypeError, ValueError) as error:
        print(json.dumps({"error": str(error)}))
        sys.exit(2)
