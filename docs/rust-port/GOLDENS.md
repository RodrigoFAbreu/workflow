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
| `trailer_corpus.rs` | `trailers::commit_trailers` against `_commit_trailers` over 1859 recorded commit messages the `Trailer corpus` workflow, after a merge to `main` (see below); locally before a merge |

The cross-language list is the one `rust/ci/affected_crates.py` names under `EXTERNAL_INPUTS`
(the tests that read the frozen Python); the earlier plan text cited "README 448-456", which
`rust/README.md` no longer has. The step 7 plan's other names all exist at the paths above.

## The rule

The whole set must be green on the cutover head, in a `rust / checks` run of that exact commit
on `main`, **and the `Trailer corpus` workflow (`trailer-corpus.yml`) must have a successful run
of that same commit on `main`** (a push run, or a `workflow_dispatch` of `main` at that commit).
A red or missing trailer-corpus run on the cutover head does not count. The parity corpus
(criterion (a)) is separate; this rule is criterion (b) only.

## The trailer corpus

The corpus (1859 commit messages of the Controller and Manager histories with `_commit_trailers`'
answer for each) is private. Owner decision Q-O6: CI runs it from an encrypted, compressed copy
committed to the repository, `rust/crates/workflow-core/tests/data/trailer_corpus.jsonl.xz.gpg`
(xz -9, then gpg AES-256 symmetric, SHA-512 key derivation). Only the passphrase is secret. The
plaintext is never committed.

### Where it runs

- **Before a merge: locally.** A lane runs
  `cd rust && cargo test --locked -p workflow-core --test trailer_corpus` on the machine that has
  the private plaintext (`DEFAULT_CORPUS` in `trailer_corpus.rs`, or `WF_TRAILER_CORPUS`). The
  plaintext is read in place and nothing leaves the machine. Without the file the test skips;
  set `WF_TRAILER_CORPUS_REQUIRED=1` to make an absent corpus a failure. A bare pass can be a
  skip, so run it with `-- --nocapture` and read the output: the line
  `trailer corpus: 1859 of 1859 records equal` means it ran over the whole corpus, a `SKIP:` line
  means it did not run.
- **After a merge: the `Trailer corpus` workflow.** `.github/workflows/trailer-corpus.yml` runs on
  a push to `main` (paths: the crates, the lock file, the toolchain file, the script and the
  workflow itself), weekly, and on `workflow_dispatch`. It has no `pull_request` or
  `pull_request_target` trigger. Its single job uses the GitHub environment `trailer-corpus`,
  whose deployment-branch policy allows only `main`, so GitHub refuses the secret to any other
  ref. The passphrase is an **environment** secret of that environment, not a repository secret,
  and appears only in the env of the job's decrypt step (`rust/ci/run_trailer_corpus.sh`). The
  job has `contents: read`, checks out with `persist-credentials: false`, and uploads and
  caches nothing. It assumes GitHub-hosted, ephemeral runners: never run it on a self-hosted
  runner.

How to read the workflow's result:

| result | meaning |
|---|---|
| green | the file decrypted and the test passed over the whole corpus |
| red, `::error::TRAILER_CORPUS_PASSPHRASE is empty` | the environment secret is not set: a misconfiguration |
| red, "did not decrypt", with gpg's message | wrong passphrase (for example mid-rotation) or a corrupt file; gpg's message tells them apart |
| red, "is missing" | the encrypted file is not in the commit |
| red in `cargo test` | a trailer mismatch; the output names the record index and sha only (`WF_TRAILER_CORPUS_REDACT=1`), never commit content. Reproduce locally against the plaintext |

The script drops the passphrase from its own environment before `cargo` starts, but the step's
shell still holds it while the test runs: the protection is that the job runs only code already on
`main`, on a ref the environment allows, not that the test cannot reach it. The plaintext is in a
private directory under `RUNNER_TEMP`, removed when the step ends. The local plaintext should be
mode 600: the owner may want to run `chmod 600` on the file at `DEFAULT_CORPUS`.

### One-time owner setup

Before the first run of `rust/ci/encrypt_trailer_corpus.sh`, create the environment and restrict
it to `main`. This is the documented GitHub REST sequence (repository `RodrigoFAbreu/workflow`):

```
gh api -X PUT repos/RodrigoFAbreu/workflow/environments/trailer-corpus \
  --input - <<< '{"deployment_branch_policy":{"protected_branches":false,"custom_branch_policies":true}}'
gh api -X POST repos/RodrigoFAbreu/workflow/environments/trailer-corpus/deployment-branch-policies \
  -f name=main -f type=branch
```

Then run the script (below). Do not create a repository secret of the same name.

### Refreshing it

Rebuild the plaintext with its `build_corpus.py` (see its README in the baseline directory), then
as the owner:

```
rust/ci/encrypt_trailer_corpus.sh --force \
  /home/rodrigo/.local/share/rust-migration/baseline/controller-trailers/trailers.jsonl
```

The script compresses and encrypts with a new random passphrase, checks the round trip, sets
the environment secret `TRAILER_CORPUS_PASSPHRASE` of `trailer-corpus` on `RodrigoFAbreu/workflow`
through `gh secret set --env` (passphrase on stdin), writes the encrypted file, and prints its
sha256. Commit the encrypted file in the same pull request as any change that depends on it. The
first run needs no `--force`. The passphrase is never shown or stored: a lost one means running
the script again.

Rotation window: from `gh secret set` until the pull request with the new encrypted file is
merged, the `Trailer corpus` workflow on `main` fails, because the new passphrase does not open
the old file. Pull requests are not affected, since the corpus does not run on them. Set the
secret just before the merge, and expect one red `main` run if a push lands in between. (A
two-secret rotation that tries a next passphrase too would avoid the window; it is not
implemented.)
