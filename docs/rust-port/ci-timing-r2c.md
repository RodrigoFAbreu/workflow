# R2c CI timing report

Measured from the four successful `main` full-mode runs (cost refresh) and five successful `pull_request` runs. All elapsed durations below are minutes. Job-minutes sum `completed_at - started_at` across every entry in each run’s `jobs.json`; wall time spans the earliest job start to latest job completion. “Parity job-minutes” sums jobs whose names contain `parity`.

## Per-shard phase timings

Phase timings come from each shard’s `timing-I.jsonl`. `report_writing` is listed separately even though the `both` and `check` phase intervals include report writing. Bytecode proof timings are shown separately; none were recorded in these nine runs.

| Run | Shard | setup_oracle | selection_inputs | live_selection | both | check | report_writing | bytecode (both/check) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 50140420069 | 1 | 0.36 | 0.01 | 0.02 | 91.58 | 6.10 | 0.00 | 0.00 |
| 50140420069 | 2 | 0.19 | 0.01 | 0.02 | 55.05 | 3.83 | 0.00 | 0.00 |
| 50118737798 | 1 | 0.36 | 5.63 | 0.02 | 91.46 | 6.15 | 0.00 | 0.00 |
| 50118737798 | 2 | 0.36 | 5.63 | 0.00 | 90.73 | 6.03 | 0.00 | 0.00 |
| 50094476189 | 1 | 0.19 | 0.01 | 0.00 | 48.94 | 3.78 | 0.00 | 0.00 |
| 50094476189 | 2 | 0.19 | 0.01 | 0.00 | 41.40 | 3.04 | 0.00 | 0.00 |
| 50068428983 | 1 | 0.27 | 0.01 | 0.07 | 56.39 | 4.72 | 0.00 | 0.00 |
| 50068428983 | 2 | 0.27 | 0.01 | 0.02 | 54.70 | 4.38 | 0.00 | 0.00 |
| 50144131902 | 1 | 0.20 | 0.46 | 0.02 | 55.01 | 3.59 | 0.00 | 0.00 |
| 50144131902 | 2 | 0.22 | 0.33 | 0.02 | 62.42 | 4.14 | 0.00 | 0.00 |
| 50143484125 | 1 | 0.27 | 0.01 | 0.04 | 72.67 | 6.17 | 0.00 | 0.00 |
| 50143484125 | 2 | 0.35 | 0.01 | 0.00 | 91.87 | 7.00 | 0.00 | 0.00 |
| 50141906465 | 1 | 0.36 | 0.01 | 0.00 | 91.18 | 6.14 | 0.00 | 0.00 |
| 50141906465 | 2 | 0.36 | 0.01 | 0.03 | 91.32 | 5.95 | 0.00 | 0.00 |
| 50141540247 | 1 | 0.28 | 0.43 | 0.00 | 71.88 | 5.17 | 0.00 | 0.00 |
| 50141540247 | 2 | 0.20 | 0.46 | 0.00 | 54.18 | 3.49 | 0.00 | 0.00 |
| 50140537871 | 1 | 0.37 | 0.57 | 0.02 | 99.94 | 6.68 | 0.00 | 0.00 |
| 50140537871 | 2 | 0.36 | 0.55 | 0.00 | 94.69 | 6.02 | 0.00 | 0.00 |

## Run totals

| Run | Type | Total job-minutes | Wall-clock | Parity job-minutes | Parity share of job-minutes | Parity jobs vs 113 baseline | Actual shard both+check imbalance (max/min) |
|---|---|---:|---:|---:|---:|---:|---:|
| 50140420069 | main | 214.05 | 107.53 | 161.92 | 75.6% | +48.92 | 1.659 |
| 50118737798 | main | 271.03 | 118.75 | 212.67 | 78.5% | +99.67 | 1.009 |
| 50094476189 | main | 156.48 | 61.70 | 102.63 | 65.6% | -10.37 | 1.186 |
| 50068428983 | main | 174.35 | 70.53 | 126.92 | 72.8% | +13.92 | 1.034 |
| 50144131902 | pull_request | 145.47 | 76.23 | 132.68 | 91.2% | +19.68 | 1.136 |
| 50143484125 | pull_request | 197.75 | 106.60 | 183.78 | 92.9% | +70.78 | 1.254 |
| 50141906465 | pull_request | 212.50 | 105.85 | 201.63 | 94.9% | +88.63 | 1.000 |
| 50141540247 | pull_request | 154.53 | 86.08 | 142.03 | 91.9% | +29.03 | 1.336 |
| 50140537871 | pull_request | 229.18 | 129.78 | 214.30 | 93.5% | +101.30 | 1.059 |

The R2a comparison uses the 113 job-minute baseline. Main parity jobs averaged **151.03 job-minutes** (38.03 above baseline); pull-request parity jobs averaged **174.89 job-minutes** (61.89 above). Across all jobs, main runs averaged **203.98 job-minutes** and pull-request runs **187.89**. Mean wall time was **89.63 minutes** for main and **100.91 minutes** for pull requests.

## Cost table and shard balance

`shard-costs.json` now contains 42,903 cases. **40,076 existing case values differ** from the previous table, and **2,648 new case IDs**. The generator medianed the summed `both` and `check` worker milliseconds for each case across the four main runs. `--check` matches the regenerated table. Forty-five current cases, all `a2b2-am-*`, landed after these runs and are not in the table: shard selection costs them at the median fallback (774 ms) although they measure about 36–42 s each, roughly 30 worker-minutes together. The next refresh should include a `main` run that covers them.

| Table | Predicted shard 1 (worker min) | Predicted shard 2 (worker min) | max/min |
|---|---:|---:|---:|
| old | 229.72 | 229.72 | 1.000002 |
| new | 275.59 | 275.59 | 1.000001 |

Predicted totals apply the current `parity.select_shard` LPT assignment to the full case set using each table’s case weights. Actual imbalance above is the shard-level sum of `both` plus `check` elapsed phase time; these suite intervals include report writing. The two measurements use different units and scopes: table predictions sum case worker durations, which can overlap.

## Slowest cases

Median worker time is the median, across all nine runs that measured the case, of that run’s summed `both` and `check` case-record milliseconds.

| Case | Median worker seconds |
|---|---:|
| `a2b2-am-to-satisfy` | 41.963 |
| `a2b2-am-to-reserved` | 41.347 |
| `a2b2-am-to-amend-recovered` | 41.263 |
| `a2b2-am-to-deferred` | 40.619 |
| `a2b2-am-orphan-reservation` | 40.213 |
| `a2b2-am-to-not-committed` | 39.869 |
| `a2b2-am-to-rust-crash-both` | 39.704 |
| `a2b2-am-sa-amend-recovered` | 39.604 |
| `a2b2-am-to-between-windows` | 39.549 |
| `a2b2-am-journal-open-own` | 38.396 |
| `a2b2-am-sa-commit-refused` | 38.024 |
| `a2b2-am-amend-fails-twice` | 37.394 |
| `a2b2-am-approve` | 37.253 |
| `a2b2-am-commit-lands-then-fails` | 36.623 |
| `a2b2-am-ev-rust-crashed` | 36.483 |

## Measured facts

- All four main runs and five pull-request runs completed successfully; main was full mode on the same runner type as required for the refresh.
- Main parity job time ranged from 102.63 to 212.67 minutes; pull-request parity job time ranged from 132.68 to 214.30 minutes.
- Actual shard both+check imbalance ranged from 1.009 to 1.659 on main and 1.000 to 1.336 on pull requests.
- The bytecode timing stream was absent from all nine runs.
