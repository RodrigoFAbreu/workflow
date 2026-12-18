# R2d — Parity CI workload and options

The five measured PRs averaged **100.91 minutes** from first job start to last job completion. All five selected the entire 42.9–43.1k-case corpus for live `both`, and all five ran full `check`. The two `both` phases together used **157.03 runner-minutes per PR**, versus **10.87** for `check`. The four measured main pushes averaged **89.63 minutes** of wall time and also selected the full corpus. Moving full live parity to a required merge-queue gate and keeping full `check` on PRs gives the clearest route to a 20-minute PR result. Holding the other measured times fixed, it puts four of the five PRs at **13.8–14.7 minutes**. The fifth models at **29.9 minutes**, including a 15.2-minute gap before the parity build started. This option needs an owner decision about when the live proof is required.

## 1. Where the time goes

The nine saved runs contain `jobs.json` and two shard reports and timing streams each. I matched case IDs and elapsed times between the JSON reports and JSONL, using the ordinary `both` and `check` records. Worker minutes sum case durations, which overlap. Runner-minutes sum shard phase or job durations as labeled. Wall is the R2c first-start-to-last-finish measure. The snapshots lack workflow creation time, so wall excludes any wait before the first job. R2a's 20-minute target is end-to-end, including that wait. [R2a, end-to-end timing and proposal 4](R2_CI_TIMING_ANALYSIS.md) · [R2c, phase timings and run totals](ci-timing-r2c.md)

Across nine runs, `both` took **41.40–99.94 minutes per shard**, `check` **3.04–7.00 minutes**, and measured shard `setup_oracle` **0.19–0.37 minutes**. The latter includes discovery, verification and source setup. Checkout, oracle cache restore and the standalone ensure run are outside that timer. The `both` case time averaged **627.76 worker-minutes per PR**, about **4.0×** the summed `both` phase time, and `check` averaged **43.16 worker-minutes**. The difference, **584.61 worker-minutes**, measures the net extra work of live two-sided execution over recorded-output checking. It includes Python, an additional fixture/side in ordinary cases, and different comparisons. The live Rust execution is already part of both measurements. Sources at `rust/parity/parity_ci.py:60–75,135–174,324–343`, `rust/parity/parity.py:1400–1450,1555–1586` and `.github/workflows/rust.yml:275–321`.

### Case mix

The table uses the **42,948** cases in PR 440, the same inventory as the R2d base. For each case I took its median `both` duration over the nine runs in which it was observed, then summed those medians and took the median per prefix or kind. Thus **573.61 worker-minutes** is a case-cost profile. The actual corpus in PR 440 used **657.79 worker-minutes** for `both`. The last three slice rows are outside the base inventory and use the same calculation on observations from the other PRs. Prefixes use the text through the first hyphen. The data contain `g1-` and `rt1-`, with no literal `g2-`, `rt-` or `bk-` IDs.

| Prefix | Cases | Worker min | Median s/case |
|---|---:|---:|---:|
| `protocol-` | 5886 | 83.45 | 0.838 |
| `ps-` | 7189 | 69.87 | 0.444 |
| `fp-` | 2595 | 28.41 | 0.772 |
| `ps5q-` | 2090 | 27.53 | 0.812 |
| `fg-` | 1710 | 26.29 | 0.918 |
| `ps5o-` | 1641 | 21.76 | 0.810 |
| `p5b1-` | 1473 | 19.92 | 0.822 |
| `a2b2-` | 149 | 19.33 | 2.524 |
| `ps5p-` | 1314 | 18.85 | 0.822 |
| `ps5n-` | 1403 | 18.37 | 0.808 |
| `git5a-` | 1086 | 16.10 | 0.876 |
| `ps5i-` | 1212 | 13.53 | 0.703 |
| `gp2-` | 858 | 12.90 | 0.894 |
| `git5c-` | 834 | 12.48 | 0.884 |
| `git5e-` | 784 | 12.22 | 0.912 |
| `p5d-` | 778 | 11.65 | 0.898 |
| `git5b-` | 766 | 11.29 | 0.874 |
| `git5f-` | 647 | 10.54 | 0.971 |
| `ps5m-` | 791 | 10.38 | 0.805 |
| `fg2-` | 570 | 10.03 | 1.058 |
| `git5g3-` | 571 | 9.54 | 1.001 |
| `ps5j-` | 767 | 9.52 | 0.787 |
| `fg1-` | 482 | 8.95 | 1.069 |
| `p5b2-` | 545 | 8.12 | 0.890 |
| `ps5l-` | 597 | 7.84 | 0.808 |
| `gp3-` | 366 | 6.43 | 1.071 |
| `git-` | 550 | 6.36 | 0.516 |
| `git5d-` | 416 | 6.30 | 0.883 |
| `ps5k-` | 458 | 6.14 | 0.808 |
| `forge-` | 440 | 6.01 | 0.810 |
| `git5g2-` | 347 | 5.41 | 0.902 |
| `git5h-` | 396 | 5.36 | 0.804 |
| `bk1-` | 339 | 5.22 | 0.921 |
| `git5g-` | 306 | 5.05 | 0.972 |
| `psr1-` | 235 | 4.17 | 1.083 |
| `a2bii-` | 150 | 2.74 | 1.000 |
| `bk2-` | 332 | 2.22 | 0.205 |
| `a2a-` | 114 | 2.17 | 1.042 |
| `gp-` | 750 | 2.07 | 0.106 |
| `a2b-` | 141 | 2.04 | 0.827 |
| `sio-` | 214 | 1.61 | 0.436 |
| `fg3-` | 278 | 1.58 | 0.361 |
| `pyast-` | 77 | 0.99 | 0.814 |
| `g1-` | 134 | 0.96 | 0.324 |
| `state-` | 69 | 0.79 | 0.651 |
| `refactor-` | 50 | 0.76 | 0.919 |
| `wcli-` | 47 | 0.34 | 0.487 |
| `backlog-` | 1 | 0.00 | 0.110 |
| `a2c-` (other PRs) | 155 | 1.93 | 0.710 |
| `a2d-` (other PRs) | 189 | 2.69 | 0.806 |
| `rt1-` (other PRs) | 181 | 3.37 | 1.149 |

| Kind and fixture | Cases | Worker min | Median s/case |
|---|---:|---:|---:|
| Function, without Git repo fixture | 25,786 | 295.66 | 0.742 |
| Function, with Git repo fixture | 14,629 | 234.65 | 0.926 |
| CLI, without Git repo fixture | 884 | 6.62 | 0.490 |
| CLI, with Git repo fixture | 1,649 | 36.68 | 0.726 |
| **Total** | **42,948** | **573.61** | |

Function cases account for **40,415 cases and 92.4%** of typical `both` worker time. The 554 cases that invoke a Python reference step account for **26.28 worker-minutes (4.6%)**. Among them, 40 `a2b2-am-` cases (R2c lists 45 `a2b2-am-` cases as uncosted; both counts are correct because they describe different sets) account for **15.23 worker-minutes (2.7%)**, with a median of **22.50 seconds** in `both`. R2c's roughly 40-second leaders sum `both` and `check` for the same case before taking the median. Eliminating the entire amendment group would save only about **2 elapsed minutes** at the observed throughput and balanced across two shards, before accounting for coverage loss.

### Local attribution

I built the two debug binaries offline with the cached dependencies and verified the cached Workflow 2.29.22 oracle against its release pin. The local sample ran `python3 rust/parity/parity.py both --require-rust --cases-from FILE --jobs 1 --report FILE rust/parity/cases` with CPython 3.14.10, bytecode off, and the requested scratch `TMPDIR`. The successful invocation took **38.5 seconds end to end**, **20.9 seconds summed per case**, with **12 PASS**. A separate profiled replay also passed all 12 and took **50.4 seconds**. The local user scope bus was unavailable, so the single-worker samples ran without the 5 GB systemd scope. Initial passes identified a missing function shim and a Rust-side amendment helper whose isolated home did not expose the oracle cache. I built the shim and used a scratch interpreter launcher that supplies the verified frozen scripts path to subprocesses in both sides. The launcher, probe and builds stayed in scratch. Total local sample time, including the diagnostic runs, was well under 20 minutes.

| Case | CI typical both, s | Local both, s | Local profiled outside side commands, ms |
|---|---:|---:|---:|
| `a2a-bundle-ic-human-gate` | 1.125 | 0.473 | 297 |
| `a2a-bundle-ic-plan` | 0.822 | 0.373 | 139 |
| `a2a-item-state-null` | 1.097 | 0.328 | 202 |
| `a2b2-am-approve` | 24.321 | 8.576 | 184 |
| `a2b2-am-to-satisfy` | 28.052 | 9.357 | 148 |
| `a2b2-ap-index-dirty` | 1.465 | 0.556 | 171 |
| `bk2-cli-status-missing` | 0.203 | 0.081 | 30 |
| `forge-parse-empty-list` | 0.727 | 0.284 | 2 |
| `gp-loosened-fields-b-missing-leaf` | 0.105 | 0.053 | 2 |
| `protocol-p5e-decide-pair-local-22-default-policy` | 0.904 | 0.381 | 110 |
| `ps-validate-approval-record-policy-digest-int` | 0.419 | 0.184 | 2 |
| `ps5q-publish-near-phase-v22-amending-plan-extended` | 0.832 | 0.256 | 2 |

- **Fixture, Git and isolation.** Each side gets a fresh temporary home and cwd, with its own Git configuration, input tree, pre/post snapshots, chmod handling and teardown. `repo` fixtures also run Git commands to build history, refs and dirty state. This is the harness isolation timed here. For the sampled repo cases, the work outside the two side commands was **29–297 ms** total per case, including comparison. Git fixture construction accounted for **20–240 ms**, and explicit input copying was **1.4 ms** in the sample that used it. The four sampled non-repo function cases spent **2–4 ms** outside their commands. Sources at `rust/parity/parity.py:305–366,653–676,721–737,836–910,1439–1450`.
- **Interpreter and oracle.** A fresh no-op interpreter took **9.4 ms** median, and hashing the already-extracted pinned scripts tree took **3.4 ms** median on this host. A function case gets the path from the harness, whose verification is memoized. Four no-repo function probes ran a fresh child with imports and target resolution only. Median times were **41, 229, 145 and 226 ms**, versus **38, 234, 140 and 218 ms** for the corresponding complete Python commands. The differences are within the noise of these short probes. Startup and imports explain nearly all sampled Python-side time for those functions. The Python step child verifies the handed scripts tree again, once per process. No extraction was timed per case. Sources at `rust/parity/parity.py:127–151,870–881`, `rust/parity/adapters/py_call.py:45–75`, `rust/parity/tools/steps/step.py:18–31` and `rust/parity/oracle.py:153–167,223–255`.
- **The workflow step.** For the four sampled ordinary reference steps, the two commands occupied about **49–71%** of profiled time, including interpreter/import/verification and shell wrappers. For `a2b2-am-approve` and `a2b2-am-to-satisfy`, the outer harness accounted for about **0.18 s (2%)** and **0.15 s (2%)**. The final Python and Rust commands together took **1.11 s (13%)** and **0.56 s (6%)**. The rest, about **7.0 s (84%)** and **8.6 s (92%)**, was inside the case shell around those final commands. The shells run nine or eleven timed step invocations per side, counting the final step, with amendment request, plan publication, bundle preparation and review work before the final command. Those preparatory steps build state that the case relies on.

The CI artifacts do not contain a per-case phase split. The local timings identify three different costs: small universal harness work, repeated Python startup and imports on tens of thousands of function cases, and multi-command scenario preparation for slow step cases. As a sensitivity estimate for the full workload, saving **50–150 ms** per function case would remove **34–101 worker-minutes**, about **6–18%** of the case-cost profile or **4–13 elapsed minutes** with two balanced shards at the measured throughput. This estimate assumes the saving applies across the function corpus. The small local sample does not establish that it does.

## 2. What PR selection actually did

| PR (run) | Full check | Selected both | Diff selector `touched` | `unstamped` | Both worker min from touched |
|---|---:|---:|---:|---:|---:|
| 425 (50140537871) | 43,084 | 43,084 | 33,165 (77.0%) | 9,919 | 681.32 of 778.08 (87.6%) |
| 436 (50141540247) | 43,058 | 43,058 | 664 (1.5%) | 42,394 | 10.94 of 503.93 (2.2%) |
| 438 (50141906465) | 42,903 | 42,903 | 0 | 42,903 | 0.00 of 729.61 |
| 440 (50143484125) | 42,948 | 42,948 | 65 (0.15%) | 42,883 | 17.13 of 657.79 (2.6%) |
| 439 (50144131902) | 43,092 | 43,092 | 43,092 (100%) | 0 | 469.40 of 469.40 |
| **Total case executions** | **215,085** | **215,085** | **76,986 (35.8%)** | **138,099** | |

Counts are scheduled case rows. Each PR reported two allowed SKIPs in `both` for cases without a Rust command. The rest had a PASS or registered DIVERGED result. `touched` measures what the current diff selector regards as potentially affected on the Python/fixture/recording side. PR 436's 664 are A2a/A2b/A2bii/A2b2/A2c step cases. PR 440's 65 are all A2b2; they match the case directories changed by locally available squash commit `bb5eb1030b`. PR 425's reason list spans many wrapper/function prefixes and PR 439's covers the full set. The five PR merge commit objects are absent locally, so the reports provide the selected IDs and reason counts, while the exact changed path that triggered each broad selection remains unverified. A change to shared Rust code can affect more cases than the `touched` count. These artifacts cannot identify that set independently. Full `check` tests Rust against the committed outputs on all supported cases.

The selection path is as follows.

1. The workflow checks out the merge ref with depth two and runs `parity_ci.py shard` on two LPT shards. For PRs and pushes, the live selector diffs `HEAD^1` against `HEAD`. On a diff failure it selects every case. The path rules select changed case directories, relevant defect/stamp entries, affected adapters with conservative import rules and all Python reference-step cases when the shared reference-step tools change. Changes to the oracle pin, the parity workflow, shared fixtures or other global harness inputs can select the entire corpus. Ordinary Rust source and the checkout's installed `scripts/` are outside the live diff selector by themselves. CI uses the pinned Python release. Sources at `.github/workflows/rust.yml:267–321`, `rust/parity/parity_ci.py:96–110`, `rust/parity/parity.py:1692–1704,2177–2238,2273–2415` and `rust/parity/README.md:219–266,684–709`.
2. The shard adds cases with missing stamps, changed whole-case tree digests or incompatible fingerprints to the live set. The fingerprint includes the runner image, Python, Git, environment details and hashes of the oracle and shared parity inputs, including the shard cost table. Missing or invalid manifests fall back to an empty manifest. Full-mode and audit fallbacks take precedence, then `touched` takes precedence over `unstamped`. There were no fingerprint, digest, audit or forced-full reasons in the PR reports. The checked-out R2d manifest is empty, with no source or fingerprints. Each observed case was either touched or unstamped, so even a PR selecting zero cases by diff ran the full `both` suite. A narrower path filter alone leaves those unstamped cases in the queue. Sources at `rust/parity/recording-env.json`, `rust/parity/recordings.py:100–153`, `rust/parity/parity_ci.py:113–118,135–168` and `rust/parity/fingerprint.py:23–45`.
3. Every shard checks its entire assigned slice. Verdict validates report provenance, checks fingerprints and the oracle digest, and recomputes exact live and check coverage with the same diff and manifest. An ordinary main push also uses incremental selection today. All four saved pushes happened to run the full corpus. Schedules, force-full dispatch and bytecode proof dispatch explicitly run full `both`. Sources at `rust/parity/parity_ci.py:89–110,188–224,228–270,335–347` and `rust/parity/README.md:114–149`.

## 3. Costed options

The estimates below use the five PR snapshots. The check-only replay subtracts each shard's measured `both` phase from its finish time, takes the later of the two adjusted shard finishes and the other prerequisite finishes, then adds the original verdict/aggregate tail. For the touched-only replay, each shard keeps the fraction of `both` elapsed time represented by its touched worker minutes. This holds throughput and startup/gap times fixed and does not simulate contention, empty pools, report-size changes or added dependencies. The three-shard replay balances the sum of `both` and `check` phase times across three jobs and keeps the larger of the two observed non-case shard path times. Four PRs had their first `both` phase start about **6.4–7.4 minutes** after first job start and retained **5.3–6.2 minutes** of live budget on the limiting shard at a 20-minute wall target. The fifth had no live budget.

| PR | Observed wall, min | Check only, min | Check + touched, min | Full, 3 ideal shards, min |
|---|---:|---:|---:|---:|
| 425 | 129.78 | 29.85 | 117.39 | 92.39 |
| 436 | 86.08 | 14.21 | 15.79 | 53.94 |
| 438 | 105.83 | 14.66 | 14.66 | 73.38 |
| 440 | 106.60 | 14.73 | 17.09 | 66.96 |
| 439 | 76.23 | 13.81 | 76.23 | 51.42 |
| **Mean** | **100.91** | **17.45** | **48.23** | **67.62** |

Effort ranges below are planning estimates in engineer-days and include verification work.

**(a) Select only affected slices on PRs; run full `both` on main.** The current touched-only proxy gives **14.7–17.1 minutes** on three narrow PRs and **76–117 minutes** on two broad PRs. A real Rust/Python dependency map would produce a different set. Shared crates, shims and modules need transitive fan-out, and oracle, harness, ambiguous inputs and environment changes need defined fallbacks. At the observed rates, the limiting shards on the four lower-overhead runs could afford roughly **6–10%** of their live phase work. Dense slices and unbalanced selections can exhaust that budget with few cases. Estimate **5–10 days** for dependency mapping, coverage/verdict changes and historical replay, plus time to maintain the map. **Owner decision required** if affected-slice selection replaces the current missing-stamp/environment fallbacks, because the PR then stops providing fresh comparisons for those omitted cases. A map that retains those fallbacks needs valid stamps to realize the savings. Making every main push full would also change current push policy.

**(b) Cut repeated setup while retaining exact case coverage.**

- **Git fixture templates.** There are **16,278** cases with a Git fixture and **5,015** distinct serialized Git specs. One spec appears in **1,365** cases. Reuse an immutable template per compatible fixture, then materialise private mutable state with equivalent objects, refs, index, config, hooks, file modes and overlays. Saving **25–100 ms per repo case** across both sides gives roughly **1–3.5 minutes** per PR in `both` at measured throughput. Reusing the templates in `check` could save more. Estimate **3–6 days** including equivalence and mutation-isolation tests. **No proof-policy decision** if each side still has fresh equivalent state.
- **Reuse the verified oracle.** Extraction is already cached and the parent verifies once per process. The avoidable repetitions are in Python step children, including children launched inside amendment shell preparation. Even **3.4 ms × 554** simple one-verification cases is only **1.9 worker-seconds**. Extra step invocations add some cost, but direct verification alone is a **seconds-scale** PR saving at these rates. Estimate **1–3 days** to bind the verified pin to a read-only tree visible to all children and prove equivalent integrity checking. **No proof-policy decision** for equivalent integrity and isolation. Trusting a mutable tree after a single check changes the guarantee and needs one.
- **Persistent interpreter for function cases.** The **4–13 minute** sensitivity above is the plausible scale for avoiding some repeated process/import work. Estimate **1–3 weeks** to test a viable implementation, verify order independence, and preserve cwd, environment, streams, timeout and exception behavior with process- or interpreter-level isolation. This only preserves the current proof if it also catches fresh-import failures and state leakage that fresh processes catch today. **Owner decision required** if the implementation weakens cold-start or per-case isolation checks. Checked-hash bytecode is a smaller experiment that preserves new process starts. The repo already has an equality proof for dispatches, but these nine runs have no bytecode timing stream. Estimate **1–2 days** to run and assess a representative proof; duration savings are unmeasured.

**(c) More shards.** The current two-shard graph reaches eight concurrent jobs on mixed Python/Rust changes. A third leg as a peer would reach nine. Even perfectly balancing three shards gives **51–92 minutes PR wall** in this replay, about **33 minutes faster on average**, before any delay from fitting it into the graph. The mean paired phase work is **167.90 runner-minutes**, or **55.97 minutes** on three ideal equal shards, before setup. Summed case work stays similar; the extra job adds repeated checkout, oracle verification, binary download, setup and reporting. The two measured parity jobs average **174.89 job-minutes** in total, about **3.5 minutes of non-phase work per leg**, as a rough charge for a third. Rebalancing within two shards gives an ideal mean of **95.6 minutes** at this workload. Estimate **1–3 days** for a third-shard graph design and validation, with exact proof coverage preserved. **Owner graph decision required** to fit an additional leg under the cap, for example by adding a dependency elsewhere and charging its delay to the critical path. Sources at `tools/release/release_test.py:2608–2612,3116–3162` and [R2a's shard estimate](R2_CI_TIMING_ANALYSIS.md).

**(d) Full `check` plus own-directory live `both` on PRs; full `both` on main or the merge queue.** The PR runs live `both` for each case whose own case directory has any changed path in the diff, including inputs, `expected*`, `case.json` and anything else under `rust/parity/cases/<case-dir>/`. Discover case directories recursively, as the harness does. This differs from today's `touched` selector: changes to adapters, shared step tools or global inputs can select the whole corpus. Reusing `touched` would put the broad PRs at roughly **76–117 minutes** (425 at 77% touched and 439 at 100%), breaking roughly 15-minute feedback.

| PR | Own-directory cases | `both` worker min | Modeled PR wall, min |
|---|---:|---:|---:|
| 425 | 181 | 3.37 | 30.29 |
| 436 | 155 | 1.93 | 14.49 |
| 438 | 0 | 0.00 | 14.66 |
| 439 | at least 95 | at least 1.34 | at least 13.99 |
| 440 | 65 | 17.13 | 17.09 |

The replay uses the check-only wall plus the selected live work on each shard, scaled by that shard's measured `both` throughput, with the same limiting-shard and prerequisite model above. Changed paths come from current PR heads and can include commits after the sampled runs; case counts and timings are restricted to cases in those runs. PR 439's API file list is capped at 3,000, so its values are lower bounds. PR 436 has **155** own-directory cases in that file list, versus **664** cases selected by the broader `touched` selector in the run.

A PR still tests every supported Rust case against committed recordings under the parity normalizers and checks exact case coverage. Registered divergence cases still execute live Python against `expected/` and Rust against `expected-rust/`. In these PRs that is **568–582 divergence cases**. The PR loses the fresh Python-versus-Rust cross-check for remaining ordinary ported cases outside changed case directories, including the requirement that untouched ordinary cases without trusted stamps receive a live execution on that PR. Adapter, harness and oracle changes remain covered by full `check` on the PR and full `both` at the queue (A) or on main (B). A red due to live-oracle drift moves to the later gate. Main-only discovers a failure after merge. A required queue gate runs the full comparison on the integrated candidate SHA before merge, with roughly the current full-run time at that gate. An individual PR head without a full run has no full live result. Estimate **2–4 days** for main-only mode and verdict validation, or **4–8 days** for required merge-queue integration, result binding and failure handling if queue support is available. **Owner proof-policy decision required** for either mode.

**(e) Populate trusted stamps using the existing gate.** The current mechanism can remove the `unstamped` workload without changing its acceptance rules. Start from full green main evidence for the exact case trees and capture compatible shard fingerprints. In the best case it approaches the touched-only replay. That gives three of five PRs under 20 minutes, with the other two still spending most or all of their time on live work. Runner image or shared-input changes can invalidate stamps for a whole shard. In these five PRs, **8 of 10 shard fingerprints were distinct**; across all nine saved runs, **13 of 18** were distinct, so a single green source warrants a measured rollout rather than a fixed wall-time promise. Stamp refresh itself changes selected inputs where stamps differ. Matching stamps also cause tree verification on the shard and at verdict, which was largely absent with the empty manifest. Estimate **2–4 days** to establish a valid full-run source, replay incremental coverage and measure refresh churn and hashing cost. **No new proof-policy decision** when using the existing rule. A narrower fingerprint, weaker evidence binding or dropping fallback comparisons needs an owner decision.

## 4. Recommendation

For a 20-minute **PR feedback** target, keep both existing shards running full `check` plus own-directory live `both` and require full `both` at the merge queue on the integrated candidate, subject to owner approval. That retains live parity as a pre-merge gate and gives four measured PRs **5.3–6.2 minutes of check-only headroom** before accounting for wait before the first job and variation on other branches of CI. Use main-only full parity if the owner accepts detection after merge. If the owner picks A or B, the implementation item carries the own-directory selector definition in §3(d). In either mode, measure the workflow from creation to aggregate and track queue wait separately. In the fifth run, the 15.2-minute gap from Rust change detection to parity-shim start drove most of the modeled overrun. The build itself ran for **2.45 minutes**. Shortening that gap by ten minutes would put that check-only replay near 20 minutes, with little margin. The nine snapshots do not establish an end-to-end guarantee for mixed Python/Rust PRs or for parallel post-cutover conformance. See [R2a's separate conformance timings](R2_CI_TIMING_ANALYSIS.md).

If the owner requires the current live proof on every PR, populate valid stamps and measure hit rate and wall time before expanding the shard graph. The narrow PR examples show that trusted incremental proof can fit the target under favorable conditions. Broad invalidations still leave **55–100 minute** `both` phases on individual PR shards. With only about **5–6 minutes** for live work on the limiting shard, the full workload would need roughly a **90–95%** reduction in its critical live phase. Neither the sampled setup savings nor a third shard closes that gap.
