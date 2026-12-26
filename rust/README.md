# Rust workspace

The Cargo workspace of the Rust port of the Workflow tooling. It is separate
from the Python release source: nothing here is part of a Workflow release.

Crates, under `crates/`:

- `workflow-core`: the library the other crates share.
- `workflow`: the `workflow` binary.
- `workflow-manager`: the `workflow-manager` binary.
- `workflow-controller`: the `workflow-controller` binary.
- `workflow-pyast`: a port of CPython 3.14.10's tokenizer and parser for
  `ast.parse` (D-017), standard library only, with PSF-derived code
  (`crates/workflow-pyast/NOTICE`, `crates/workflow-pyast/docs/PYAST.md`);
  `workflow-core` depends on it (the `pyast.*` parity ops).
- `workflow-platform`: platform services for the Manager and the Controller: the HTTPS client
  (`crates/workflow-platform/docs/HTTPS.md`), child processes and Ctrl-C (`src/process/`, D-034).
  It depends on `workflow-core`; `workflow` and `workflow-core` must not depend on it.

The toolchain is pinned in `rust-toolchain.toml`; the external dependencies are
`serde_json` (D-008), `sha2` (the digests of `workflow_fingerprint`) and, in
`workflow-platform` only, `ureq`, `rustls` and `aws-lc-rs`,
which need a C compiler to build. `deny.toml` configures cargo-deny.

`release/` has the tools that pack and check a release of a program (`release/README.md`); nothing is
released yet.

CI: `.github/workflows/rust.yml`, called by `ci.yml`'s `rust` job when
anything under `rust/` changes. `ci/affected_crates.py` picks the crates that
changed plus their dependents (everything when a workspace file changes);
the workflow runs `cargo fmt`, `cargo clippy` and `cargo test` for them, then
`cargo deny` and `cargo audit`; side by side, it builds the parity shim once and
runs parity in two duration-weighted shards. The shards run `check` on the
full corpus. PRs select live `both` by changed case directories. Main pushes
select it by the broader diff, recording stamps and shard fingerprints. The
weekly main audit and `force_full` dispatches run both commands over the
whole corpus, including the dispatch for the integrated merge-queue candidate.
See [Trusted recordings and live runs](parity/README.md#trusted-recordings-and-live-runs).
Run the Rust tests locally with `cd rust && cargo test --locked`. The process tests of
`workflow-platform` and `workflow-controller` (the files of `tests/` with `mod namespace`) run in
PID namespaces (`unshare`) and fail where none can be made.

The golden set that cutover criterion (b) requires green, and how the private trailer corpus
runs in CI from an encrypted copy, are defined in
[docs/rust-port/GOLDENS.md](../docs/rust-port/GOLDENS.md).
