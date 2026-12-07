"""Inspect instantiated DSPy 3.5 modules without calling any language model."""

from __future__ import annotations

import importlib
import json
import runpy
import sys
from contextlib import redirect_stdout, suppress
from importlib.metadata import PackageNotFoundError, version
from pathlib import Path
from typing import Any

PAIR_LENGTH = 2
MIN_ARGV = 2


def type_label(annotation: object) -> str:
    if annotation is None:
        return "Any"
    if isinstance(annotation, type):
        return annotation.__name__
    return str(annotation)


def signature_fields(fields: object) -> dict[str, str]:
    if not isinstance(fields, dict):
        return {}
    result: dict[str, str] = {}
    for field_name, field_info in fields.items():
        annotation = getattr(field_info, "annotation", None)
        result[str(field_name)] = type_label(annotation)
    return result


def interpreter_name(module: object) -> str | None:
    for attr in ("interpreter_factory", "interpreter"):
        value = getattr(module, attr, None)
        if value is not None:
            return getattr(value, "__qualname__", None) or type(value).__qualname__
    named_submodules = getattr(module, "named_sub_modules", None)
    if callable(named_submodules):
        for _, sub in named_submodules():
            if sub is module:
                continue
            for attr in ("interpreter_factory", "interpreter"):
                value = getattr(sub, attr, None)
                if value is not None:
                    return getattr(value, "__qualname__", None) or type(value).__qualname__
    return None


def inspect_predictor(name: str, predictor: object) -> dict[str, Any]:
    signature = getattr(predictor, "signature", None)
    instructions = getattr(signature, "instructions", "") if signature is not None else ""
    input_fields = signature_fields(getattr(signature, "input_fields", None))
    output_fields = signature_fields(getattr(signature, "output_fields", None))
    lm = getattr(predictor, "lm", None)
    return {
        "name": name,
        "class": type(predictor).__qualname__,
        "lm_bound": lm is not None,
        "instructions_chars": len(instructions) if isinstance(instructions, str) else 0,
        "input_fields": input_fields,
        "output_fields": output_fields,
    }


def inspect_module(name: str, module: object) -> dict[str, Any]:
    named_predictors = getattr(module, "named_predictors", None)
    predictors: list[dict[str, Any]] = []
    if callable(named_predictors):
        for pred_name, predictor in named_predictors():
            predictors.append(inspect_predictor(str(pred_name), predictor))
    lm_bound_count = sum(1 for item in predictors if item["lm_bound"])
    return {
        "name": name,
        "class": type(module).__qualname__,
        "module": type(module).__module__,
        "predictor_count": len(predictors),
        "lm_bound_count": lm_bound_count,
        "interpreter_factory": interpreter_name(module),
        "predictors": predictors,
    }


def normalize_entries(raw: object) -> list[tuple[str, object]]:
    if isinstance(raw, dict):
        return [(str(key), value) for key, value in raw.items()]
    if isinstance(raw, list):
        entries: list[tuple[str, object]] = []
        for idx, item in enumerate(raw):
            if isinstance(item, dict) and "module" in item:
                entries.append((str(item.get("name", f"program_{idx}")), item["module"]))
            elif isinstance(item, tuple) and len(item) == PAIR_LENGTH:
                entries.append((str(item[0]), item[1]))
            else:
                entries.append((type(item).__qualname__, item))
        return entries
    return [(type(raw).__qualname__, raw)]


def active_adapter_name() -> str:
    try:
        dspy_module = importlib.import_module("dspy")
    except ImportError:
        return "unavailable"
    adapter = getattr(getattr(dspy_module, "settings", None), "adapter", None)
    return type(adapter).__name__ if adapter is not None else "default"


def dspy_version() -> str | None:
    with suppress(PackageNotFoundError):
        return version("dspy")
    return None


def main() -> int:
    if len(sys.argv) < MIN_ARGV:
        print(json.dumps({"error": "expected adapter path argument"}))
        return 1
    adapter_path = Path(sys.argv[1]).resolve()
    try:
        with redirect_stdout(sys.stderr):
            namespace = runpy.run_path(str(adapter_path))
            factory = namespace.get("programs")
            if not callable(factory):
                print(
                    json.dumps({"error": f"{adapter_path.name} must define a callable programs()"}),
                    file=sys.__stdout__,
                )
                return 1
            raw_programs = factory()
            entries = normalize_entries(raw_programs)
            inspected = [inspect_module(name, mod) for name, mod in entries]
            payload = {
                "dspy_version": dspy_version(),
                "active_adapter": active_adapter_name(),
                "programs": inspected,
            }
    except Exception as exc:  # noqa: BLE001
        print(json.dumps({"error": f"{type(exc).__name__}: {exc}"}))
        return 1
    print(json.dumps(payload, allow_nan=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
