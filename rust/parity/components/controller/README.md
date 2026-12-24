# Parity component: the Workflow Controller

Compares the Rust Controller with the published Controller v1.35.1, commit
`aec88d3d37630575edfa839e96d5b883fdcaa4df` (D-030). The general rules are in
`rust/parity/README.md`; this file holds only what differs.

## Adding a function

1. Rust: one line in `OPS` and one function in the slice's file under
   `rust/crates/workflow-controller/src/parity_ops/`.
2. Python: name `controller.<module>.<function>` in the case. When an argument or the
   result is not plain JSON, add a wrapper to `adapters/controller_wrappers.py`.
3. Case: `cases/<slice>-<name>/case.json`; copy `c0-echo-scalars`. Then run
   `python3 rust/parity/parity.py record <case>` and `both <case>`.
   A case with `"rust_shim": null` records Python only and shows as SKIP.
4. A deliberate difference: `defects/<slice>.toml`.
5. Ledger: `rust/coverage/controller/verdicts/<slice>.toml`, then
   `python3 rust/coverage/controller/controller_ledger.py --write`.

## Frames

| Frame | Meaning |
|---|---|
| `#str`, `#bytes` | the result was text or bytes, written raw |
| `#json` | any other result, compact, dicts in insertion order |
| `#refusal` | a `ControllerError`: `{"class","code","message","evidence"}` |
| `#exception` | any other exception: `Class: message` |

These differ from the Workflow's frames: keys are not sorted, because the Controller's
records keep their order, and a refusal has its own frame.

- **Floats**, in arguments and results, are `{"__float__": "<Python repr>"}`, also for
  `nan` and `inf`. A bare float in a case is refused. A real dict key made of `__float__`
  with any extra leading underscores gets one more underscore, so nothing is ambiguous.
- A tuple is written as a list. Any other type, and a dict key that is not a string,
  is refused: the wrapper converts it, a set in a stated order.
- Exit 2 without a frame means that the case or the wrapper is wrong. That includes text
  with a lone surrogate, which neither side can write.

## Fake `claude`, `codex` and `gh`

`fixtures/fake_cli.py` stands in for all three; its docstring has the scenario format.
Start both argvs of a case with it, and give the scenario in the case's `input/`:

```
["{PYTHON}", "{COMPONENT}/fixtures/fake_cli.py", "run", "scenario.json", "calls.jsonl", "--",
 "{RUST_TARGET}/workflow-controller", "step", "..."]
```

`calls.jsonl` then is part of the compared result: argv, environment names and a digest
of stdin per call. It never holds an environment value, but it does hold argv, so never
script a real token. A call without a scripted reply fails the case. The fakes print
captured output only; a slice whose worker must change files adds that to the fake.
