"""Measure validation folds with the project's Python environment."""

from __future__ import annotations

import inspect
import json
import statistics
import sys
from contextlib import redirect_stdout
from dataclasses import dataclass
from datetime import UTC, datetime, timedelta
from importlib.util import module_from_spec, spec_from_file_location
from itertools import combinations
from math import isfinite
from numbers import Integral
from pathlib import Path
from typing import TYPE_CHECKING, Protocol

import numpy as np
from sklearn.base import clone, is_classifier
from sklearn.dummy import DummyClassifier, DummyRegressor
from sklearn.metrics import get_scorer

if TYPE_CHECKING:
    from collections.abc import Callable

ROLES = ("fit", "early_stopping", "calibration", "validation")
SCALE_SENSITIVE_CLASSES = frozenset(
    {
        "Ridge",
        "RidgeCV",
        "RidgeClassifier",
        "RidgeClassifierCV",
        "Lasso",
        "LassoCV",
        "ElasticNet",
        "ElasticNetCV",
        "LogisticRegression",
        "LogisticRegressionCV",
        "SGDRegressor",
        "SGDClassifier",
        "HuberRegressor",
        "QuantileRegressor",
        "PoissonRegressor",
        "GammaRegressor",
        "TweedieRegressor",
        "BayesianRidge",
        "ARDRegression",
        "SVR",
        "SVC",
        "NuSVR",
        "NuSVC",
        "LinearSVR",
        "LinearSVC",
        "KNeighborsRegressor",
        "KNeighborsClassifier",
        "RadiusNeighborsRegressor",
        "RadiusNeighborsClassifier",
        "MLPRegressor",
        "MLPClassifier",
        "KernelRidge",
        "GaussianProcessRegressor",
        "GaussianProcessClassifier",
        "ImbalancedLinearRegression",
        "DeadZoneRegressor",
        "LADRegression",
        "QuantileRegression",
        "GeneralizedLinearRegressor",
        "GeneralizedLinearRegressorCV",
    }
)
LINEAR_CLASSES = SCALE_SENSITIVE_CLASSES | {"LinearRegression"}
SCALER_CLASSES = frozenset(
    {
        "StandardScaler",
        "RobustScaler",
        "MinMaxScaler",
        "MaxAbsScaler",
        "QuantileTransformer",
        "PowerTransformer",
        "Normalizer",
        "ColumnTransformer",
        "GroupedTransformer",
        "TfidfVectorizer",
        "CountVectorizer",
        "HashingVectorizer",
        "SquashingScaler",
        "TableVectorizer",
        "MeanNormalizationScaler",
    }
)
TREE_BOOSTING_CLASSES = frozenset(
    {
        "DecisionTreeRegressor",
        "DecisionTreeClassifier",
        "ExtraTreeRegressor",
        "ExtraTreeClassifier",
        "RandomForestRegressor",
        "RandomForestClassifier",
        "ExtraTreesRegressor",
        "ExtraTreesClassifier",
        "RandomForestQuantileRegressor",
        "ExtraTreesQuantileRegressor",
        "GradientBoostingRegressor",
        "GradientBoostingClassifier",
        "HistGradientBoostingRegressor",
        "HistGradientBoostingClassifier",
        "LGBMRegressor",
        "LGBMClassifier",
        "LGBMRanker",
        "XGBRegressor",
        "XGBClassifier",
        "XGBRanker",
        "XGBRFRegressor",
        "XGBRFClassifier",
    }
)
KERNEL_DISTANCE_NEURAL_CLASSES = frozenset(
    {
        "SVR",
        "SVC",
        "NuSVR",
        "NuSVC",
        "LinearSVR",
        "LinearSVC",
        "KNeighborsRegressor",
        "KNeighborsClassifier",
        "RadiusNeighborsRegressor",
        "RadiusNeighborsClassifier",
        "MLPRegressor",
        "MLPClassifier",
        "KernelRidge",
        "GaussianProcessRegressor",
        "GaussianProcessClassifier",
    }
)
GROUPED_PREDICTOR_CLASSES = frozenset(
    {
        "GroupedRegressor",
        "GroupedClassifier",
        "HierarchicalRegressor",
        "HierarchicalClassifier",
    }
)
MIN_CORR_ROWS = 5
MIN_SSC_ROWS = 15
MIN_GROUP_ROWS = 2
BINARY_CLASS_COUNT = 2
RELIABILITY_BINS = 5
SSC_BINS = 3


class ModelAdapterError(ValueError):
    """The adapter does not describe a valid model evaluation."""


def unavailable(reason: str) -> dict[str, object]:
    return {"status": "unavailable", "reason": reason}


class IndexableRows(Protocol):
    def __getitem__(self, key: np.ndarray) -> IndexableRows: ...


def row_subset(data: IndexableRows, rows: np.ndarray) -> IndexableRows:
    if hasattr(data, "iloc"):
        return data.iloc[rows]
    if isinstance(data, (tuple, list)):
        return np.asarray(data)[rows]
    return data[rows]


def resolve_scorer(spec: object) -> tuple[str, Callable]:
    if isinstance(spec, str):
        return spec, get_scorer(spec)
    if isinstance(spec, tuple) and len(spec) == BINARY_CLASS_COUNT:
        name, fn = spec
        if isinstance(name, str) and name.strip() and callable(fn):
            return name.strip(), fn
    if isinstance(spec, dict) and "name" in spec and "scorer" in spec:
        name, fn = spec["name"], spec["scorer"]
        if isinstance(name, str) and name.strip() and callable(fn):
            return name.strip(), fn
    if callable(spec):
        name = getattr(spec, "__name__", None) or type(spec).__name__
        return str(name), spec
    msg = "Scorer must be a scikit-learn scorer name, callable, or (name, callable)."
    raise ModelAdapterError(msg)


def fold_roles(fold: dict, size: int) -> dict[str, np.ndarray]:
    roles: dict[str, np.ndarray] = {}
    seen: set[int] = set()
    for role in ROLES:
        rows = list(fold.get(role, ()))
        if not rows and role in {"fit", "validation"}:
            msg = f"Fold {fold['id']} needs a nonempty {role} partition."
            raise ModelAdapterError(msg)
        if any(
            not isinstance(row, Integral)
            or isinstance(row, (bool, np.bool_))
            or not 0 <= int(row) < size
            for row in rows
        ):
            msg = f"Fold {fold['id']} has invalid positional indices in {role}."
            raise ModelAdapterError(msg)
        unique = {int(row) for row in rows}
        if len(unique) != len(rows) or seen.intersection(unique):
            msg = f"Fold {fold['id']} has overlapping or duplicate rows in {role}."
            raise ModelAdapterError(msg)
        seen.update(unique)
        roles[role] = np.asarray(rows, dtype=np.intp)
    return roles


def as_utc(value: str | datetime | np.datetime64) -> datetime:
    if isinstance(value, np.datetime64):
        value = datetime.fromisoformat(str(value)).replace(tzinfo=UTC)
    timestamp = value if isinstance(value, datetime) else datetime.fromisoformat(value)
    if timestamp.utcoffset() != timedelta(0):
        msg = "Model times must be UTC timestamps."
        raise ModelAdapterError(msg)
    return timestamp


def partition_evidence(
    roles: dict[str, np.ndarray], groups: list | None, times: list[datetime] | None
) -> dict[str, object]:
    active = {role: rows for role, rows in roles.items() if len(rows)}
    conflicts: list[str] = []
    group_evidence: dict[str, object] = unavailable("No group IDs supplied.")
    time_evidence: dict[str, object] = unavailable("No UTC times supplied.")
    if groups is not None:
        members = {role: {groups[row] for row in rows} for role, rows in active.items()}
        intersections: dict[str, int] = {}
        for left, right in combinations(active, 2):
            count = len(members[left] & members[right])
            intersections[f"{left}/{right}"] = count
            if count:
                conflicts.append(f"{left} and {right} share {count} groups.")
        group_evidence = {"status": "measured", "intersections": intersections}
    time_gap_seconds: float | None = None
    if times is not None:
        boundaries: dict[str, dict[str, object]] = {}
        for role, rows in active.items():
            first = min(rows, key=lambda row: (times[row], row))
            last = max(rows, key=lambda row: (times[row], row))
            boundaries[role] = {
                "first_row": int(first),
                "last_row": int(last),
                "first_time": times[first].isoformat(),
                "last_time": times[last].isoformat(),
            }
        for left, right in combinations(active, 2):
            if times[boundaries[left]["last_row"]] >= times[boundaries[right]["first_row"]]:
                conflicts.append(f"{left} does not end before {right} starts.")
        if "fit" in boundaries and "validation" in boundaries:
            delta = (
                times[boundaries["validation"]["first_row"]] - times[boundaries["fit"]["last_row"]]
            ).total_seconds()
            if delta > 0:
                time_gap_seconds = float(delta)
        time_evidence = {"status": "measured", "boundaries": boundaries}
    fit_max = int(np.max(roles["fit"]))
    val_min = int(np.min(roles["validation"]))
    positional_gap = val_min - fit_max - 1 if fit_max < val_min else None
    return {
        "counts": {role: len(rows) for role, rows in roles.items()},
        "groups": group_evidence,
        "times": time_evidence,
        "purge_gap": {
            "positional": positional_gap,
            "time_seconds": time_gap_seconds,
        },
        "conflicts": conflicts,
    }


def child_estimators(obj: object) -> list[object]:
    if hasattr(obj, "steps") and isinstance(obj.steps, list):
        return [step for _, step in obj.steps]
    if hasattr(obj, "transformers") and isinstance(obj.transformers, list):
        return [
            item[1]
            for item in obj.transformers
            if isinstance(item, tuple) and len(item) >= BINARY_CLASS_COUNT
        ]
    for attr in (
        "regressor",
        "estimator",
        "estimator_",
        "best_estimator_",
        "base_estimator",
        "model",
    ):
        inner = getattr(obj, attr, None)
        if inner is not None and inner is not obj and not isinstance(inner, str):
            return [inner]
    return []


def walk_estimator(estimator: object) -> tuple[list[str], str, bool]:
    seen_classes: list[str] = []
    has_scaler = False
    leaf_name = type(estimator).__name__
    stack = [estimator]
    while stack:
        obj = stack.pop()
        if obj is None:
            continue
        name = type(obj).__name__
        seen_classes.append(name)
        if name in SCALER_CLASSES or getattr(obj, "scale_predictors", False) is True:
            has_scaler = True
        children = child_estimators(obj)
        if children:
            stack.extend(reversed(children))
        else:
            leaf_name = name
    return seen_classes, leaf_name, has_scaler


def classify_family(classes: list[str], leaf: str) -> str:
    if any(name in GROUPED_PREDICTOR_CLASSES for name in classes):
        return "grouped_or_hierarchical"
    if leaf in TREE_BOOSTING_CLASSES:
        return "tree_boosting"
    if leaf in KERNEL_DISTANCE_NEURAL_CLASSES:
        return "kernel_distance_neural"
    if leaf in LINEAR_CLASSES:
        return "linear"
    if any(token in leaf for token in ("Forecast", "ARIMA", "ETS", "PanelOLS", "MixedLM")):
        return "forecasting_or_panel"
    return "other"


def numeric_iqr_ratio(features: object) -> float | None:
    iqrs: list[float] = []
    if hasattr(features, "select_dtypes"):
        numeric = features.select_dtypes(include=[np.number])
        columns = [np.asarray(numeric[col], dtype=float) for col in numeric.columns]
    else:
        arr = np.asarray(features)
        if arr.ndim != BINARY_CLASS_COUNT or not np.issubdtype(arr.dtype, np.number):
            return None
        columns = [np.asarray(arr[:, idx], dtype=float) for idx in range(arr.shape[1])]
    for col in columns:
        finite = col[np.isfinite(col)]
        if len(finite) < MIN_CORR_ROWS:
            continue
        q75, q25 = np.percentile(finite, [75, 25])
        iqr = float(q75 - q25)
        if iqr > 0:
            iqrs.append(iqr)
    if len(iqrs) < BINARY_CLASS_COUNT:
        return None
    ratio = max(iqrs) / min(iqrs)
    return float(ratio) if isfinite(ratio) else None


def estimator_profile(estimator: object, features: object) -> dict[str, object]:
    classes, leaf, has_scaler = walk_estimator(estimator)
    family = classify_family(classes, leaf)
    scale_sensitive = leaf in SCALE_SENSITIVE_CLASSES
    return {
        "estimator_class": type(estimator).__name__,
        "leaf_class": leaf,
        "family": family,
        "scale_sensitive": scale_sensitive,
        "has_scaler_in_pipeline": has_scaler,
        "feature_iqr_ratio": numeric_iqr_ratio(features),
    }


def average_ranks(values: np.ndarray) -> np.ndarray:
    order = np.argsort(values, kind="mergesort")
    sorted_vals = values[order]
    ranks = np.empty(len(values), dtype=float)
    start = 0
    while start < len(sorted_vals):
        end = start + 1
        while end < len(sorted_vals) and sorted_vals[end] == sorted_vals[start]:
            end += 1
        ranks[order[start:end]] = 0.5 * (start + end - 1)
        start = end
    return ranks


def spearman_corr(left: np.ndarray, right: np.ndarray) -> float | None:
    if len(left) < MIN_CORR_ROWS:
        return None
    rank_left = average_ranks(left)
    rank_right = average_ranks(right)
    std_left = float(np.std(rank_left))
    std_right = float(np.std(rank_right))
    if std_left == 0.0 or std_right == 0.0:
        return None
    corr = float(np.corrcoef(rank_left, rank_right)[0, 1])
    return corr if isfinite(corr) else None


def residual_diagnostics(
    fitted: object,
    y_fit: object,
    x_val: IndexableRows,
    y_val: object,
) -> dict[str, object]:
    if is_classifier(fitted):
        return unavailable("Residual diagnostics apply to regression models.")
    try:
        preds = np.asarray(fitted.predict(x_val), dtype=float)
        actual = np.asarray(y_val, dtype=float)
        train_y = np.asarray(y_fit, dtype=float)
    except (TypeError, ValueError):
        return unavailable("Targets or predictions are not numeric.")
    if preds.shape != actual.shape or preds.ndim != 1 or not np.isfinite(preds).all():
        return unavailable("Residual diagnostics require finite 1D numeric predictions.")
    residuals = preds - actual
    low, high = float(np.min(train_y)), float(np.max(train_y))
    extrap = float(np.mean((actual < low) | (actual > high)))
    return {
        "status": "measured",
        "mean_bias": float(np.mean(residuals)),
        "median_abs_error": float(np.median(np.abs(residuals))),
        "heteroscedasticity_spearman": spearman_corr(np.abs(residuals), np.abs(preds)),
        "target_extrapolation_share": extrap,
    }


def group_performance(
    fitted: object,
    scorer: Callable,
    roles: dict[str, np.ndarray],
    groups: list | None,
    data: tuple[IndexableRows, object],
) -> dict[str, object]:
    if groups is None:
        return unavailable("No group IDs supplied.")
    features, y = data
    fit_groups = {groups[row] for row in roles["fit"]}
    val_rows = roles["validation"]
    unseen_rows = sum(1 for row in val_rows if groups[row] not in fit_groups)
    by_group: dict[str, list[int]] = {}
    for row in val_rows:
        by_group.setdefault(str(groups[row]), []).append(int(row))
    scores: dict[str, float] = {}
    for label, indices in sorted(by_group.items()):
        if len(indices) < MIN_GROUP_ROWS:
            continue
        idx = np.asarray(indices, dtype=np.intp)
        try:
            score = float(scorer(fitted, row_subset(features, idx), row_subset(y, idx)))
        except (ValueError, ZeroDivisionError):
            continue
        if isfinite(score):
            scores[label] = score
    if not scores:
        return unavailable("No validation group had enough rows for finite scoring.")
    worst_group = min(scores, key=scores.__getitem__)
    best_group = max(scores, key=scores.__getitem__)
    return {
        "status": "measured",
        "group_count": len(by_group),
        "scored_groups": len(scores),
        "unseen_group_rows": unseen_rows,
        "unseen_group_share": unseen_rows / len(val_rows),
        "worst_group": worst_group,
        "worst_group_score": scores[worst_group],
        "best_group": best_group,
        "best_group_score": scores[best_group],
        "score_range": scores[best_group] - scores[worst_group],
        "per_group": scores,
    }


def probability_events(
    model: dict, fitted: object, features: IndexableRows, y: object
) -> tuple[str, np.ndarray, np.ndarray, np.ndarray] | str:
    if not hasattr(fitted, "predict_proba"):
        return "The estimator does not predict probabilities."
    classes = np.asarray(fitted.classes_)
    actual = np.asarray(y)
    if actual.shape != (len(actual),) or not np.isin(actual, classes).all():
        msg = "Validation labels must belong to the fitted classes."
        raise ModelAdapterError(msg)
    probabilities = np.asarray(fitted.predict_proba(features), dtype=float)
    if (
        probabilities.shape != (len(actual), len(classes))
        or not np.isfinite(probabilities).all()
        or (probabilities < 0).any()
        or (probabilities > 1).any()
    ):
        msg = "Expected finite probabilities in [0, 1] per validation row."
        raise ModelAdapterError(msg)
    if len(classes) == BINARY_CLASS_COUNT:
        if "positive_label" not in model:
            return "No positive label was declared."
        label = model["positive_label"]
        column = np.flatnonzero(classes == label)
        if len(column) != 1:
            msg = "The positive label must belong to the fitted classes."
            raise ModelAdapterError(msg)
        p_pos = probabilities[:, column[0]]
        obs = (actual == label).astype(float)
        return "binary", p_pos, obs, probabilities
    if len(classes) > BINARY_CLASS_COUNT:
        top_idx = np.argmax(probabilities, axis=1)
        top_prob = probabilities[np.arange(len(actual)), top_idx]
        top_hit = (classes[top_idx] == actual).astype(float)
        one_hot = (actual[:, None] == classes[None, :]).astype(float)
        return "multiclass", top_prob, top_hit, np.stack([probabilities, one_hot], axis=-1)
    return "Probability calibration requires at least two classes."


def pooled_probabilities(
    events: list[tuple[str, np.ndarray, np.ndarray, np.ndarray] | str],
) -> dict[str, object]:
    for item in events:
        if isinstance(item, str):
            return unavailable(item)
    mode = events[0][0]
    probability = np.concatenate([item[1] for item in events])
    observed = np.concatenate([item[2] for item in events])
    membership = np.minimum((RELIABILITY_BINS * probability).astype(int), RELIABILITY_BINS - 1)
    bins: list[dict[str, object]] = []
    ece = 0.0
    total = len(probability)
    for index in range(RELIABILITY_BINS):
        selected = membership == index
        count = int(selected.sum())
        mean_p = float(probability[selected].mean()) if count else None
        obs_rate = float(observed[selected].mean()) if count else None
        if count and mean_p is not None and obs_rate is not None:
            ece += (count / total) * abs(mean_p - obs_rate)
        bins.append(
            {
                "lower": index / RELIABILITY_BINS,
                "upper": (index + 1) / RELIABILITY_BINS,
                "count": count,
                "mean_probability": mean_p,
                "observed_rate": obs_rate,
            }
        )
    eps = 1e-15
    if mode == "binary":
        brier = float(np.mean(np.square(probability - observed)))
        clipped = np.clip(probability, eps, 1.0 - eps)
        terms = observed * np.log(clipped) + (1.0 - observed) * np.log(1.0 - clipped)
        logloss = float(-np.mean(terms))
    else:
        stacked = np.concatenate([item[3] for item in events])
        probs, one_hot = stacked[:, :, 0], stacked[:, :, 1]
        brier = float(np.mean(np.square(probs - one_hot)))
        clipped = np.clip(probs, eps, 1.0 - eps)
        logloss = float(-np.mean(np.sum(one_hot * np.log(clipped), axis=1)))
    return {
        "status": "measured",
        "mode": mode,
        "count": total,
        "weighting": "Each validation prediction is one event, including repeated rows.",
        "brier_loss": brier,
        "log_loss": logloss,
        "ece": float(ece),
        "bins": bins,
    }


def size_stratified_coverage(covered_mask: np.ndarray, widths: np.ndarray) -> float | None:
    if len(covered_mask) < MIN_SSC_ROWS or not np.isfinite(widths).all():
        return None
    edges = np.quantile(widths, np.linspace(0.0, 1.0, SSC_BINS + 1))
    order = np.argsort(widths, kind="mergesort")
    chunks = np.array_split(order, SSC_BINS)
    if edges[0] == edges[-1]:
        return float(np.mean(covered_mask))
    rates = [float(np.mean(covered_mask[chunk])) for chunk in chunks if len(chunk) > 0]
    return min(rates) if rates else None


def coverage_record(
    level: float,
    covered: int,
    eligible: int,
    width: float | None,
    extra: dict[str, object] | None = None,
) -> dict[str, object]:
    record: dict[str, object] = {
        "confidence_level": level,
        "covered": covered,
        "eligible": eligible,
        "coverage": covered / eligible,
        "coverage_minus_target": covered / eligible - level,
        "mean_width": width,
    }
    if extra:
        record.update(extra)
    return record


def predict_conformal_output(
    conformalizer: object, levels: list[float], features: IndexableRows
) -> tuple[str, np.ndarray]:
    if hasattr(conformalizer, "predict_interval"):
        _, predictions = conformalizer.predict_interval(features)
        return "regression_intervals", np.asarray(predictions, dtype=float)
    if hasattr(conformalizer, "predict_set"):
        _, predictions = conformalizer.predict_set(features)
        return "classification_sets", np.asarray(predictions, dtype=bool)
    if type(conformalizer).__name__ in {
        "RandomForestQuantileRegressor",
        "ExtraTreesQuantileRegressor",
    }:
        quantiles = [
            bound for level in levels for bound in ((1.0 - level) / 2.0, (1.0 + level) / 2.0)
        ]
        raw = np.asarray(conformalizer.predict(features, quantiles=quantiles), dtype=float)
        if raw.ndim == 1:
            raw = raw[:, None]
        stacked = np.stack([raw[:, 2 * i : 2 * i + 2] for i in range(len(levels))], axis=-1)
        return "regression_intervals", stacked
    if hasattr(conformalizer, "predict"):
        try:
            _, predictions = conformalizer.predict(
                features,
                confidence_level=levels if len(levels) > 1 else levels[0],
                allow_infinite_bounds=True,
            )
        except TypeError:
            _, predictions = conformalizer.predict(
                features,
                confidence_level=levels if len(levels) > 1 else levels[0],
            )
        arr = np.asarray(predictions, dtype=float)
        if arr.ndim == BINARY_CLASS_COUNT:
            arr = arr[:, :, None]
        return "regression_intervals", arr
    msg = "Conformalizer must implement predict_interval, predict_set, or predict."
    raise ModelAdapterError(msg)


def fold_intervals(
    conformalizer: object,
    fitted: object,
    levels: list[float],
    features: IndexableRows,
    y: object,
) -> tuple[str, list[dict[str, object]]]:
    kind, predictions = predict_conformal_output(conformalizer, levels, features)
    if kind == "classification_sets":
        return kind, fold_prediction_sets(conformalizer, fitted, levels, predictions, y)
    actual = np.asarray(y, dtype=float)
    if predictions.shape != (len(actual), 2, len(levels)) or actual.shape != (len(actual),):
        msg = "Interval bounds must have shape (validation rows, 2, levels)."
        raise ModelAdapterError(msg)
    lower, upper = predictions[:, 0, :], predictions[:, 1, :]
    if (
        np.isnan(predictions).any()
        or not np.isfinite(actual).all()
        or (lower > upper).any()
        or np.isposinf(lower).any()
        or np.isneginf(upper).any()
    ):
        msg = "Interval bounds must be ordered and may only be unbounded outward."
        raise ModelAdapterError(msg)
    evidence: list[dict[str, object]] = []
    for index, level in enumerate(levels):
        left, right = lower[:, index], upper[:, index]
        mask = (left <= actual) & (actual <= right)
        covered = int(mask.sum())
        widths = right - left
        mean_w = float(np.mean(widths))
        alpha = 1.0 - level
        mwi_val: float | None = None
        if isfinite(mean_w):
            penalties = (2.0 / alpha) * (
                np.maximum(left - actual, 0.0) + np.maximum(actual - right, 0.0)
            )
            mwi = float(np.mean(widths + penalties))
            mwi_val = mwi if isfinite(mwi) else None
        extra = {
            "mwi_score": mwi_val,
            "ssc": size_stratified_coverage(mask, widths),
        }
        width_value = mean_w if isfinite(mean_w) else None
        evidence.append(coverage_record(level, covered, len(actual), width_value, extra))
    return kind, evidence


def fold_prediction_sets(
    conformalizer: object,
    fitted: object,
    levels: list[float],
    sets: np.ndarray,
    y: object,
) -> list[dict[str, object]]:
    classes = getattr(conformalizer, "classes_", None)
    if classes is None:
        classes = getattr(fitted, "classes_", None)
    if classes is None:
        msg = "Classification conformalizer must expose classes_."
        raise ModelAdapterError(msg)
    classes_arr = np.asarray(classes)
    actual = np.asarray(y)
    if sets.ndim == BINARY_CLASS_COUNT:
        sets = sets[:, :, None]
    if sets.shape != (len(actual), len(classes_arr), len(levels)):
        msg = "Prediction sets must have shape (validation rows, classes, levels)."
        raise ModelAdapterError(msg)
    if not np.isin(actual, classes_arr).all():
        msg = "Validation labels must belong to the fitted classes."
        raise ModelAdapterError(msg)
    class_idx = np.array([int(np.flatnonzero(classes_arr == val)[0]) for val in actual])
    row_idx = np.arange(len(actual))
    evidence: list[dict[str, object]] = []
    for index, level in enumerate(levels):
        level_sets = sets[:, :, index]
        mask = level_sets[row_idx, class_idx]
        sizes = level_sets.sum(axis=1).astype(float)
        extra = {
            "singleton_rate": float(np.mean(sizes == 1)),
            "empty_rate": float(np.mean(sizes == 0)),
            "ssc": size_stratified_coverage(mask, sizes),
        }
        evidence.append(
            coverage_record(level, int(mask.sum()), len(actual), float(np.mean(sizes)), extra)
        )
    return evidence


def pooled_intervals(
    folds: list[dict[str, object]], levels: list[float], kind: str | None
) -> dict[str, object]:
    if not levels:
        return unavailable("No conformal interval or prediction-set function was supplied.")
    pooled: list[dict[str, object]] = []
    for index, level in enumerate(levels):
        records = [fold["interval_coverage"][index] for fold in folds]
        eligible = sum(item["eligible"] for item in records)
        covered = sum(item["covered"] for item in records)
        width = None
        if all(item["mean_width"] is not None for item in records):
            width = sum(item["mean_width"] * (item["eligible"] / eligible) for item in records)
        extra: dict[str, object] = {}
        has_mwi = all(item.get("mwi_score") is not None for item in records)
        if kind == "regression_intervals" and has_mwi:
            extra["mwi_score"] = sum(
                item["mwi_score"] * (item["eligible"] / eligible) for item in records
            )
        if kind == "classification_sets":
            extra["singleton_rate"] = sum(
                item["singleton_rate"] * (item["eligible"] / eligible) for item in records
            )
            extra["empty_rate"] = sum(
                item["empty_rate"] * (item["eligible"] / eligible) for item in records
            )
        ssc_vals = [item["ssc"] for item in records if item.get("ssc") is not None]
        if ssc_vals:
            extra["ssc_min"] = float(min(ssc_vals))
        pooled.append(coverage_record(level, covered, eligible, width, extra))
    return {
        "status": "measured",
        "kind": kind or "regression_intervals",
        "levels": pooled,
        "weighting": "Pooled validation events.",
    }


@dataclass(frozen=True)
class FoldSettings:
    scorer_name: str
    scorer: Callable
    secondary_scorers: dict[str, Callable]
    baseline: object
    candidates: dict[str, object]
    groups: list | None
    times: list[datetime] | None
    levels: list[float]
    sample_weight: IndexableRows | None
    eval_weighted: bool | None


def summarize_model_weights(weights: object, *, eval_weighted: bool) -> dict[str, object]:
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
        max_to_median_ratio = ratio if isfinite(ratio) else None
    ess: float | None = None
    ess_share: float | None = None
    if count > 0 and nonfinite_count == 0 and negative_count == 0:
        total = float(np.sum(finite))
        sum_sq = float(np.sum(np.square(finite)))
        if sum_sq > 0.0:
            raw_ess = (total * total) / sum_sq
            if isfinite(raw_ess):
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


def accepts_sample_weight(fn: Callable) -> bool:
    try:
        params = inspect.signature(fn).parameters.values()
    except (TypeError, ValueError):
        return False
    return any(
        param.name == "sample_weight" or param.kind == inspect.Parameter.VAR_KEYWORD
        for param in params
    )


def call_scorer(
    scorer: Callable,
    estimator: object,
    rows: tuple[IndexableRows, object],
    weights: object | None,
) -> tuple[float, bool]:
    if weights is not None and accepts_sample_weight(scorer):
        return float(scorer(estimator, *rows, sample_weight=weights)), True
    return float(scorer(estimator, *rows)), False


def fit_estimator(
    estimator: object,
    fit_rows: tuple[IndexableRows, object],
    stop_rows: tuple[IndexableRows | None, object | None],
    fit_fold: Callable | None,
    *,
    fit_weights: object | None = None,
) -> object:
    fitted = clone(estimator)
    if fit_fold is not None:
        if fit_weights is not None and accepts_sample_weight(fit_fold):
            return fit_fold(fitted, *fit_rows, *stop_rows, sample_weight=fit_weights)
        return fit_fold(fitted, *fit_rows, *stop_rows)
    if stop_rows[0] is not None:
        msg = "An early-stopping partition needs a fit_fold callback."
        raise ModelAdapterError(msg)
    if fit_weights is not None:
        fitted.fit(*fit_rows, sample_weight=fit_weights)
    else:
        fitted.fit(*fit_rows)
    return fitted


def evaluate_candidates(
    settings: FoldSettings,
    rows: dict[str, tuple[IndexableRows | None, object | None]],
    validation_score: float,
    baseline_score: float,
    *,
    weights: tuple[object | None, object | None] = (None, None),
) -> dict[str, dict[str, float]]:
    fit_weights, validation_weights = weights
    results: dict[str, dict[str, float]] = {}
    for name, spec in settings.candidates.items():
        if isinstance(spec, tuple) and len(spec) == BINARY_CLASS_COUNT and callable(spec[1]):
            cand_est, cand_fit = spec
        else:
            cand_est, cand_fit = spec, None
        fitted_cand = fit_estimator(
            cand_est, rows["fit"], rows["early_stopping"], cand_fit, fit_weights=fit_weights
        )
        score, _ = call_scorer(settings.scorer, fitted_cand, rows["validation"], validation_weights)
        if not isfinite(score):
            msg = f"Candidate {name} produced a non-finite validation score."
            raise ModelAdapterError(msg)
        results[name] = {
            "validation_score": score,
            "minus_model": score - validation_score,
            "minus_baseline": score - baseline_score,
        }
    return results


def evaluate_fold(
    model: dict, fold: dict, settings: FoldSettings
) -> tuple[dict[str, object], tuple[str, np.ndarray, np.ndarray, np.ndarray] | str, str | None]:
    features, y = model["X"], model["y"]
    roles = fold_roles(fold, len(y))
    partitions = partition_evidence(roles, settings.groups, settings.times)
    rows = {
        role: (row_subset(features, indices), row_subset(y, indices))
        if len(indices)
        else (None, None)
        for role, indices in roles.items()
    }
    fit_weights = (
        row_subset(settings.sample_weight, roles["fit"])
        if settings.sample_weight is not None
        else None
    )
    validation_weights = (
        row_subset(settings.sample_weight, roles["validation"])
        if settings.sample_weight is not None
        else None
    )
    fitted = fit_estimator(
        model["estimator"],
        rows["fit"],
        rows["early_stopping"],
        model.get("fit_fold"),
        fit_weights=fit_weights,
    )
    fitted_baseline = fit_estimator(
        settings.baseline, rows["fit"], (None, None), None, fit_weights=fit_weights
    )
    train, _ = call_scorer(settings.scorer, fitted, rows["fit"], fit_weights)
    validation, val_used_weights = call_scorer(
        settings.scorer, fitted, rows["validation"], validation_weights
    )
    reference, _ = call_scorer(
        settings.scorer, fitted_baseline, rows["validation"], validation_weights
    )
    if not all(isfinite(value) for value in (train, validation, reference)):
        msg = "Model scores must be finite."
        raise ModelAdapterError(msg)
    evidence: dict[str, object] = {
        "id": fold["id"],
        "partitions": partitions,
        "valid": not partitions["conflicts"],
        "train_score": train,
        "validation_score": validation,
        "baseline_score": reference,
        "validation_minus_baseline": validation - reference,
        "train_minus_validation": train - validation,
        "residuals": residual_diagnostics(fitted, rows["fit"][1], *rows["validation"]),
        "group_performance": group_performance(
            fitted, settings.scorer, roles, settings.groups, (features, y)
        ),
    }
    if fit_weights is not None:
        eval_weighted = (
            settings.eval_weighted if settings.eval_weighted is not None else val_used_weights
        )
        evidence["weight_diagnostics"] = summarize_model_weights(
            fit_weights, eval_weighted=eval_weighted
        )
    if settings.secondary_scorers:
        sec_scores: dict[str, float] = {}
        for sec_name, sec_fn in settings.secondary_scorers.items():
            val, _ = call_scorer(sec_fn, fitted, rows["validation"], validation_weights)
            if not isfinite(val):
                msg = f"Secondary scorer {sec_name} returned a non-finite score."
                raise ModelAdapterError(msg)
            sec_scores[sec_name] = val
        evidence["secondary_scores"] = sec_scores
    if settings.candidates:
        evidence["candidates"] = evaluate_candidates(
            settings,
            rows,
            validation,
            reference,
            weights=(fit_weights, validation_weights),
        )
    events = probability_events(model, fitted, *rows["validation"])
    conformal_kind: str | None = None
    if conformalize := model.get("conformalize"):
        if not len(roles["calibration"]):
            msg = "Split conformalize requires a separate calibration partition."
            raise ModelAdapterError(msg)
        conformalizer = conformalize(fitted, *rows["calibration"])
        conformal_kind, evidence["interval_coverage"] = fold_intervals(
            conformalizer, fitted, settings.levels, *rows["validation"]
        )
    elif conformalize_fit := model.get("conformalize_fit"):
        conformalizer = conformalize_fit(*rows["fit"])
        conformal_kind, evidence["interval_coverage"] = fold_intervals(
            conformalizer, fitted, settings.levels, *rows["validation"]
        )
    return evidence, events, conformal_kind


def summarize_candidates(
    folds: list[dict[str, object]], names: list[str]
) -> dict[str, dict[str, object]]:
    summary: dict[str, dict[str, object]] = {}
    for name in names:
        vals = [fold["candidates"][name]["validation_score"] for fold in folds]
        diffs_model = [fold["candidates"][name]["minus_model"] for fold in folds]
        diffs_base = [fold["candidates"][name]["minus_baseline"] for fold in folds]
        summary[name] = {
            "mean_score": statistics.mean(vals),
            "mean_minus_model": statistics.mean(diffs_model),
            "mean_minus_baseline": statistics.mean(diffs_base),
            "wins_vs_model": sum(1 for d in diffs_model if d > 0),
            "folds": len(vals),
        }
    return summary


def build_fold_settings(model: dict) -> FoldSettings:
    estimator = model["estimator"]
    baseline = model.get("baseline")
    if baseline is None:
        baseline = DummyClassifier() if is_classifier(estimator) else DummyRegressor()
    size = len(model["y"])
    shape = getattr(model["X"], "shape", None)
    if (shape[0] if shape is not None else len(model["X"])) != size:
        msg = "X and y must contain the same number of rows."
        raise ModelAdapterError(msg)
    groups = list(model["groups"]) if model.get("groups") is not None else None
    times = [as_utc(value) for value in model["times"]] if model.get("times") is not None else None
    sample_weight = model.get("sample_weight")
    if sample_weight is not None and len(sample_weight) != size:
        msg = "Sample weights must be row-aligned with X and y."
        raise ModelAdapterError(msg)
    if any(values is not None and len(values) != size for values in (groups, times)):
        msg = "Group IDs and UTC times must be row-aligned."
        raise ModelAdapterError(msg)
    eval_weighted = bool(model["eval_weighted"]) if model.get("eval_weighted") is not None else None
    scorer_name, scorer_fn = resolve_scorer(model["scorer"])
    secondary_scorers = {
        str(key): resolve_scorer(spec)[1]
        for key, spec in (model.get("secondary_scorers") or {}).items()
    }
    levels = parse_confidence_levels(model)
    return FoldSettings(
        scorer_name,
        scorer_fn,
        secondary_scorers,
        baseline,
        dict(model.get("candidates") or {}),
        groups,
        times,
        levels,
        sample_weight,
        eval_weighted,
    )


def parse_confidence_levels(model: dict) -> list[float]:
    levels = [float(level) for level in model.get("confidence_levels", ())]
    if model.get("conformalize") and model.get("conformalize_fit"):
        msg = "Provide either conformalize or conformalize_fit, not both."
        raise ModelAdapterError(msg)
    has_conf = bool(model.get("conformalize")) or bool(model.get("conformalize_fit"))
    if (
        has_conf != bool(levels)
        or len(set(levels)) != len(levels)
        or any(not 0 < level < 1 for level in levels)
    ):
        msg = "Provide distinct levels in (0, 1) and a conformalize or conformalize_fit callback."
        raise ModelAdapterError(msg)
    return levels


def summarize_spread(scores: list[float]) -> dict[str, object]:
    spread: dict[str, object] = {"mean": statistics.mean(scores), "validation_scores": scores}
    if len(scores) > 1:
        spread.update(
            status="measured",
            standard_deviation=statistics.pstdev(scores),
            range=max(scores) - min(scores),
        )
    else:
        spread.update(unavailable("One validation fold has no between-fold comparison."))
    return spread


def measure_model(model: dict) -> dict[str, object]:
    settings = build_fold_settings(model)
    folds: list[dict[str, object]] = []
    events: list[tuple[str, np.ndarray, np.ndarray, np.ndarray] | str] = []
    seen: set[str] = set()
    conformal_kind: str | None = None
    for fold in model["folds"]:
        label = fold["id"]
        if not isinstance(label, str) or not label.strip() or label in seen:
            msg = "Fold IDs must be unique nonempty strings."
            raise ModelAdapterError(msg)
        seen.add(label)
        evidence, predictions, fold_kind = evaluate_fold(model, fold, settings)
        if fold_kind is not None:
            conformal_kind = fold_kind
        folds.append(evidence)
        events.append(predictions)
    if not folds:
        msg = "Each adapter model must declare at least one development fold."
        raise ModelAdapterError(msg)
    scores = [float(fold["validation_score"]) for fold in folds]
    result: dict[str, object] = {
        "file": model["file"],
        "binding": model["binding"],
        "splitter": model["splitter"],
        "scorer": settings.scorer_name,
        "baseline": str(settings.baseline),
        "positive_label": model.get("positive_label"),
        "estimator_profile": estimator_profile(model["estimator"], model["X"]),
        "valid": all(bool(fold["valid"]) for fold in folds),
        "folds": folds,
        "spread": summarize_spread(scores),
        "probability_calibration": pooled_probabilities(events),
        "interval_coverage": pooled_intervals(folds, settings.levels, conformal_kind),
    }
    if settings.candidates:
        result["candidate_summary"] = summarize_candidates(folds, list(settings.candidates))
    return result


def python_scalar(value: object) -> object:
    if isinstance(value, np.generic):
        return value.item()
    msg = f"Cannot serialize {type(value).__name__} as model evidence."
    raise ModelAdapterError(msg)


def main(path: Path) -> None:
    path = path.resolve()
    sys.dont_write_bytecode = True
    sys.path[:0] = [str(path.parent), str(Path.cwd())]
    spec = spec_from_file_location("xpd_model_adapter", path)
    if spec is None or spec.loader is None:
        msg = f"Cannot load Python adapter {path}."
        raise ModelAdapterError(msg)
    module = module_from_spec(spec)
    sys.modules[spec.name] = module
    with redirect_stdout(sys.stderr):
        spec.loader.exec_module(module)
        result = {"models": [measure_model(model) for model in module.models()]}
    print(json.dumps(result, allow_nan=False, default=python_scalar))


if __name__ == "__main__":
    try:
        main(Path(sys.argv[1]))
    except ModelAdapterError as error:
        print(json.dumps({"error": str(error)}))
        sys.exit(2)
