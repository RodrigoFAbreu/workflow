# Parity component: the Workflow Manager

Compares the Rust Manager with the published Manager v1.23.4. `oracle.json` holds its digests and
`rust/coverage/manager/manager_ledger.py` its commit. The general rules are in
`rust/parity/README.md`; this file holds only what differs.

## Adding a function

1. Rust: one operation in the slice's own `OPS`, such as `parity_release.rs`; `parity_ops.rs` in
   `rust/crates/workflow-manager/src/` lists the slices.
2. Python: name `workflow_manager.<module>.<function>` in the case. When an argument or the
   result is not plain JSON, add a wrapper to `adapters/manager_wrappers.py`, or to a module of
   the slice's own, such as `adapters/retention_policy_wrappers.py`.
3. Case: `cases/<slice>-<name>/case.json`; copy `m0-echo-values`. Then run
   `python3 rust/parity/parity.py record <case>` and `both <case>`. The m1-* cases are written by
   `tools/gen_m1_cases.py`; add one there and run it.
4. A deliberate difference: `defects/<slice>.toml`.
5. Ledger: `rust/coverage/manager/verdicts/<slice>.toml`, then
   `python3 rust/coverage/manager/manager_ledger.py --write`.

A case without a Rust side (`"rust_shim": null`, `argv.rust` null) shows as SKIP. The component's
tests still compare its recording with the live Python.

## Frames

| Frame | Meaning |
|---|---|
| `#str`, `#bytes` | the result was text or bytes, written raw |
| `#json` | any other result, compact, dicts in insertion order |
| `#refusal` | an exception class of the Manager's own: `{"class","message","fields"}` |
| `#exception` | any other exception: `Class: message` |

- `fields` holds the exception's attributes, in the order its `__init__` sets them. The Manager's
  exceptions share no base class and have no common code.
- A dataclass is written as a dict of its fields, a tuple as a list. Any other type, and a dict key
  that is not a string, is refused: the wrapper converts it, a set in a stated order.
- **Floats**, in arguments and results, are `{"__float__": "<Python repr>"}`, also for `nan` and
  `inf`. A bare float in a case is refused. A real dict key made of `__float__` with any extra
  leading underscores gets one more underscore.
- Exit 2 without a frame means that the case or the wrapper is wrong.

## Command cases

Copy `m0-cli-bootstrap`. Both argvs start with the same setup, `fixtures/run_case.py` and its
options; its docstring lists them. After `--` comes the Manager:

```
Python  "{PYTHON}", "-s", "-S", "-B", "{COMPONENT}/adapters/manager_cli.py", "{ORACLE}", ARGUMENTS
Rust    "{RUST_TARGET}/workflow-manager", ARGUMENTS
```

- The release source, the cache, the target, `HOME` and `TMPDIR` lie in the working directory, so
  everything that the Manager writes is compared.
- The recorded `installed_at`, `updated_at` and `source.from`, the cache's `SOURCE` and the
  "discovered from" lines hold a time or the temporary directory: declare `utc-now` and `tmp-paths`.
- Do not use the harness's `repo`: it makes the working directory itself the repository, and
  the Manager refuses a cache inside the repository.

The `m9a-*` cases are written by `tools/gen_m9a_cases.py`, and `tools/m9a_temporary.json` lists
which of their outputs hold the temporary directory. `fixtures/m9a_steps.py` holds the `--step`
setups. Those that need other pins than the compiled ones run `workflow-manager-parity-cli`, which
takes a pin file and a version and is never released.

The `m9b-*` cases, for the commands that change a repository, are written by
`tools/gen_m9b_cases.py`. They run `run_case.py --scrub`, which stands in for the normalizers, and
a case that refuses adds `--still`, which records whether the tree, the cache and `HOME` moved.

## Synthetic releases and target states

`fixtures/generate.py` writes both; its tests compare the committed files with a new run.

- `releases/90.1.0` and `releases/90.2.0` have the shape of a real package. Between them one file is
  added, one removed, one changed and one made executable, and both managed blocks change.
- `targets/` holds `plain`, `installed-90.1.0` and `updated-90.2.0`. Drift is a file in the case's
  `input/target/`, or `--remove`. A downgrade is `--target updated-90.2.0` and release 90.1.0.
- **They are frozen once recorded.** For anything else add a version or a state. No case sees it
  unless it names it.
- The archives are compressed by the generator itself, because zlib builds differ in their output.

## Trust

The Manager installs a release that it has no pin for when the source's own `SHA256SUMS` and
manifest agree, and records it as `discovered`. The synthetic releases are accepted that way, with
the Manager's ordinary options and an unchanged product.

A case about *pinned* releases needs pins for them. `manager_cli.py --pins {COMPONENT}/fixtures/pins.json`
replaces the pin file on the Python side only, as the Manager's own tests do. The Rust side gets the
same file through the parity shim, which is never released: the library takes the pins as a value, the
product passes only the ones compiled into it, and no option, variable, file or build feature of the
product changes them. The slice that ports the pins adds that to the shim.

## No network

- `run_case.py`, on both sides, refuses a release source that is not a directory, `file://` or
  `http://` to this machine, and an empty one, which would mean GitHub.
- `network_guard.py`, on the Python side, ends the process at the first use of another host's name
  or address. The harness records no such run.
- `fixtures/web.py` gives the m4-* cases servers on ports of this machine, the same for both sides, and
  stops them with the case. GitHub is one of them: `https_proxy` and `SSL_CERT_FILE`, which every
  user has, lead `api.github.com` to a proxy of the case and name the test authority. The keys in
  `fixtures/tls` belong to no real host; `fixtures/gen_tls.sh` wrote them. `run_case.py --served` does
  the same for a command case; both guards stay as they are.
- `test_component.py` tests the first two, and that every command case goes through them.

## Real releases

`tools/compare_releases.py` is run by hand, not by CI. It takes a folder with one
`<version>/` per published release (`SHA256SUMS`, manifest and archive), for example a copy of
a release cache, and gives it to both Managers as `--release-source`, so nothing is downloaded.
It goes through bootstrap, status, verify, doctor, update, downgrade, uninstall, `releases` and
`package verify`, and compares outputs and whole trees after each step. Its docstring lists
what it evens out.

For each release that carries the retention script it also runs a preview, a confirmed and an
unattended cleanup, with a stand-in `gh` and the archive store under a scratch `HOME`. Then it
runs the frozen suites of the newest release in the repository the Rust Manager bootstrapped and
in one it updated. These two kinds need Python 3.11 or later and a `--rust-target` outside the
temporary folders, and the suites take well over an hour. A suite that falls short of its
manifest is run in the Python Manager's repository too: the same result there is printed as a
NOTE about the machine (a suite can need a newer Git than the one on PATH), a different one is a
difference.

```
cargo build -p workflow-manager --bins        # in rust/
python3 rust/parity/components/manager/tools/compare_releases.py --releases DIR [--jobs 3]
```

A full run takes a long while; `--only TEXT` (repeatable) runs the scenarios whose name starts
with `TEXT`, and `--list` names them. A differing scenario's two repositories are kept under
`--work`.

It runs the parity program of the Rust Manager, not the shipped binary.

Last compared:

- all 69 published releases: 543 scenarios, 5312 steps, 0 different, 0 broken;
- later, the newest three again: 25 scenarios, 261 steps, 0 different, 0 broken.

In both runs the acceptance matrix, in `suites-bootstrapped-2.29.23` and in
`suites-updated-2.29.22-2.29.23`, fell short of its manifest (453 run, 8 failing) in both
Managers' repositories alike.
