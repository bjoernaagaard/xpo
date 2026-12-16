# Build and review DSPy 3.5 programs with xpo dspy

Use the `dspy` workflow of `xpo` to select the simplest, fastest DSPy 3.5 modules, typed signatures, adapters, concurrency primitives, and optimizers while enforcing LM/context hygiene through a recorded Duroxide ledger. Check the `packages` inventory (`dspy`, `pydantic`, `mlflow`, `dspy-monty-interpreter`, `optuna`) before falling back to manual wrappers.

## Asks

- build or review a DSPy 3.5 program
- choose the best and fastest DSPy module, adapter, or optimizer
- audit DSPy modules for LM state, context safety, and concurrency
- optimize a DSPy signature with GEPA, MIPROv2, or SIMBA

## Decision tables

### Modules

| Task | Module | Why |
| --- | --- | --- |
| Classification, extraction, or direct formatting | `dspy.Predict` | Single pass, lowest latency and token cost |
| Multi-step reasoning where rationale lifts accuracy | `dspy.ChainOfThought` | Adds a rationale field without extra tool turns |
| Bounded tool calling over external functions or MCP tools | `dspy.ReAct(..., max_iters=N)` | Explicit iteration cap bounds latency and spend |
| Iterative quality improvement with a reward function | `dspy.Refine` / `dspy.BestOfN` | Replaces hand-rolled retry loops with traced retries |
| Sandboxed code analysis over large inputs | `dspy.RLM` / `dspy.Flex` | Pair with `MontyInterpreter` for isolated execution |

### Adapters and concurrency

| Concern | Recommended DSPy 3.5 API | Avoid |
| --- | --- | --- |
| Structured records and verdicts | Pydantic `BaseModel` + `dspy.JSONAdapter()` | `json.loads(pred.field)` on raw string outputs |
| Long Markdown or prose replies | `dspy.XMLAdapter()` | `TwoStepAdapter` (deprecated) |
| Parallel fan-out inside a module | `dspy.Parallel(num_threads=N)` or `Module.batch(...)` | `ThreadPoolExecutor` or sequential predictor loops |
| Thread-local overrides inside `forward` | `with dspy.context(adapter=...):` | `dspy.configure(...)` inside `forward` |
| Model and cache binding | Runner `set_lm` / `dspy.context(lm=..., cache=...)` | `dspy.LM(...)`, `set_lm`, or `cache=False` inside a module |

### Optimizers

| Optimizer | Best fit | Guardrails |
| --- | --- | --- |
| `dspy.GEPA` | Rich text/rubric metrics returning `ScoreWithFeedback` | Set `track_stats=True` when using `track_best_outputs=True`; use a generalizing instruction proposer |
| `dspy.MIPROv2` | Joint instruction and few-shot demo search | Pass `auto` in `("light", "medium", "heavy", None)` |
| `dspy.SIMBA` / `dspy.BootstrapFewShotWithRandomSearch` | Fast demo-driven improvement on compact datasets | Keep test split strictly isolated from optimization |

## Code

```python
import dspy
from pydantic import BaseModel, Field


class Verdict(BaseModel):
    label: str = Field(description="Predicted class label")
    confidence: float = Field(description="Score between 0 and 1")


class Classify(dspy.Signature):
    """Classify one text item into a structured verdict."""

    text: str = dspy.InputField(desc="Input text to classify")
    verdict: Verdict = dspy.OutputField(desc="Typed classification verdict")


class BatchClassifier(dspy.Module):
    """Stateless DSPy 3.5 module that leaves LM binding to callers."""

    def __init__(self) -> None:
        super().__init__()
        self.classify = dspy.Predict(Classify)

    def forward(self, texts: list[str]) -> list[Verdict]:
        examples = [dspy.Example(text=item).with_inputs("text") for item in texts]
        with dspy.context(adapter=dspy.JSONAdapter()):
            outputs = self.classify.batch(examples, num_threads=8)
        return [output.verdict for output in outputs]
```

## Commands

1. `uvx xpo@latest catalog dspy --format json` (MCP `workflow_catalog` with `workflow: "dspy"`) lists the facts, checklist questions and recommended `packages`.
2. `uvx xpo@latest workflow survey dspy <paths> --format json` (MCP `workflow_survey`) reports `findings`, `open_questions`, `coverage` and the `packages` inventory without writing the ledger.
3. `uvx xpo@latest workflow start dspy <paths> --format json` (MCP `workflow_start`) records a durable run in `.xpo/ledger.sqlite` with the same findings and questions. It refuses Python files it cannot read.
4. Answer each question with evidence through `uvx xpo@latest workflow answer <run_id> <question_id> "<reason>"` (MCP `workflow_answer`), and resume with `uvx xpo@latest workflow status <run_id>` (MCP `workflow_status`).
5. `uvx xpo@latest workflow finish <run_id>` (MCP `workflow_finish`) closes the run. It refuses a run that still holds findings or unanswered questions: fix the code and start a new run, or pass `--force` to close it with them on record.

Use `uvx xpd@latest find 'parallel batch predictor execution' --package dspy` and `uvx xpd@latest find dspy.Parallel --exact` to verify DSPy 3.5.0 symbols against the bundled index, and `uvx xpd@latest check <paths> --format json` for the rules below.

## Rules

- dspy/configure-in-forward
- dspy/direct-forward-call
- dspy/cache-disabled-in-module
- dspy/single-threaded-eval
- dspy/unbounded-react-iters
- dspy/gepa-track-best-outputs-without-stats
- dspy/mipro-v2-invalid-auto
- dspy/deprecated-react-v2
- dspy/deprecated-two-step-adapter
- dspy/deprecated-field-args
- dspy/deprecated-signature-optimizer
