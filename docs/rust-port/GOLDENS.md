# Rust port: the golden set

> For: the two orchestrator lanes and the owner. Defines "goldens", the word cutover criterion (b)
> uses ("passing goldens", `DECISIONS.md` D-001/D-014 and the step 7 plan). Slice C2.

## What a golden is

A golden is a test in `rust/` that pins the Rust port to a fixed or regenerated answer of the
frozen Python (Python 3.14.10 and the pinned oracle, `rust/parity/oracle.json`), and that is not
part of the parity corpus (`rust/parity/`, criterion (a)). The golden set below is the whole
definition: a test not listed here is not a golden.

## The set

All paths are under `rust/crates/workflow-core/tests/` unless stated. Every test runs in the CI
job `rust / checks` (`cargo test`, and the Python steps), except where the last column says so.

| test | what it pins | CI job |
|---|---|---|
| `json_golden.rs`, with `data/*.in.json` / `*.out.json` from `data/generate.py` | `workflow_core::json` against vectors recorded under Python 3.14 (canonical state bytes, compact output, refusals) | checks |
| `exception_vectors.json`, read by `python_tables.rs` | the exception model's messages against the vectors `rust/codegen/gen_exception_vectors.py` records | checks |
| `python_tables.rs` | generated tables, exception model and constants against `workflow_state.py` (regenerate and compare) | checks |
| `fingerprint_tables.rs` | `fingerprint_constants.rs` against `workflow_fingerprint.py` | checks |
| `gate_policy_tables.rs` | `gate_policy_constants.rs` against `workflow_gate_policy.py` | checks |
| `protocol_tables.rs` | `protocol_constants.rs` against `workflow_protocol.py` | checks |
| `pytables_fresh.rs` | `src/pytables.rs` equals what `tools/gen_py_tables.py` prints under Python 3.14 | checks |
| `pyargparse_probes.rs` with `data/pyargparse_probes.json` | the argparse port against probes recorded from the real parsers | checks |
| cross-language: `pyjson_python.rs`, `py_int_python.rs`, `forge_python.rs`, `git_python_equivalence.rs`, `state_io_cross_language.rs`, `gate_policy_evidence_git_calls.rs`, `gate_policy_history_calls.rs` | Rust against live CPython 3.14 and the frozen scripts (JSON parse, integer and datetime formatting, git argument and error equivalence, lock interoperability, gate-policy git calls) | checks |
| `trailer_corpus.rs` | `trailers::commit_trailers` against `_commit_trailers` over 1859 recorded commit messages | checks, when `TRAILER_CORPUS_PASSPHRASE` is available (see below); otherwise it skips |

The cross-language list is the one `rust/ci/affected_crates.py` names under `EXTERNAL_INPUTS`
(the tests that read the frozen Python); the earlier plan text cited "README 448-456", which
`rust/README.md` no longer has. The step 7 plan's other names all exist at the paths above.

## The rule

The whole set must be green on the cutover head, in a `rust / checks` run of that exact commit
on `main`, **with the trailer corpus test having run** (not skipped): the log of the "Trailer
corpus" step must show the test passing, and a skip on the cutover head does not count. The
parity corpus (criterion (a)) is separate; this rule is criterion (b) only.

## The trailer corpus in CI

The corpus (1859 commit messages of the Controller and Manager histories with `_commit_trailers`'
answer for each) is private. Owner decision Q-O6: CI runs it from an encrypted, compressed copy
committed to the repository, `rust/crates/workflow-core/tests/data/trailer_corpus.jsonl.xz.gpg`
(xz -9, then gpg AES-256 symmetric, SHA-512 key derivation). Only the passphrase is secret, in
the repository secret `TRAILER_CORPUS_PASSPHRASE`. The plaintext is never committed.

The `checks` job's "Trailer corpus" step (`rust/ci/run_trailer_corpus.sh`) runs whenever
`workflow-core` is affected:

| case | result |
|---|---|
| secret set, file decrypts, test passes | the step passes |
| secret set, the file is missing, the passphrase is wrong, or the test fails | the step **fails** (`WF_TRAILER_CORPUS_REQUIRED=1` turns the test's skip into a failure) |
| secret absent (a fork's pull request, or the secret is not set) | the log says the test was not run, and the step passes |

Handling: the secret is in that one step's `env` and nowhere else (not the job's, not the
workflow's); gpg reads it from a file descriptor, and it is dropped from the environment before
`cargo` runs. The workflow is never triggered by `pull_request_target`, so a fork's code never
sees the secret. The plaintext is in a private directory under `RUNNER_TEMP`, removed when the
step ends, and no step uploads or caches `RUNNER_TEMP`. `WF_TRAILER_CORPUS_REDACT=1` (set by the
script) makes a failure name only the record index and sha, never commit content. The job has
`contents: read` and `actions: read` only.

Local runs read the plaintext in place (`DEFAULT_CORPUS` in `trailer_corpus.rs`, or
`WF_TRAILER_CORPUS`); with neither flag set an absent corpus skips, loudly, as before.

### Refreshing it

Rebuild the plaintext with its `build_corpus.py` (see its README in the baseline directory), then
as the owner:

```
rust/ci/encrypt_trailer_corpus.sh --force \
  /home/rodrigo/.local/share/rust-migration/baseline/controller-trailers/trailers.jsonl
```

The script compresses and encrypts with a new random passphrase, checks the round trip, sets
the secret `TRAILER_CORPUS_PASSPHRASE` on `RodrigoFAbreu/workflow` through `gh secret set`
(passphrase on stdin), writes the encrypted file, and prints its sha256. Commit the encrypted
file in the same pull request as any change that depends on it. The first run needs no
`--force`. The passphrase is never shown or stored: a lost one means running the script again.
Between the secret change and the merge of the new file, a run fails the decryption; set the
secret just before the pull request is merged, or expect one red run.
