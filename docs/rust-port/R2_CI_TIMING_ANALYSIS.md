# R2a — CI timing analysis (read-only)

Scope: snapshots supplied under `scratch/r2a/runs`; no GitHub access. Per-step times are elapsed wall clock from recorded start/finish timestamps, rounded to minutes. Completed entries with snapshot JSON only. Requested 15 PR/5 main were not all present: CI yielded 12 PR/4 main snapshots; conformance 14 PR/4 main. Missing snapshot files reduce sample sizes and are not imputed. Tables show median/max and sample count. Jobs absent on a run are omitted (conditional jobs).

### CI — PR: 12 snapshots; median/max minutes

| Job or step | Median / max | n |
|---|---:|---:|
| Job: aggregate | 0.03/0.08 | 12 |
| Job: build-and-publish | 0.00/0.00 | 12 |
| Job: changes | 0.70/0.90 | 12 |
| Job: freeze-guard | 0.59/0.85 | 12 |
| Job: release-published | 0.00/0.00 | 12 |
| Job: rust / changes | 0.60/0.90 | 12 |
| Job: rust / checks | 8.59/9.83 | 12 |
| Job: rust / parity (1) | 54.35/74.50 | 12 |
| Job: rust / parity (2) | 60.18/96.15 | 12 |
| Job: rust / parity-shim | 2.94/3.52 | 12 |
| Job: rust / supply-chain | 0.82/1.17 | 12 |
| Job: rust / verdict | 1.15/6.58 | 12 |
| Job: tests | 0.00/0.00 | 7 |
| Job: tests / changes | 0.57/0.85 | 5 |
| Job: tests / checks | 3.48/3.70 | 5 |
| Job: tests / docs-tests / Python tests | 0.60/0.88 | 5 |
| Job: tests / release-source-conformance | 12.47/16.33 | 5 |
| Job: tests / update-fixture | 12.67/17.47 | 5 |
| Job: tests / verdict | 0.05/0.05 | 5 |
| aggregate — Complete job | 0.00/0.02 | 12 |
| aggregate — Require every job | 0.00/0.03 | 12 |
| aggregate — Set up job | 0.00/0.02 | 12 |
| changes — Complete job | 0.00/0.02 | 12 |
| changes — Decide what changed | 0.00/0.02 | 12 |
| changes — Post Run actions/checkout@v4 | 0.00/0.02 | 12 |
| changes — Run actions/checkout@v4 | 0.63/0.83 | 12 |
| changes — Set up job | 0.02/0.03 | 12 |
| freeze-guard — Complete job | 0.00/0.02 | 12 |
| freeze-guard — Post Run actions/checkout@v4 | 0.02/0.02 | 12 |
| freeze-guard — Refuse changes to the frozen release source | 0.00/0.00 | 12 |
| freeze-guard — Run actions/checkout@v4 | 0.53/0.78 | 12 |
| freeze-guard — Set up job | 0.02/0.05 | 12 |
| rust / changes — Complete job | 0.00/0.00 | 12 |
| rust / changes — Decide which crates are affected | 0.02/0.05 | 12 |
| rust / changes — Post Run actions/checkout@v4 | 0.00/0.02 | 12 |
| rust / changes — Post Run actions/setup-python@v5 | 0.00/0.02 | 12 |
| rust / changes — Read completed main parity audits | 0.00/0.02 | 12 |
| rust / changes — Record explicit full parity request | 0.00/0.00 | 12 |
| rust / changes — Run actions/checkout@v4 | 0.51/0.80 | 12 |
| rust / changes — Run actions/setup-python@v5 | 0.00/0.02 | 12 |
| rust / changes — Set up job | 0.02/0.05 | 12 |
| rust / checks — Cache the parity oracle | 0.02/0.03 | 12 |
| rust / checks — Complete job | 0.00/0.00 | 12 |
| rust / checks — Coverage ledger tests | 0.35/0.48 | 12 |
| rust / checks — Ensure the parity oracle | 0.02/0.05 | 12 |
| rust / checks — Install the pinned toolchain | 0.15/0.18 | 12 |
| rust / checks — Parity harness tests | 1.93/2.60 | 12 |
| rust / checks — Post Cache the parity oracle | 0.00/0.02 | 12 |
| rust / checks — Post Run actions/cache@v4 | 1.09/1.37 | 12 |
| rust / checks — Post Run actions/checkout@v4 | 0.00/0.02 | 12 |
| rust / checks — Post Run actions/setup-python@v5 | 0.00/0.02 | 12 |
| rust / checks — Run actions/cache@v4 | 1.51/1.72 | 12 |
| rust / checks — Run actions/checkout@v4 | 0.52/0.82 | 12 |
| rust / checks — Run actions/setup-python@v5 | 0.00/0.02 | 12 |
| rust / checks — Set up job | 0.02/0.05 | 12 |
| rust / checks — Shadow harness tests | 0.19/0.25 | 12 |
| rust / checks — Trailer corpus | 0.00/0.00 | 1 |
| rust / checks — Validate recording stamps | 0.00/0.02 | 12 |
| rust / checks — affected_crates.py tests | 0.03/0.03 | 12 |
| rust / checks — cargo clippy | 0.19/0.23 | 12 |
| rust / checks — cargo fmt | 0.03/0.03 | 12 |
| rust / checks — cargo test | 2.38/2.98 | 12 |
| rust / parity (1) — Cache the parity oracle | 0.03/0.03 | 12 |
| rust / parity (1) — Complete job | 0.00/0.02 | 12 |
| rust / parity (1) — Ensure the parity oracle | 0.03/0.05 | 12 |
| rust / parity (1) — Install the parity binaries | 0.28/0.40 | 12 |
| rust / parity (1) — Install toolchain for fingerprinting | 0.13/0.17 | 12 |
| rust / parity (1) — Parity shard | 53.08/73.13 | 12 |
| rust / parity (1) — Post Cache the parity oracle | 0.00/0.00 | 12 |
| rust / parity (1) — Post Run actions/checkout@v4 | 0.00/0.02 | 12 |
| rust / parity (1) — Post Run actions/setup-python@v5 | 0.00/0.02 | 12 |
| rust / parity (1) — Record full parity shard selection | 0.00/0.00 | 12 |
| rust / parity (1) — Run actions/checkout@v4 | 0.49/0.88 | 12 |
| rust / parity (1) — Run actions/download-artifact@v4 | 0.05/0.08 | 12 |
| rust / parity (1) — Run actions/setup-python@v5 | 0.00/0.00 | 12 |
| rust / parity (1) — Run actions/upload-artifact@v4 | 0.03/0.03 | 12 |
| rust / parity (1) — Set up job | 0.03/0.05 | 12 |
| rust / parity (2) — Cache the parity oracle | 0.02/0.03 | 12 |
| rust / parity (2) — Complete job | 0.00/0.00 | 12 |
| rust / parity (2) — Ensure the parity oracle | 0.00/0.03 | 12 |
| rust / parity (2) — Install the parity binaries | 0.33/0.40 | 12 |
| rust / parity (2) — Install toolchain for fingerprinting | 0.15/0.18 | 12 |
| rust / parity (2) — Parity shard | 58.84/94.88 | 12 |
| rust / parity (2) — Post Cache the parity oracle | 0.00/0.02 | 12 |
| rust / parity (2) — Post Run actions/checkout@v4 | 0.00/0.02 | 12 |
| rust / parity (2) — Post Run actions/setup-python@v5 | 0.00/0.02 | 12 |
| rust / parity (2) — Record full parity shard selection | 0.00/0.00 | 12 |
| rust / parity (2) — Run actions/checkout@v4 | 0.54/0.82 | 12 |
| rust / parity (2) — Run actions/download-artifact@v4 | 0.05/0.07 | 12 |
| rust / parity (2) — Run actions/setup-python@v5 | 0.00/0.02 | 12 |
| rust / parity (2) — Run actions/upload-artifact@v4 | 0.03/0.03 | 12 |
| rust / parity (2) — Set up job | 0.02/0.05 | 12 |
| rust / parity-shim — Build the parity binaries | 0.57/0.72 | 12 |
| rust / parity-shim — Complete job | 0.00/0.00 | 12 |
| rust / parity-shim — Install the pinned toolchain | 0.15/0.18 | 12 |
| rust / parity-shim — Post Run actions/cache@v4 | 0.70/0.93 | 12 |
| rust / parity-shim — Post Run actions/checkout@v4 | 0.02/0.02 | 12 |
| rust / parity-shim — Post Run actions/setup-python@v5 | 0.00/0.00 | 12 |
| rust / parity-shim — Run actions/cache@v4 | 0.75/0.98 | 12 |
| rust / parity-shim — Run actions/checkout@v4 | 0.53/0.62 | 12 |
| rust / parity-shim — Run actions/setup-python@v5 | 0.00/0.02 | 12 |
| rust / parity-shim — Run actions/upload-artifact@v4 | 0.12/0.15 | 12 |
| rust / parity-shim — Set up job | 0.02/0.03 | 12 |
| rust / supply-chain — Complete job | 0.00/0.00 | 10 |
| rust / supply-chain — Install cargo-deny and cargo-audit | 0.00/0.00 | 10 |
| rust / supply-chain — Install the pinned toolchain | 0.15/0.17 | 10 |
| rust / supply-chain — Post Run actions/cache@v4 | 0.00/0.00 | 10 |
| rust / supply-chain — Post Run actions/checkout@v4 | 0.01/0.02 | 10 |
| rust / supply-chain — Put the tools directory on PATH | 0.00/0.00 | 10 |
| rust / supply-chain — Run actions/cache@v4 | 0.03/0.05 | 10 |
| rust / supply-chain — Run actions/checkout@v4 | 0.55/0.87 | 10 |
| rust / supply-chain — Set up job | 0.02/0.05 | 10 |
| rust / supply-chain — cargo audit | 0.03/0.05 | 10 |
| rust / supply-chain — cargo deny | 0.02/0.02 | 10 |
| rust / verdict — Cache the parity oracle | 0.01/0.03 | 12 |
| rust / verdict — Complete job | 0.00/0.02 | 12 |
| rust / verdict — Ensure the parity oracle | 0.01/0.02 | 12 |
| rust / verdict — Post Cache the parity oracle | 0.00/0.02 | 9 |
| rust / verdict — Post Run actions/checkout@v4 | 0.02/0.02 | 9 |
| rust / verdict — Post Run actions/setup-python@v5 | 0.00/0.00 | 9 |
| rust / verdict — Record verified bytecode comparison | 0.00/0.00 | 12 |
| rust / verdict — Record verified full parity coverage | 0.00/0.00 | 12 |
| rust / verdict — Require every job | 0.00/0.02 | 12 |
| rust / verdict — Run actions/checkout@v4 | 0.51/0.80 | 12 |
| rust / verdict — Run actions/download-artifact@v4 | 0.01/0.03 | 12 |
| rust / verdict — Run actions/setup-python@v5 | 0.00/0.02 | 12 |
| rust / verdict — Set up job | 0.02/0.05 | 12 |
| rust / verdict — Verify parity coverage and proof | 0.43/5.98 | 12 |
| tests / changes — Complete job | 0.00/0.00 | 5 |
| tests / changes — Decide whether the release source or its CI changed | 0.02/0.03 | 5 |
| tests / changes — Post Run actions/checkout@v4 | 0.00/0.02 | 5 |
| tests / changes — Post Run actions/setup-python@v5 | 0.00/0.02 | 5 |
| tests / changes — Run actions/checkout@v4 | 0.50/0.78 | 5 |
| tests / changes — Run actions/setup-python@v5 | 0.00/0.02 | 5 |
| tests / changes — Set up job | 0.02/0.05 | 5 |
| tests / checks — Bootstrap and verify a scratch repository | 0.02/0.02 | 5 |
| tests / checks — Build the package | 0.05/0.07 | 5 |
| tests / checks — Complete job | 0.00/0.00 | 5 |
| tests / checks — Install the pinned Workflow Manager | 0.02/0.03 | 5 |
| tests / checks — Install the pinned deflate runtime | 0.03/0.07 | 5 |
| tests / checks — Manager block is valid and measured | 0.05/0.05 | 5 |
| tests / checks — Manager release list is current | 0.00/0.02 | 5 |
| tests / checks — Pending release source is frozen | 0.02/0.02 | 5 |
| tests / checks — Post Run actions/checkout@v4 | 0.02/0.02 | 5 |
| tests / checks — Post Run actions/setup-python@v5 | 0.00/0.02 | 5 |
| tests / checks — Published assets are unchanged | 0.03/0.05 | 5 |
| tests / checks — Published release source is unchanged | 0.00/0.02 | 5 |
| tests / checks — Run actions/checkout@v4 | 0.55/0.95 | 5 |
| tests / checks — Run actions/setup-python@v5 | 0.00/0.00 | 5 |
| tests / checks — Run actions/upload-artifact@v4 | 0.02/0.02 | 5 |
| tests / checks — Save the release list | 0.02/0.05 | 5 |
| tests / checks — Set up job | 0.02/0.02 | 5 |
| tests / checks — Verify the package with the Workflow Manager | 0.00/0.02 | 5 |
| tests / checks — check_docs.py | 0.02/0.03 | 5 |
| tests / checks — release_test.py | 2.52/2.53 | 5 |
| tests / checks — workflow-manager verify . | 0.02/0.03 | 5 |
| tests / docs-tests / Python tests — Complete job | 0.00/0.02 | 5 |
| tests / docs-tests / Python tests — Install local package | 0.00/0.00 | 5 |
| tests / docs-tests / Python tests — Install test dependencies | 0.00/0.00 | 5 |
| tests / docs-tests / Python tests — Post Run actions/checkout@v6 | 0.00/0.02 | 5 |
| tests / docs-tests / Python tests — Post Run actions/setup-python@v7 | 0.00/0.00 | 5 |
| tests / docs-tests / Python tests — Run Python tests | 0.05/0.08 | 5 |
| tests / docs-tests / Python tests — Run actions/checkout@v6 | 0.52/0.78 | 5 |
| tests / docs-tests / Python tests — Run actions/setup-python@v7 | 0.00/0.00 | 5 |
| tests / docs-tests / Python tests — Set up job | 0.02/0.03 | 5 |
| tests / release-source-conformance — Complete job | 0.00/0.00 | 4 |
| tests / release-source-conformance — Post Run actions/checkout@v4 | 0.02/0.02 | 4 |
| tests / release-source-conformance — Post Run actions/setup-python@v5 | 0.00/0.00 | 4 |
| tests / release-source-conformance — Run actions/checkout@v4 | 0.75/0.80 | 4 |
| tests / release-source-conformance — Run actions/setup-python@v5 | 0.01/0.02 | 4 |
| tests / release-source-conformance — Run actions/upload-artifact@v4 | 0.02/0.03 | 4 |
| tests / release-source-conformance — Run the source conformance suites | 13.52/15.48 | 4 |
| tests / release-source-conformance — Set up job | 0.02/0.03 | 4 |
| tests / release-source-conformance — Stage the conformance fixture | 0.02/0.03 | 4 |
| tests / update-fixture — Complete job | 0.00/0.00 | 4 |
| tests / update-fixture — Install the pinned Workflow Manager | 0.02/0.03 | 4 |
| tests / update-fixture — Install the pinned deflate runtime | 0.06/0.08 | 4 |
| tests / update-fixture — Post Run actions/checkout@v4 | 0.00/0.02 | 4 |
| tests / update-fixture — Post Run actions/setup-python@v5 | 0.00/0.00 | 4 |
| tests / update-fixture — Run actions/checkout@v4 | 0.49/0.58 | 4 |
| tests / update-fixture — Run actions/setup-python@v5 | 0.00/0.00 | 4 |
| tests / update-fixture — Run actions/upload-artifact@v4 | 0.03/0.03 | 4 |
| tests / update-fixture — Run the frozen suites over the updated repository | 12.05/16.58 | 4 |
| tests / update-fixture — Save the release list | 0.02/0.03 | 4 |
| tests / update-fixture — Set up job | 0.03/0.05 | 4 |
| tests / update-fixture — Update the previous release to HEAD | 0.03/0.05 | 4 |
| tests / update-fixture — workflow-manager verify the updated repository | 0.00/0.00 | 4 |
| tests / verdict — Complete job | 0.00/0.00 | 5 |
| tests / verdict — Require every job | 0.00/0.02 | 5 |
| tests / verdict — Set up job | 0.00/0.02 | 5 |

Longest individual job duration is not workflow wall time. Across these 12 PR snapshots, the longest observed job is a parity shard (see per-job rows); the end-to-end measure is summarized below.
### CI — main: 4 snapshots; median/max minutes

| Job or step | Median / max | n |
|---|---:|---:|
| Job: aggregate | 0.04/0.07 | 4 |
| Job: build-and-publish / gate | 0.07/0.10 | 4 |
| Job: build-and-publish / release | 0.82/1.18 | 4 |
| Job: changes | 0.47/1.22 | 4 |
| Job: freeze-guard | 0.00/0.00 | 4 |
| Job: release-published | 0.59/0.85 | 4 |
| Job: rust / changes | 0.67/0.87 | 4 |
| Job: rust / checks | 7.88/9.48 | 4 |
| Job: rust / parity (1) | 49.21/80.10 | 4 |
| Job: rust / parity (2) | 46.64/64.00 | 4 |
| Job: rust / parity-shim | 3.13/3.45 | 4 |
| Job: rust / supply-chain | 0.83/0.92 | 4 |
| Job: rust / verdict | 1.37/6.53 | 4 |
| Job: tests / changes | 0.59/0.68 | 4 |
| Job: tests / checks | 3.49/3.65 | 4 |
| Job: tests / docs-tests / Python tests | 0.65/0.67 | 4 |
| Job: tests / release-source-conformance | 15.48/19.97 | 4 |
| Job: tests / update-fixture | 16.98/20.58 | 4 |
| Job: tests / verdict | 0.04/0.07 | 4 |
| aggregate — Complete job | 0.00/0.00 | 4 |
| aggregate — Require every job | 0.00/0.02 | 4 |
| aggregate — Set up job | 0.00/0.00 | 4 |
| build-and-publish / gate — Complete job | 0.00/0.00 | 4 |
| build-and-publish / gate — Resolve the release commit | 0.03/0.07 | 4 |
| build-and-publish / gate — Set up job | 0.00/0.00 | 4 |
| build-and-publish / release — Build the package | 0.03/0.03 | 3 |
| build-and-publish / release — Compare the workflows at the target with the tip's | 0.00/0.00 | 3 |
| build-and-publish / release — Complete job | 0.00/0.00 | 3 |
| build-and-publish / release — Decide what to release | 0.00/0.00 | 3 |
| build-and-publish / release — Install the pinned Workflow Manager | 0.00/0.00 | 3 |
| build-and-publish / release — Install the pinned deflate runtime | 0.05/0.08 | 3 |
| build-and-publish / release — Post Run actions/checkout@v4 | 0.02/0.02 | 3 |
| build-and-publish / release — Post Run actions/setup-python@v5 | 0.00/0.00 | 3 |
| build-and-publish / release — Publish | 0.00/0.00 | 3 |
| build-and-publish / release — Read the release back | 0.03/0.03 | 3 |
| build-and-publish / release — Run actions/checkout@v4 | 0.82/0.97 | 3 |
| build-and-publish / release — Run actions/setup-python@v5 | 0.00/0.00 | 3 |
| build-and-publish / release — Save the release list | 0.02/0.03 | 3 |
| build-and-publish / release — Set up job | 0.02/0.05 | 3 |
| build-and-publish / release — Skip publishing (dry run) | 0.00/0.00 | 3 |
| build-and-publish / release — Verify the package with the Workflow Manager | 0.00/0.00 | 3 |
| changes — Complete job | 0.00/0.00 | 4 |
| changes — Decide what changed | 0.00/0.00 | 4 |
| changes — Post Run actions/checkout@v4 | 0.00/0.02 | 4 |
| changes — Run actions/checkout@v4 | 0.38/1.18 | 4 |
| changes — Set up job | 0.03/0.03 | 4 |
| release-published — Complete job | 0.00/0.00 | 4 |
| release-published — Post Run actions/checkout@v4 | 0.00/0.02 | 4 |
| release-published — Require the manifest's version to be published | 0.03/0.03 | 4 |
| release-published — Run actions/checkout@v4 | 0.50/0.80 | 4 |
| release-published — Set up job | 0.03/0.03 | 4 |
| rust / changes — Complete job | 0.00/0.00 | 4 |
| rust / changes — Decide which crates are affected | 0.03/0.03 | 4 |
| rust / changes — Post Run actions/checkout@v4 | 0.02/0.02 | 4 |
| rust / changes — Post Run actions/setup-python@v5 | 0.00/0.00 | 4 |
| rust / changes — Read completed main parity audits | 0.00/0.02 | 4 |
| rust / changes — Record explicit full parity request | 0.00/0.00 | 4 |
| rust / changes — Run actions/checkout@v4 | 0.56/0.80 | 4 |
| rust / changes — Run actions/setup-python@v5 | 0.00/0.00 | 4 |
| rust / changes — Set up job | 0.02/0.02 | 4 |
| rust / checks — Cache the parity oracle | 0.02/0.03 | 4 |
| rust / checks — Complete job | 0.00/0.00 | 4 |
| rust / checks — Coverage ledger tests | 0.29/0.48 | 4 |
| rust / checks — Ensure the parity oracle | 0.01/0.03 | 4 |
| rust / checks — Install the pinned toolchain | 0.15/0.15 | 4 |
| rust / checks — Parity harness tests | 1.77/2.18 | 4 |
| rust / checks — Post Cache the parity oracle | 0.00/0.02 | 4 |
| rust / checks — Post Run actions/cache@v4 | 0.98/1.30 | 4 |
| rust / checks — Post Run actions/checkout@v4 | 0.01/0.02 | 4 |
| rust / checks — Post Run actions/setup-python@v5 | 0.00/0.00 | 4 |
| rust / checks — Run actions/cache@v4 | 1.52/1.70 | 4 |
| rust / checks — Run actions/checkout@v4 | 0.50/0.65 | 4 |
| rust / checks — Run actions/setup-python@v5 | 0.00/0.02 | 4 |
| rust / checks — Set up job | 0.02/0.03 | 4 |
| rust / checks — Shadow harness tests | 0.18/0.23 | 4 |
| rust / checks — Validate recording stamps | 0.00/0.00 | 4 |
| rust / checks — affected_crates.py tests | 0.02/0.03 | 4 |
| rust / checks — cargo clippy | 0.17/0.20 | 4 |
| rust / checks — cargo fmt | 0.03/0.03 | 4 |
| rust / checks — cargo test | 2.10/2.87 | 4 |
| rust / parity (1) — Cache the parity oracle | 0.02/0.03 | 4 |
| rust / parity (1) — Complete job | 0.00/0.00 | 4 |
| rust / parity (1) — Ensure the parity oracle | 0.02/0.03 | 4 |
| rust / parity (1) — Install the parity binaries | 0.25/0.40 | 4 |
| rust / parity (1) — Install toolchain for fingerprinting | 0.13/0.15 | 4 |
| rust / parity (1) — Parity shard | 48.08/78.88 | 4 |
| rust / parity (1) — Post Cache the parity oracle | 0.01/0.02 | 4 |
| rust / parity (1) — Post Run actions/checkout@v4 | 0.00/0.02 | 4 |
| rust / parity (1) — Post Run actions/setup-python@v5 | 0.00/0.00 | 4 |
| rust / parity (1) — Record full parity shard selection | 0.00/0.00 | 4 |
| rust / parity (1) — Run actions/checkout@v4 | 0.56/0.62 | 4 |
| rust / parity (1) — Run actions/download-artifact@v4 | 0.05/0.08 | 4 |
| rust / parity (1) — Run actions/setup-python@v5 | 0.00/0.00 | 4 |
| rust / parity (1) — Run actions/upload-artifact@v4 | 0.02/0.03 | 4 |
| rust / parity (1) — Set up job | 0.02/0.05 | 4 |
| rust / parity (2) — Cache the parity oracle | 0.03/0.03 | 4 |
| rust / parity (2) — Complete job | 0.00/0.00 | 4 |
| rust / parity (2) — Ensure the parity oracle | 0.03/0.03 | 4 |
| rust / parity (2) — Install the parity binaries | 0.20/0.35 | 4 |
| rust / parity (2) — Install toolchain for fingerprinting | 0.15/0.17 | 4 |
| rust / parity (2) — Parity shard | 45.57/62.73 | 4 |
| rust / parity (2) — Post Cache the parity oracle | 0.00/0.00 | 4 |
| rust / parity (2) — Post Run actions/checkout@v4 | 0.00/0.02 | 4 |
| rust / parity (2) — Post Run actions/setup-python@v5 | 0.00/0.02 | 4 |
| rust / parity (2) — Record full parity shard selection | 0.00/0.00 | 4 |
| rust / parity (2) — Run actions/checkout@v4 | 0.39/0.52 | 4 |
| rust / parity (2) — Run actions/download-artifact@v4 | 0.08/0.10 | 4 |
| rust / parity (2) — Run actions/setup-python@v5 | 0.00/0.02 | 4 |
| rust / parity (2) — Run actions/upload-artifact@v4 | 0.03/0.03 | 4 |
| rust / parity (2) — Set up job | 0.05/0.05 | 4 |
| rust / parity-shim — Build the parity binaries | 0.61/0.68 | 4 |
| rust / parity-shim — Complete job | 0.00/0.02 | 4 |
| rust / parity-shim — Install the pinned toolchain | 0.15/0.17 | 4 |
| rust / parity-shim — Post Run actions/cache@v4 | 0.76/0.92 | 4 |
| rust / parity-shim — Post Run actions/checkout@v4 | 0.00/0.00 | 4 |
| rust / parity-shim — Post Run actions/setup-python@v5 | 0.00/0.00 | 4 |
| rust / parity-shim — Run actions/cache@v4 | 0.77/0.97 | 4 |
| rust / parity-shim — Run actions/checkout@v4 | 0.51/0.87 | 4 |
| rust / parity-shim — Run actions/setup-python@v5 | 0.00/0.00 | 4 |
| rust / parity-shim — Run actions/upload-artifact@v4 | 0.12/0.13 | 4 |
| rust / parity-shim — Set up job | 0.02/0.05 | 4 |
| rust / supply-chain — Complete job | 0.00/0.02 | 4 |
| rust / supply-chain — Install cargo-deny and cargo-audit | 0.00/0.00 | 4 |
| rust / supply-chain — Install the pinned toolchain | 0.16/0.18 | 4 |
| rust / supply-chain — Post Run actions/cache@v4 | 0.00/0.00 | 4 |
| rust / supply-chain — Post Run actions/checkout@v4 | 0.00/0.02 | 4 |
| rust / supply-chain — Put the tools directory on PATH | 0.00/0.00 | 4 |
| rust / supply-chain — Run actions/cache@v4 | 0.02/0.03 | 4 |
| rust / supply-chain — Run actions/checkout@v4 | 0.55/0.60 | 4 |
| rust / supply-chain — Set up job | 0.01/0.02 | 4 |
| rust / supply-chain — cargo audit | 0.04/0.05 | 4 |
| rust / supply-chain — cargo deny | 0.02/0.02 | 4 |
| rust / verdict — Cache the parity oracle | 0.02/0.02 | 4 |
| rust / verdict — Complete job | 0.00/0.00 | 4 |
| rust / verdict — Ensure the parity oracle | 0.02/0.02 | 4 |
| rust / verdict — Post Cache the parity oracle | 0.00/0.02 | 4 |
| rust / verdict — Post Run actions/checkout@v4 | 0.00/0.02 | 4 |
| rust / verdict — Post Run actions/setup-python@v5 | 0.00/0.02 | 4 |
| rust / verdict — Record verified bytecode comparison | 0.00/0.00 | 4 |
| rust / verdict — Record verified full parity coverage | 0.00/0.00 | 4 |
| rust / verdict — Require every job | 0.00/0.00 | 4 |
| rust / verdict — Run actions/checkout@v4 | 0.55/0.87 | 4 |
| rust / verdict — Run actions/download-artifact@v4 | 0.02/0.03 | 4 |
| rust / verdict — Run actions/setup-python@v5 | 0.00/0.02 | 4 |
| rust / verdict — Set up job | 0.02/0.03 | 4 |
| rust / verdict — Verify parity coverage and proof | 0.52/5.92 | 4 |
| tests / changes — Complete job | 0.00/0.02 | 4 |
| tests / changes — Decide whether the release source or its CI changed | 0.00/0.02 | 4 |
| tests / changes — Post Run actions/checkout@v4 | 0.01/0.02 | 4 |
| tests / changes — Post Run actions/setup-python@v5 | 0.00/0.02 | 4 |
| tests / changes — Run actions/checkout@v4 | 0.52/0.62 | 4 |
| tests / changes — Run actions/setup-python@v5 | 0.00/0.00 | 4 |
| tests / changes — Set up job | 0.02/0.02 | 4 |
| tests / checks — Bootstrap and verify a scratch repository | 0.00/0.02 | 4 |
| tests / checks — Build the package | 0.05/0.07 | 4 |
| tests / checks — Complete job | 0.00/0.02 | 4 |
| tests / checks — Install the pinned Workflow Manager | 0.02/0.02 | 4 |
| tests / checks — Install the pinned deflate runtime | 0.03/0.05 | 4 |
| tests / checks — Manager block is valid and measured | 0.05/0.05 | 4 |
| tests / checks — Manager release list is current | 0.00/0.02 | 4 |
| tests / checks — Pending release source is frozen | 0.01/0.02 | 4 |
| tests / checks — Post Run actions/checkout@v4 | 0.02/0.02 | 4 |
| tests / checks — Post Run actions/setup-python@v5 | 0.00/0.00 | 4 |
| tests / checks — Published assets are unchanged | 0.03/0.05 | 4 |
| tests / checks — Published release source is unchanged | 0.00/0.00 | 4 |
| tests / checks — Run actions/checkout@v4 | 0.56/0.85 | 4 |
| tests / checks — Run actions/setup-python@v5 | 0.00/0.00 | 4 |
| tests / checks — Run actions/upload-artifact@v4 | 0.03/0.03 | 4 |
| tests / checks — Save the release list | 0.02/0.02 | 4 |
| tests / checks — Set up job | 0.01/0.02 | 4 |
| tests / checks — Verify the package with the Workflow Manager | 0.01/0.02 | 4 |
| tests / checks — check_docs.py | 0.03/0.03 | 4 |
| tests / checks — release_test.py | 2.51/2.58 | 4 |
| tests / checks — workflow-manager verify . | 0.02/0.03 | 4 |
| tests / docs-tests / Python tests — Complete job | 0.00/0.00 | 4 |
| tests / docs-tests / Python tests — Install local package | 0.00/0.00 | 4 |
| tests / docs-tests / Python tests — Install test dependencies | 0.00/0.00 | 4 |
| tests / docs-tests / Python tests — Post Run actions/checkout@v6 | 0.01/0.02 | 4 |
| tests / docs-tests / Python tests — Post Run actions/setup-python@v7 | 0.00/0.00 | 4 |
| tests / docs-tests / Python tests — Run Python tests | 0.06/0.08 | 4 |
| tests / docs-tests / Python tests — Run actions/checkout@v6 | 0.52/0.53 | 4 |
| tests / docs-tests / Python tests — Run actions/setup-python@v7 | 0.00/0.02 | 4 |
| tests / docs-tests / Python tests — Set up job | 0.02/0.02 | 4 |
| tests / release-source-conformance — Complete job | 0.00/0.00 | 4 |
| tests / release-source-conformance — Post Run actions/checkout@v4 | 0.00/0.02 | 4 |
| tests / release-source-conformance — Post Run actions/setup-python@v5 | 0.00/0.02 | 4 |
| tests / release-source-conformance — Run actions/checkout@v4 | 0.61/0.77 | 4 |
| tests / release-source-conformance — Run actions/setup-python@v5 | 0.00/0.00 | 4 |
| tests / release-source-conformance — Run actions/upload-artifact@v4 | 0.02/0.03 | 4 |
| tests / release-source-conformance — Run the source conformance suites | 14.68/19.30 | 4 |
| tests / release-source-conformance — Set up job | 0.02/0.02 | 4 |
| tests / release-source-conformance — Stage the conformance fixture | 0.02/0.03 | 4 |
| tests / update-fixture — Complete job | 0.00/0.00 | 4 |
| tests / update-fixture — Install the pinned Workflow Manager | 0.01/0.02 | 4 |
| tests / update-fixture — Install the pinned deflate runtime | 0.03/0.05 | 4 |
| tests / update-fixture — Post Run actions/checkout@v4 | 0.00/0.02 | 4 |
| tests / update-fixture — Post Run actions/setup-python@v5 | 0.00/0.00 | 4 |
| tests / update-fixture — Run actions/checkout@v4 | 0.68/0.92 | 4 |
| tests / update-fixture — Run actions/setup-python@v5 | 0.00/0.02 | 4 |
| tests / update-fixture — Run actions/upload-artifact@v4 | 0.03/0.03 | 4 |
| tests / update-fixture — Run the frozen suites over the updated repository | 15.88/19.88 | 4 |
| tests / update-fixture — Save the release list | 0.02/0.02 | 4 |
| tests / update-fixture — Set up job | 0.02/0.02 | 4 |
| tests / update-fixture — Update the previous release to HEAD | 0.05/0.05 | 4 |
| tests / update-fixture — workflow-manager verify the updated repository | 0.00/0.00 | 4 |
| tests / verdict — Complete job | 0.00/0.00 | 4 |
| tests / verdict — Require every job | 0.00/0.00 | 4 |
| tests / verdict — Set up job | 0.00/0.00 | 4 |

Longest individual job duration is not workflow wall time. Across these four main snapshots, the longest job is a parity shard; the end-to-end measure is summarized below.
### Workflow conformance — PR: 14 snapshots; median/max minutes

| Job or step | Median / max | n |
|---|---:|---:|
| Job: workflow-conformance | 15.46/46.38 | 14 |
| workflow-conformance — Complete job | 0.00/0.00 | 14 |
| workflow-conformance — Post Run actions/checkout@v4 | 0.02/0.02 | 14 |
| workflow-conformance — Post Run actions/setup-python@v5 | 0.00/0.02 | 14 |
| workflow-conformance — Run actions/checkout@v4 | 0.12/0.52 | 14 |
| workflow-conformance — Run actions/setup-python@v5 | 0.00/0.02 | 14 |
| workflow-conformance — Run the conformance suites | 15.27/24.23 | 14 |
| workflow-conformance — Set up job | 0.02/0.05 | 14 |

Longest individual job / step durations above are 15.46 / 15.27 min median and 46.38 / 24.23 max; end-to-end CI workflow wall time is reported separately below.
### Workflow conformance — main: 4 snapshots; median/max minutes

| Job or step | Median / max | n |
|---|---:|---:|
| Job: workflow-conformance | 17.28/52.67 | 4 |
| workflow-conformance — Complete job | 0.00/0.00 | 4 |
| workflow-conformance — Post Run actions/checkout@v4 | 0.02/0.02 | 4 |
| workflow-conformance — Post Run actions/setup-python@v5 | 0.00/0.00 | 4 |
| workflow-conformance — Run actions/checkout@v4 | 0.12/0.87 | 4 |
| workflow-conformance — Run actions/setup-python@v5 | 0.00/0.02 | 4 |
| workflow-conformance — Run the conformance suites | 17.08/26.17 | 4 |
| workflow-conformance — Set up job | 0.00/0.02 | 4 |

Longest individual job / step durations above are 17.28 / 17.08 min median and 52.67 / 26.17 max; end-to-end CI workflow wall time is reported separately below.

## Findings

### End-to-end wall time and dependency path

Definitions: **job duration** is `completedAt - startedAt` for one job; **step duration** is `completedAt - startedAt` for one recorded step; **workflow end-to-end wall time** is the last recorded executed job's `completedAt` minus run `createdAt`. The latter includes queueing and gaps between jobs, and is the relevant CI elapsed-time measure. “Longest job” is not a dependency-path duration: jobs run concurrently, and the snapshots do not expose queue-start timestamps separately.

| CI snapshots | Runs | Median end-to-end | Maximum | Successful runs only: median / max |
|---|---:|---:|---:|---:|
| PR | 12 | 71.75 min | 103.03 min | 73.55 / 103.03 min (9 runs) |
| main push | 4 | 63.24 min | 93.67 min | 63.24 / 93.67 min (4 runs) |

PR figures include failed and cancelled outcomes where a last completed job is recorded: parity failed in runs 49187905856 and 49187916823, and both parity jobs were cancelled in 49178256297. The other nine PR runs succeeded; successful-only figures are separated to avoid hiding failures/cancellation. Some conditionally skipped jobs have no timestamps and are not imputed. The post-cutover **20-minute target is workflow end-to-end wall time**, not the longest isolated job. Conformance is a separate workflow and overlaps CI; overall elapsed time for both workflows is bounded by the slower end-to-end workflow, not their sum.

The usual dependency path for Rust changes is CI `changes` → `rust / changes` → `rust / parity-shim` → parity shards (in parallel, with the last shard to finish controlling readiness) → `rust / verdict` → `aggregate`. `rust / checks` starts after `rust / changes` and runs alongside shim/parity; `rust / supply-chain` follows checks. For mixed Python/Rust changes, Python test jobs also feed `aggregate`. The provided snapshots show queueing and post-step gaps but cannot reconstruct a unique critical-path duration from job durations alone. Runs where parity failed, was cancelled, or never reached verdict still contribute only their recorded completion times to the all-run wall summary; skipped jobs are not treated as zero-duration successful work.

### Conformance tail

The conformance step (`Run the conformance suites`) has median 15.27 min / maximum 24.23 on 14 PR snapshots; the job has median 15.46 / maximum 46.38. The step’s elapsed time includes suite worker execution plus time spent orchestrating workers. It does **not** include copying before each worker timer starts, and runner temp deletion is performed by the runner after the final workflow step. For run 49114115843, 21.58 min elapsed between the last recorded step completion and job completion; for main run 49120749343 that gap is 25.60 min. These unassigned gaps have no phase attribution in the supplied snapshot, so they cannot be called deletion time.

The current script schedules **12 units**: four acceptance shards plus eight other suites (the one acceptance suite is replaced by four units). Each unit copies a sparse checkout with `cp -a` before its per-unit `start=$SECONDS` timer, and runs with a separate HOME and TMPDIR. The top-level suites step and copied units therefore have different timing boundaries. The workflow YAML comment that deletion takes minutes describes a checkout containing the excluded parity tree; the current sparse checkout excludes `rust/parity/cases/`, so that comment does not establish deletion cost for these runs. Historical suite durations in the YAML (whole acceptance suite ~1,730 s when unsharded; protocol 645 s; state 486 s; acceptance shards ~405–463.5 s; gate policy 335 s; fingerprint generalization 218 s) provide workload context, not a phase breakdown of current observed wall time.

For attribution, inspect the existing shell `start <unit> running <n>` / `done <unit> exit <status> in <seconds>` markers and runner cleanup logs. Add explicit timestamps around checkout copy start/end, suite command start/end (the current timer starts after copy), and cleanup start/end, plus worker queue wait/start if explaining the critical tail. These logs are not present in the supplied JSON and GitHub log access is prohibited for this slice. **Copy and deletion savings remain unmeasured**; no 5–10 minute saving is supported by current evidence.

### Parity sharding and cost

`parity.py select_shard` uses LPT: sort descending by `shard-costs.json` ms (median cost fallback for unknown ids), then assign each case to the currently lightest bin, deterministic ties. Costs are per-case historical estimates. `parity_ci.py` selects owned cases, computes live set (unstamped/digest/fingerprint/touched/forced/audit), runs `both` for selected and `check` for every owned case, and reports elapsed per command; therefore actual shard runtime depends on selection and runner conditions, not just cost sums.

Observed CI parity **job** duration on PR (12 snapshots): shard 1 median 54.35 / max 74.50 min; shard 2 median 60.18 / max 96.15 min. The `Parity shard` **step** itself is shorter: median 53.08 / 58.84 min. Main job durations are 49.21 / 80.10 and 46.64 / 64.00 min (median / max); the corresponding step durations are 48.08 / 78.88 and 45.57 / 62.73 min. These are job and step values respectively, not interchangeable. Across the 11 non-cancelled paired PR observations, the median absolute within-run job-duration gap is 17.57 min and median sum of the two job durations is 113.20 min. The older 5.83-minute difference between independent shard medians is not a typical within-run imbalance. Exact `both` versus `check` contributions require the shard step log’s `parity.py both/check: ... s` lines.

The current inventory is 42,333 case IDs, including 2,078 that have no explicit cost and use the harness median fallback. Replaying LPT across the complete current inventory gives estimated loads of about **226.85 weighted case-minutes per shard for two shards** and **151.23 for three shards**. These are weighted summed per-case estimates, not wall time: the harness invokes cases with `--jobs "$(nproc)"`, and estimates do not encode concurrency, setup, selection, or runner variation.

A third shard is not currently a credible 20-minute route. Using the paired observed total (113.20 summed job-minutes) as a rough workload proxy yields about 37.7 minutes of parity work on three equal parallel shards. Current shard job-minus-step overhead is about 1.3 minutes per job by the PR medians, so a simple third-shard projection is roughly 39 minutes wall before queue effects; 40–50 minutes is a planning range under observed skew and runner variation, not a measured forecast. Summed runner time stays near the current two-shard total only if work is partitioned without duplication and concurrency stays comparable: about 113.20 job-minutes observed plus roughly 1.3 minutes for the extra shard’s repeated job overhead, or ~114.5 runner-minutes before any additional contention. Each job repeats checkout, setup, oracle verification, artifact transfer and fingerprint work. The repository’s current mixed Python/Rust CI graph permits at most eight concurrent jobs. The third matrix leg raises the widest fan-out from eight to nine, which `tools/release/release_test.py` rejects. A third shard therefore requires a graph/owner decision to fit under the eight-runner cap (for example, serialize a leg behind an existing prerequisite, accepting that prerequisite on the critical path), and would still require substantial workload reduction to meet 20 minutes.

### Proposals and budget

There is no evidence-based 20-minute forecast with the current full parity workload. A concrete investigation sequence is:

1. **Measure conformance phases** in `.github/workflows/workflow-conformance.yml`: log copy, queue wait, test execution and runner cleanup boundaries while preserving all 12 units and isolated HOME/TMPDIR. The current median suite step is 15.27 min; no copy or deletion saving is budgeted until measured. Decide whether the runner cleanup gap can be instrumented or whether cleanup must be moved into a timed step.
2. **Measure parity composition** in `.github/workflows/rust.yml` and `rust/parity/parity_ci.py`: retain full `check` coverage, emit per-shard `both`/`check`, setup, and queue timings, and collect per-case timings for a representative set of runs. The current paired total is 113.20 job-minutes median, and three shards imply roughly 37.7 minutes idealized parity wall before repeated setup. Reweighting the cost file can improve balance but cannot remove the workload.
3. **Decide runner graph capacity** before adding a matrix leg. A third leg violates the current eight-job maximum under mixed Python/Rust changes. A serialization dependency would need an owner-approved graph change and must be charged to the serial path; it does not itself reduce case work.
4. **Reduce proven parity workload or redesign incremental proof** while keeping exact case coverage, then measure the resulting graph end to end. For a 20-minute workflow budget, the serial prerequisite (CI changes + rust changes + shim, approximately 3.5 min by current medians), parity, verdict/aggregate, and queueing must all fit inside 20 minutes. Even reserving only ~3.5 min for prerequisites and ~1.5 min for verdict/aggregate leaves at most ~15 min for parity and queueing. Current parity alone is far above that. Post-cutover conformance must also fit within the same overall wall budget when the two workflows run concurrently; its measured job median is 15.46 min before an unassigned long tail in some runs. A credible forecast requires phase timings and an owner decision on whether full parity remains in the 20-minute PR target.

Interim proposal, distinct from the 20-minute target: report the corrected observed PR end-to-end figures (71.75 min median / 103.03 max across all 12; 73.55 / 103.03 among nine successful runs) and main figures (63.24 / 93.67 across four). Treat these as sample summaries, not an SLO or p95 estimate. If an interim planning guardrail is needed, use 75-minute median and 105-minute observed-maximum planning marks, then revisit after phase instrumentation; the small snapshots do not support a statistical p95.

Open decisions: whether full parity is included in the 20-minute target; whether the owner will authorize a graph change to fit a third shard under the eight-job cap; and who owns adding and collecting the phase instrumentation. No code change is proposed by this analysis-only slice.
