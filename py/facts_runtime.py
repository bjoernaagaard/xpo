"""Shared runtime helpers for `xpo/py/*_facts.py` adapter scripts."""

from __future__ import annotations

import json
import sys
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from collections.abc import Callable
    from pathlib import Path


def prepare_adapter_sys_path(adapter: Path, *, include_cwd: bool = False) -> Path:
    """Resolve `adapter` and prepend its parent directory (and optionally cwd) to `sys.path`."""
    resolved = adapter.resolve()
    entries = [str(resolved.parent)]
    if include_cwd:
        entries.append(str(resolved.cwd()))
    for entry in reversed(entries):
        if entry not in sys.path:
            sys.path.insert(0, entry)
    return resolved


def emit_json_payload(
    payload: object, *, default: Callable[[object], object] | None = None
) -> None:
    """Serialize `payload` to stdout with strict RFC 8259 JSON (`allow_nan=False`)."""
    print(json.dumps(payload, allow_nan=False, default=default))


def summarize_sample_weights(weights: object, *, eval_weighted: bool) -> dict[str, Any]:
    """Summarize sample-weight finiteness, spread, and Kish effective sample size."""
    import numpy as np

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
        max_to_median_ratio = ratio if bool(np.isfinite(ratio)) else None
    ess: float | None = None
    ess_share: float | None = None
    if count > 0 and nonfinite_count == 0 and negative_count == 0:
        total = float(np.sum(finite))
        sum_sq = float(np.sum(np.square(finite)))
        if sum_sq > 0.0:
            raw_ess = (total * total) / sum_sq
            if bool(np.isfinite(raw_ess)):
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
