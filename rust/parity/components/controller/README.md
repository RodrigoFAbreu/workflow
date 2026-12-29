# Parity component: the Workflow Controller

Compares the Rust Controller with the published Controller v1.35.3, commit
`ffbdf8d8d2c59068ffa7e754994132f98ae5ad9c` (D-030). The general rules are in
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

A slow case (a cost above 53000 in `shard-costs.json`: a side of more than about
40 s) needs `"timeout": 300` or more in its `case.json`, written by its generator
if it has one; `test_limits.py` fails without it.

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
- An adapter ends through `adapters/scene_setup.py`. A setup step or an own check of the scene that fails is no result: the
  adapter exits 97 and says `SETUP-FAILED` with a word of this run alone, so that `record` refuses it and two sides that
  break in the same way do not agree. What the program under test does, an adapter tells in its output, and it exits 0.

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

## Whole commands

`tools/gen_c23a_cases.py` writes the cases of the command line; `--check` compares them with the generator.
Their Rust side is `workflow-controller-parity-cli`: the program, built to say that it is v1.35.3. Both sides run
under `fixtures/run_command.py`, which gives the command a home of its own, prepares files, serves a fake
SignalHub on the loopback, and closes or fills an output when the case asks for it.

`tools/gen_c23b_cases.py` writes the cases of the commands that look at a target, and of `resume`. They run under
`adapters/cli_target_wrappers.py`, which builds a target with a stand-in for its Workflow, job and run records and
real processes, then runs several commands in it. It prints each command's output and exit code, every file that the
command made or changed, and which processes ended. Its docstring lists the fields of a scene.

`tools/gen_c23c_cases.py` writes the cases of `usage`. `adapters/cli_usage_wrappers.py` runs them in the same scenes and
adds the clock of the usage budget, stand-ins for the programs that `--refresh` starts, and a fake SignalHub. No pause of
`--wait` takes real time: `adapters/cli_usage_clock.py` and `workflow-controller-parity-cli` take the time from a folder
of the scene, and note each pause there.

`tools/gen_c23d_cases.py` writes the cases of `step` and `run`. They run under `adapters/cli_step_wrappers.py`, the same
scenes with a stand-in for Claude, and for the reviewer Codex when the case has one, whose script the case gives. A run
can say what happens at a given moment of a command: a Ctrl-C, or a file that changes.

`tools/gen_c24g_cases.py` writes the cases of the loop between a pull request and the acceptance of a milestone, and of the
releases of a trunk. The first run under `adapters/pr_loop_wrappers.py`: whole steps with the scripts of a real Workflow,
where `adapters/pr_loop_effects.py` is the worker, the person and `gh`.

`tools/gen_c24i_cases.py` writes the cases of a Ctrl-C while the commits of a worker of Codex are landed, and of the
`resume` after it. Git runs there with a fixed PATH and without hooks, so a lock, a filter and a configuration that is a
pipe stop each command where the Ctrl-C has to come.

`tools/gen_c24c1_cases.py` writes the cases of whole commands that the tests of one step still ask for. They run under
`adapters/cli_job_wrappers.py`, the scenes of `step` and `run`, where a second command can run beside the first one, and
the log of a job tells the kinds and the numbers of its events.

`tools/gen_c24c2_cases.py` writes the cases of whole lifecycles over several commands. They run under
`adapters/cli_lifecycle_wrappers.py`, the same scenes again, where a Controller can be killed while its worker runs, a
worker waits for a word of the scene and not for a time, a later call can name what an earlier command made, and a
SignalHub on the loopback tells what it was sent.

`tools/gen_c24b2_cases.py` writes the cases of a worker of Codex in a whole step: its launch, the landing, its budget and
usage limit, and a Controller that ends while it runs. They run under `adapters/job_step_wrappers.py`; one, of the commands
that read a record, under `adapters/cli_target_wrappers.py`. `c24b2-judged` and `c24b2-adopted-policy` have the real Workflow
2.29.22 in place of the stand-in. A wait that ends without its event makes the case fail.

`tools/gen_c24j_cases.py` writes the cases of a user's own home of Codex, and those of the differences in
`defects/c24j.toml`. The cases of the help run under `fixtures/run_in_terminal.py`, in a terminal of a given width.

`tools/gen_c24h_cases.py` writes the cases of the notices about a merge and its release. They run under
`adapters/merge_notice_wrappers.py`, the scenes of whole lifecycles with a bound milestone branch and the stand-in of
GitHub of the branch cases, which merges and releases. `adapters/merge_notice_rules.py` can hold a call of Git or
GitHub until a file of the scene is there.

`tools/gen_shipped_cases.py` writes the `shipped-*` cases: the installed `workflow-controller` itself, so that the packed
program of a release can be run against the same recordings. They must not depend on the build: no `--version`, and the
identity of the program is masked as a whole. `shipped-admit` installs the real scripts of Workflow 2.29.22
(`fixtures/installed_workflow.py`) and expects the release to be admitted; the other `shipped-*` cases about a
repository expect a refusal. All use a stand-in for the Manager.

`verify-self-copy` and `version-no-self-copy` differ from Python on purpose (DIV-CONTROLLER-SELF-COPY).
