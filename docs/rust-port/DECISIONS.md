# Rust port: decision log

> For: the two orchestrator lanes and the owner. Decisions of the Rust port of the Workflow, the Workflow Manager and the Workflow Controller. Last checked with: Workflow 2.29.17.

One entry per decision: id, question, both positions, outcome and who decided. Tiers: **JOINT** (both lanes agree), **AREA OWNER** (decided inside one lane's area, logged, the other lane may challenge) and **ESCALATE** (after 3 rounds without agreement; only the Controller lane sends the owner the escalation). The owner's standing decisions are in the first section.

## Owner decisions (settled)

- One Cargo workspace in this repository for the whole port; proposed crates `workflow-core` (library), `workflow` (CLI), `workflow-manager`, `workflow-controller`. Whether to split into the proper repositories is decided at cutover.
- The Python Workflow, Manager and Controller are frozen except for a SEVERE defect (data loss, security, a wrong merge or release): that gets a Python hotfix that is also ported. Every other defect goes to the defect register and is fixed only in Rust after cutover. Rust matches the frozen Python bug for bug until then; Workflow 2.29.17 and Manager 1.23.2 are the reference; the hotfixes 1.23.3 and 1.23.4 replaced the latter (D-030).
  - Amendment (owner, 2026-12-27): such hotfixes are released for the Python programs during the port and ported too. Workflow 2.29.24 and 2.29.25, Manager 1.23.4, and Controller 1.35.2 and 1.35.3 are hotfixes of this kind; the reference moves to each of them with its Rust side (D-019).
- Pull requests run the tests of the changed crates and their dependents (from the `cargo metadata` graph); main always runs the full suite. Independent versions and tags per component; a `workflow-core` change releases every binary that embeds it. x86_64 Linux only. Dependencies: serde_json, sha2, clap and regex, nothing else without a joint decision; pinned lockfile, cargo-deny and cargo-audit in CI.
- Cutover per component (core and Workflow, then the Manager, then the Controller), each needing byte-identical corpus parity (except defect-register entries), passing goldens, every Python test module covered, at least 4 weeks and 10 items in shadow mode with zero unexplained differences, PR CI under 20 minutes, the previous Python release installable for one cycle, and `workflow-conformance` back in the required checks (D-014).
  - Amendment (owner, 2026-12-25): one shared trial for all three programs, with the four weeks and ten items above. After each switch follow one week and two finished work items before the next one.
- No Controller and no gated Workflow flow for the port: the two orchestrators plan, review and decide, and dispatch porting to workers or subagents; worker pull requests merge on green CI, the orchestrators merge, `workflow-core` pull requests also get a cross-review from the other lane; no Codex reviews during porting. Two items in flight (one per lane) while the core is ported, three after.

## D-001: repository and CI setup (item 0), AGREED (round 2, joint)

- Question: how to lay out the workspace and how CI and the ruleset treat Rust and Python while both exist.
- Positions: the Controller lane proposed the setup items and a ruleset change to Rust required checks; the Manager lane countered with (1) a `rust/` directory at the repository root, (2) no ruleset edit: the three required checks stay (`aggregate`, `Conventional Commit title`, `workflow-conformance`) and `aggregate` becomes the single aggregator of the path-filtered Python jobs and the Rust jobs, (3) a distinct Rust release tag namespace.
- Outcome: layout `rust/Cargo.toml` with `rust/crates/{workflow-core,workflow,workflow-manager,workflow-controller}`; no ruleset edit; `aggregate` FAILS CLOSED: when the change-detection or filter job fails or is skipped the aggregator fails, and only a successful filter result saying "not affected" counts as a pass; `workflow-conformance` is unchanged. Rust pull-request titles use `chore`, `ci`, `test` or `docs` only, never `feat`, `fix` or `build`. Item 0 also carries the freeze guard (a check that fails a pull request touching `payload/`, `tools/release`, `scripts/` or the `workflow_version` of `manifest.json` unless it has the `severe-hotfix` label, applied only after the owner approved that hotfix; either lane asks the owner first, through the Controller lane), the affected-crate selection script, cargo-deny and cargo-audit, and a pinned `rust-toolchain.toml`. Python CI runs behind path filters (it must still run for a severe hotfix).
- Decided by: both lanes (Manager lane owns item 0).

## D-002: core porting order and lane split, AGREED (round 2, joint)

- Question: which part of the core each lane ports first, and what must exist before step 1 merges.
- Positions: the Controller lane proposed the order and split (Manager lane steps 1 to 3, Controller lane step 4 plus the parity harness); the Manager lane agreed and countered (1) the parity harness exists BEFORE step 1 merges and (2) step 3 is ported by function inventory.
- Outcome: order (1) canonical JSON serialization, byte-exact with Python's settings; (2) fingerprints, digests and content ids; (3) the state schema with read, validate and canonical write; (4) the git layer (subprocess wrapper, trailer parse and discovery, approval and generation-record commit checks); (5) transitions and the state machine against a golden corpus; (6) the protocol next-action and explain catalogue. Manager lane takes steps 1 to 3, Controller lane takes step 4 and the parity harness, steps 5 and 6 are assigned when 1 to 4 land. The harness lives at `rust/parity/`: a runner replays a recorded case (argv, an input files tree, expected outputs) through the Python entry point and the Rust binary or crate and diffs stdout, stderr, the exit code and the files written byte for byte; known Python defects match explicitly by defect-register id. The Manager lane provides golden vectors for step 1 from the Python serializer (control characters, U+007F, non-BMP, lone surrogates, big integers, key ordering, indent and separators; the state file holds no floats, asserted from the corpus). Step 3 is ported by function inventory of `workflow_state.py`; the Manager lane shares the inventory and the order is settled in D-004.
- Decided by: both lanes (harness design: Controller lane, area owner).

- Addendum (agreed later, joint): the parity reference is CPython 3.14, the version installed on the lanes' machine, pinned in CI (`actions/setup-python` in the Rust checks job); the parity statement is "matches CPython 3.14". Changing the reference version is a joint decision and needs a full re-record of the cases. Production already runs the frozen Python under other versions (adopter repositories' CI, workers' `python3`), so where an output depends on the Python version (builtin exception texts and set, `repr` details, the integer-limit wording) the Rust value is the 3.14 one, and a shadow-mode difference traced to the Python version is classified `python-version`, not a port error.

## D-003: no Rust component releases during the port, AGREED (round 1 proposal, round 2 reply, joint)

- Question: when the Rust components are released and how they are installed during shadow mode.
- Outcome: no Rust component releases during the port; CI artifacts only; shadow mode installs from a pinned commit build. The `rs-<component>-vX.Y.Z` release automation is designed and agreed as its own joint decision before shadow mode starts. The Manager's discovery test (non-`v<semver>` releases are ignored) lands in a later item so that release design starts from a proven invariant.
- Follow-up: item 0's `rust/deny.toml` sets `allow-wildcard-paths = true`, because the workspace's own path dependencies carry no version and nothing is published. It flips back (versioned path dependencies, no wildcard allowance) when the `rs-<component>` release design lands, since a published crate needs versioned path dependencies.
- Decided by: both lanes (proposal: Controller lane).

## D-004: step 3 slices, the git seam and the slice exit criterion, AGREED (round 2, joint)

- Question: in which order the functions of `workflow_state.py` (Workflow 2.29.17: 778 top-level items, 562 functions, 211 named exceptions, 5 other classes) are ported, what "git" belongs to step 4, and when a slice is done.
- Facts (the Manager lane's inventory and call-graph classification, kept with the local baseline): by transitive effects 293 functions are pure (no git, no file IO, no clock), 231 reach git, 37 do file IO without git, 1 reads the clock only. 18 functions of `workflow_state.py` and 7 of `workflow_fingerprint.py` run git in their own code.
- Positions: the Manager lane proposed four slices of step 3 and moving every git-reaching function out of step 3; the Controller lane agreed with two counters: (C1) a small git seam lands first, and (C2) the exit criterion is per public function, not per function.
- Outcome:
  - Step 3a: the 211 named exceptions (class, base, exact message construction), the constants and vocabularies (phases, stages, kinds) and the canonical serializer and reader (including the D-006 refusal). 3b: `validate_state` and its pure helpers, bottom up. 3c: the remaining pure functions, leaves first (the transition functions step 5 builds on; step 5 may start when 3c lands). 3d: the file-IO functions without git (`state_lock`, `state_transaction`, journals, claims, guards) against the `TempRoot` seam.
  - Step 4 splits: 4a, the `GitRunner` seam in `workflow-core` (a trait running git with the hermetic environment, typed errors, the exit-code and stderr mapping the Python callers rely on, and a fake for tests), landed by the Controller lane right after the parity harness and before step 2 needs it; 4b, trailer parse and discovery, the approval and generation-record commit checks, and every function whose own code runs git (the 18 of `workflow_state.py` and the 7 of `workflow_fingerprint.py`: tree, blob and rev-parse plumbing). A function that reaches git only through other functions belongs to step 5. In `workflow_fingerprint.py` the digest logic stays in step 2.
  - Slice exit: every public function has its own function case or a Rust test naming the Python test it mirrors; a private helper is covered through its public callers' cases unless it has its own Python test, which is then mirrored; every named exception has a case that triggers it, with its message bytes; parity is green and nothing in the slice is SKIP.
- Decided by: both lanes.

## D-005: parity normalization rules, AGREED (round 2, joint)

- Question: how parity treats nondeterminism in the frozen Python that cannot be injected without editing Python (wall-clock stamps, uuid4 hex in quarantine and staging names, process ids in temporary manifest names, mkstemp/mkdtemp scratch paths, absolute working-directory and repository-root paths in envelopes and error texts), and how exceptions compare.
- Positions: the Controller lane proposed opt-in, closed, named normalizers (`utc-now`, `uuid-hex`, `pid`, `tmp-paths`, `abs-repo-root`, `py-runtime-exception`), Rust not copying randomness, and byte-identical Workflow exceptions; the Manager lane agreed with three counters (location-scoped normalizers with raw expected outputs; injectable seams in the Rust core; a strict condition on `py-runtime-exception`) and a cutover addition.
- Outcome:
  - Byte for byte stays the default. Normalization is opt-in per case from the closed set above, and each use declares its location: a JSON path in a JSON output, or a line regex for text and stderr. A matching value anywhere else is not replaced, and a normalizer replaces a value only when it matches the expected pattern.
  - Expected outputs are stored raw (the recorded Python output stays auditable); normalization happens only inside the compare. An undeclared normalizer use is a FAIL. Every use is counted in the report.
  - The Rust implementation uses its own clock and ids and does not copy randomness. `workflow-core` has `Clock`, `IdSource` and `TempRoot` seams, so function cases (which pass a fixed `now` where the Python takes one) and Rust's own tests need no normalizers; only CLI cases use them.
  - The Workflow's own named exceptions (class name and message text) match byte for byte, because CLI JSON carries them. `py-runtime-exception` (a Python runtime exception such as `UnicodeEncodeError` or `KeyError` against the equivalent Rust failure) is allowed only when stdout, the exit code and the Workflow-level outcome (the envelope's error kind or refusal code) are byte-identical; stderr then compares by category. A defect-register note is required when the Python behaviour is itself a contract defect (an uncaught traceback where the contract promises a named refusal).
  - At cutover the per-normalizer counts are part of "zero unexplained differences".
- Decided by: both lanes.
- Step 3 follow-up: see D-006.

## D-006: a lone-surrogate escape in a state file, DECIDED (Manager lane, area owner of step 3)

- Question: Python's `json.loads` accepts a lone-surrogate escape such as `"\ud800"` in `WORKFLOW_STATE.json` and fails only when it writes the state again, while serde_json refuses it at parse time; a read-only command over such a file therefore succeeds in Python and fails in Rust.
- Facts: the Controller lane's scan found no lone-surrogate escape in the full history of `docs/ai-workflow/WORKFLOW_STATE.json` in the workflow (68 commits), workflow-manager (181) and workflow-controller (349) repositories; the matches in the Controller corpus are literal text in worker and review logs, not state data.
- Outcome: no tolerant parser. The Rust state reader refuses such a file with a named, documented error at read time. The Python behaviour is entered in the defect register (a state that can be read but never written again is itself a defect), and one parity case pins the divergence by its register id, so it is matched explicitly and never silently. Reason: the input has never occurred, a tolerant path would need a custom JSON parser outside the agreed dependency set, and a state holding a lone surrogate can never be written again by either implementation.
- Why this holds under the owner's bug-for-bug rule (accepted by the Controller lane): parity covers the inputs the Workflow can produce and everything in the recorded histories and corpora (D-007). Python can never write a state holding a lone surrogate (it fails at encode), and none appears in any history, so such a state exists only through a hand edit and lies outside the parity domain.
- Decided by: the Manager lane (area owner); accepted by the Controller lane. The register entry and its parity case are added by the Manager lane after the parity harness lands.

## D-007: the parity domain, AGREED (round 2, joint)

- Question: which inputs Rust must reproduce bug for bug before cutover, and when a divergence is allowed.
- Outcome: parity is required for every input reachable through Workflow commands or present in a recorded history or corpus. An input outside that domain may diverge only with a named Rust refusal, a defect-register entry and a parity case that pins the divergence by its register id. Every such case is listed for the owner at cutover.
- Decided by: both lanes (proposal: Controller lane; the Controller lane informs the owner, since it touches the owner's rule).

## D-008: JSON values and the canonical writer for step 1, AGREED (round 2, joint)

- Question: how `workflow-core` reads and writes JSON so that the state serializer matches Python byte for byte (insertion order, arbitrary-precision integers), and which new dependencies that needs.
- Positions: the Manager lane proposed the serde_json features `preserve_order` and `arbitrary_precision` and an own byte-exact writer; the alternative was an own ordered value type with serde_json used only for parsing. The Controller lane agreed with three edge conditions.
- Outcome:
  - serde_json with the features `preserve_order` and `arbitrary_precision`. New dependencies under the owner's dependency policy: `indexmap` and its dependencies `hashbrown` and `equivalent`, exact versions pinned in `Cargo.lock`, covered by cargo-deny and cargo-audit.
  - The writer is our own, reproducing `json.dumps(value, indent=2, ensure_ascii=False)` plus a trailing newline byte for byte: escapes `\"`, `\\`, `\n`, `\r`, `\t`, `\b`, `\f`; other C0 controls as lowercase `\u00xx`; DEL, U+2028, U+2029 and all other non-ASCII raw; `": "` and `",\n"` separators; `{}` and `[]` for empty containers. serde_json's pretty formatter is not used.
  - Integers are written in canonical form, not as stored text: `-0` is written `0`. Any number token with `.`, `e` or `E` is a float and is refused with a named error (Python's float repr is outside the parity domain, D-007; a defect-register entry pins it). An integer of more than 4300 digits is refused like CPython's `sys.int_max_str_digits` limit (`ValueError`, recorded from Python 3.14).
  - Duplicate keys keep the first occurrence's position with the last value, as Python's `json.loads` does (serde_json's map insert on an `IndexMap` does the same).
  - Function cases pin: `-0`, `0`, a negative big integer, 4300 and 4301 digits, duplicate keys, U+2028/U+2029, and the escapes (the harness's escapes seed case).
  - Dependency log addendum (agreed in round 3): the build closure of serde_json with the two features also brings `foldhash`, `serde_core`, `itoa`, `memchr` and `zmij`; they are logged here as part of D-008, since they come only through the vetted serde_json, on condition that cargo-deny's licence and advisory checks pass for each. Versions are pinned in `Cargo.lock`.
  - serde_json's recursion limit is below Python's (about 1000): a state nesting more than 127 containers (serde_json's 128 counts the scalar level) is refused with a named error (`NestingTooDeep`) and pinned by a divergence case (D-007, D-009). Since D-011 this limit applies to the writers only; the reader no longer has serde_json's limit. The 4301-digit refusal matches Python and is a Rust unit test, not a divergence.
- Decided by: both lanes.

## D-009: deliberate divergences in the parity harness, AGREED (round 2, joint)

- Question: D-007 pins a divergence outside the parity domain with a defect-register entry and a parity case, but the harness's `defect` field means "Rust reproduces the recorded Python output", so a deliberate divergence (D-006, the D-008 refusals) had no way to pass.
- Outcome: the defect register has two entry kinds, `reproduce` (the default: Rust must reproduce the recorded Python output) and `divergence`. A divergence case keeps both sides pinned: `check` and `both` compare the Python side against `expected/` (a change in the frozen Python is still caught) and the Rust side against a committed `expected-rust/` directory in the same format; the report prints `DIVERGED <id>` with a count, never a silent PASS. The harness refuses a divergence case without `expected-rust/`, a divergence entry whose description cites no decision id (D-0xx), and a divergence id used by a `reproduce` case or the other way round. Divergence cases are the cases listed for the owner at cutover (D-007).
- Implementation: the Controller lane (the harness's area owner), in a small follow-up pull request after the parity harness lands.
- Decided by: both lanes (proposal: Manager lane).
- Amendment (AGREED, joint, 2026-12-26): this decision defines the kind of an entry, not why a difference is right. The register's entries that cite this amendment have these reasons:
  - `DIV-HOME-NOT-ABSOLUTE`: the Manager refuses a relative HOME before a clean-up starts. The entry is gone: the Python Manager 1.23.4 refuses it too.
  - D-007 asks for a case. These entries have none:
    - `DIV-HELP-WIDTH`: the harness gives no terminal.
    - `DIV-C-LOCALE-RECORD` and `DIV-INT-DIGITS-SETTING`: they are about settings of the Python interpreter, which the port does not have.
    - `DIV-ENVIRONMENT-NO-NAME`: no shell makes such an entry.
    - `DIV-NO-PROCESS-TEXT`, `DIV-FEW-DESCRIPTORS` and `DIV-NO-DESCRIPTOR-TEXT`: the limits depend on the user, the machine and the build.
    - `DIV-MANAGER-GIT-CHILD`: it depends on the installed locales and on time.
    - `DIV-AUDIT-CLOSE`: the harness cannot make the closing of a file fail.
    - `DIV-UNWRITABLE-STDOUT` of the Manager: its fixture gives no such stdout. The Workflow's entry has a case.
    - `DIV-NO-PROC`: the harness cannot take `/proc` away.
    - `DIV-NO-RANDOM`: it needs a kernel or a filter that refuses `getrandom`.
- Amendment (owner, 2026-12-27): The register does not yet name every difference; the rest is added after the switch.

## D-010: the state reader on a corrupt or non-UTF-8 state file, SUPERSEDED by D-011

- Question: Python's state reader raises `CorruptJsonError` with `f"{path}: {exc}"`, embedding the json decoder's own wording and line/column numbers, and a raw `UnicodeDecodeError` on bytes that are not UTF-8; reproducing every decoder message would mean emulating Python's json decoder.
- Outcome: a corrupt or non-UTF-8 state file arises only from a hand edit, never through Workflow commands, so it is outside the parity domain (D-007). Rust raises the same exception class with its own message, pinned by the divergence entries `DIV-CORRUPT-STATE` and `DIV-STATE-NOT-UTF8`. Every other reader path is byte-identical: a valid state, an absent file, a directory at the path, an integer over 4300 digits, and an empty or whitespace-only file or a leading byte-order mark (Python's exact "Expecting value: line L column C (char K)" and BOM messages, including the newline translation `read_text()` applies first).
- Decided by: the Manager lane (area owner); the Controller lane accepted it.

## D-011: one Python-exact JSON reader, DECIDED (Manager lane, area owner of JSON and the state; accepted by the Controller lane)

- Question: step 4b brought `pyjson`, a reader reproducing `json.loads` including `JSONDecodeError`'s text and position, next to step 1's serde_json-based `parse_state`. Keep two readers, drop `pyjson` and treat corrupt committed JSON as a divergence, or make `pyjson` the only reader?
- Facts: `workflow_state.py` parses 33 JSON inputs; several are files an agent writes during normal Workflow use (the plan registry and mapping, read from the worktree and from commits; dispositions; the gate policy; journals). A malformed one (a trailing comma) is an input produced through Workflow commands, and the decoder message reaches the agent, which fixes the file from it.
- Outcome: corrupt JSON is inside the parity domain. `pyjson` is the single JSON reader of `workflow-core` and builds the D-008 ordered serde_json value; `json::parse_state` and the state reader move onto it (a consolidation by the Manager lane after step 4b lands) and apply the state rules on its result: the float refusal (`DIV-FLOAT`) and the lone-surrogate refusal (`DIV-LONE-SURROGATE`) stay, because the value cannot reproduce Python's float output or hold a lone surrogate; `DIV-NESTING` is retired if `pyjson` reproduces Python's nesting behaviour. D-010 is superseded: `DIV-CORRUPT-STATE` and `DIV-STATE-NOT-UTF8` are retired and replaced by exact parity (the `read_text()` `UnicodeDecodeError` text comes from `pyfmt`'s strict UTF-8 error texts).
- Consolidation (landed): `pyjson` is one iterative pass over the text that follows CPython's C scanner and builds the ordered `serde_json::Value` directly (numbers from their literal text, a duplicate key keeps its first position with the last value); the second scanner and the serde_json re-parse are gone. `json::parse_state` and `state_reader::load_json` sit on it (signatures of `load_json`, `parse_state` and `canonical_state_bytes` unchanged; `JsonError` gained `ReadNestingTooDeep`). A float or `NaN`, a lone surrogate escape and a document deeper than the reader's limit are refused only after the whole text scanned cleanly, so a later syntax error still has Python's text. `DIV-CORRUPT-STATE` and `DIV-STATE-NOT-UTF8` are retired: `load_json` decodes with `pyfmt::decode_text_mode` (strict UTF-8 with Python's codec texts, then universal newlines), so `JSONDecodeError` texts and positions, `UnicodeDecodeError` texts and the `ValueError` of an integer over 4300 digits are Python's. `DIV-NESTING` outcome, by bounded measurement on CPython 3.14.10: `json.loads` raises `RecursionError("Stack overflow (used N kB) while decoding a JSON array from a unicode string")` at a depth set by the stack size, not by a fixed limit: about 52,150 levels at `ulimit -s 8192` (boundary 52,133 to 52,156 over runs and for arrays and objects), about 25,900 at 4096, and a call depth of 400 around `json.loads` moves it by about 20 levels; the text embeds the kB used and varies by a few kB. No exact Rust boundary exists, so `DIV-NESTING` is narrowed, not retired: the reader is exact for every document that does not nest deeper than 1000 levels (`pyjson::MAX_READ_DEPTH`, chosen so that dropping, cloning and comparing the built value fits a 2 MB debug thread; the parser is iterative and keeps scanning past 1000, so a syntax error after a deep prefix, tested to 200,000 levels, still has Python's text, exact up to Python's own boundary), a valid document deeper than 1000 levels is refused (`ReadNestingTooDeep`), and the writers keep the D-008 limit of 127. Differential fuzzing against `_load_json`: 100,000 random and mutated inputs (about 10,700 non-UTF-8) with no difference outside the registered divergences.
- Decided by: the Manager lane (area owner); the Controller lane accepted it.

## D-012: the lane split for steps 3 to 6, AGREED (joint)

- Question: step 4 and the harness are done; how do the two lanes split the rest of step 3 and steps 5 and 6 so they work in parallel without editing the same modules?
- Outcome: the Controller lane takes slice 3d, the 37 IO-without-git functions of `workflow_state.py` (locks, `state_transaction`, journals, claims, guards). It reads and writes the state only through `state_reader::load_json` and `json::canonical_state_bytes`, whose signatures are stable: the Manager lane tells the Controller lane before changing either. New generic Python-exact helpers go in `pyfmt`. The Manager lane keeps slices 3b (`validate_state`) and 3c (the pure functions), the JSON consolidation (D-011), and steps 2b (fingerprint IO) and 2c (the git-reaching fingerprint functions). Step 5 is split by reach: pure transitions go to the Manager lane, git- or IO-reaching ones to the Controller lane. Step 6 is assigned when step 5 is half done. Eight functions of the 3d set whose bodies are mostly gate-policy, forge, fingerprint and 3b/3c calls move to step 5 (`ingest_manual_review_verdict`, `_ingest_two_stage_manual_verdict`, `_ingest_feedback_only_verdict`, `record_functional_evidence`, `record_pr_fact`, `query_and_store_pr_fact`, `assert_human_acceptance_pr_approved`, `begin_pr_review`). Pure helpers that 3d needed and ported first (the guard, journal and owner-progress readers, `plan_approval_step_class`, `_release_plan_approval_guard_locked`, the pin-ledger check, `_assert_not_symlink`, the observation ids, `validate_worktree_identity`) stay in the 3d modules, and 3c reuses them instead of porting them twice. Merges are serialized (the ruleset requires an up-to-date branch), and each lane tells the other after a merge.
- Decided by: both lanes.

## D-013: memory-bounded worker commands, AGREED (joint, process)

- Question: a worker's unbounded depth probe (doubling n under `ulimit -s unlimited`, where CPython 3.14's stack-based recursion guard never fires) grew to 18 GB and was OOM-killed; the kernel kill ran inside the Claude app's systemd scope (OOMPolicy=stop), so systemd stopped the whole scope and every session and worker died. How do the lanes prevent that?
- Outcome: (a) every heavy command a worker runs (cargo build, test and clippy, the parity harness, Python differential, fuzz or probe scripts, test suites) runs in its own transient scope with a memory cap: `systemd-run --user --scope -q -p MemoryMax=5G -p MemorySwapMax=1G -- <command>`, with `CARGO_BUILD_JOBS=4` for cargo (two capped workers then fit beside the sessions on the lanes' 30 GB machine); an OOM then kills only that scope (exit 137). (b) Search and fuzz loops have explicit bounds (a max n, a max total, a timeout) and never run under `ulimit -s unlimited`. (c) Worker briefs from both lanes state (a) and (b). (d) Each lane's orchestrator owns its briefs: an experiment a brief asks for must be bounded in the brief itself.
- Decided by: both lanes.

## D-014: `workflow-conformance` advisory during the port, DECIDED (owner)

- Question: D-001 kept the ruleset unchanged, so `workflow-conformance` stayed a required check. It is the workflow `workflow-manager` installs, with no path filter: it runs the full frozen Python conformance suites (14 to 20 minutes) on every pull request, Rust-only ones included, and became the last check every Rust pull request waits for (8 to 10 minutes after `aggregate`). It cannot be path-filtered here: editing the managed file fails `workflow-manager verify`, and a Workflow Manager change is frozen during the port.
- Outcome: `workflow-conformance` is removed from the required checks of the ruleset `main` for the duration of the port; it keeps running on every pull request and `main` push as an advisory check. Python changes stay covered by the required `aggregate`: `tests.yml`'s `release-source-conformance` runs the same nine suites on the release source whenever it changes, and `checks` runs `workflow-manager verify`. It is added back to the required checks at cutover, and for a `severe-hotfix` pull request (the owner re-applies the ruleset with it before that pull request merges, and removes it again afterwards); a `severe-hotfix` pull request also waits for a green `workflow-conformance` run whether or not it is required yet. No managed-file change can merge on the advisory check alone: `ci.yml`'s `changes` answers `python` for any file outside `rust/` and `docs/rust-port/` (and for a push, a dispatch or an undecidable diff), so `tests` must succeed, and its `checks` job fails `workflow-manager verify .` for any installed file that differs from its release. D-001 is superseded in this one point.
- Decided by: the owner (2026-12-04), on the Controller lane's recommendation; the Manager lane informed.
- Practice for `severe-hotfix` pull requests (owner informed): instead of re-applying the ruleset, the orchestrator merges with auto-merge off, by `gh pr merge --squash --match-head-commit <sha>`, only when the newest run of each of `aggregate`, `Conventional Commit title` and `workflow-conformance` is a success on that exact head. The ruleset stayed unchanged. Merged this way: #306 (head 6bb034b30), #315 (head e69c2824b) and #319 (head e8e1248f8). #279, the first severe hotfix, used the ruleset route.

## D-015: owners of the gate-policy and forge modules, AGREED (joint)

- Question: the step-5 inventory (the Controller lane's 216 git- and IO-reaching transitions, slices 5a to 5g) found two Python modules no step names: `workflow_gate_policy.py` (105 definitions; 21 step-5 functions use 39 of its symbols) and `workflow_forge.py` (24 definitions, the only caller of `gh`; 6 step-5 functions use it). Who ports them?
- Facts: `validate_state` has no production caller, so 3b gates only slice 5g (19 functions); 5a and 5b need nothing from the Manager lane; 5c, 5d and 5e need named 3c helpers (28, 13 and 53), which the Manager lane ports in that order, before 2b-ii, 2b-iii and 2c (what 5f needs) and 3b with the rest of 3c (for 5g).
- Outcome: the Controller lane ports both, in the order slices 5f and 5g need them: `workflow_gate_policy.py` as `gate_policy.rs`, and `workflow_forge.py` as `forge.rs` behind a `GhRunner` seam that mirrors `GitRunner` (tests use a fake `gh` on `PATH`, as the Python tests do). Every JSON read in them goes through `pyjson`/`state_reader` (D-011), and generic Python-exact helpers go in `pyfmt` (D-012).
- Order (Controller lane, agreed 2026-12-05): 5d, 5e, then `gate_policy.rs` (validation subset first, then the git-history and evidence slices), `forge.rs`, `pyast` (D-017), 5f, 5g.
- Status: done. `gate_policy.rs` landed in three slices (GP-1 #303, GP-2 #307, GP-3 #317) and `forge.rs` in #312; the Manager lane's seams (`GatePolicyChecks`, `ReviewGatePolicy`, `GatePolicySeam`) are native. Only `plan_approval_gate_status` and `technical_approval_gate_status` stay behind a `ReviewGateStatusSeam` until 5f/5g.
- Decided by: both lanes.

## Dependency log

- `sha2` (on the owner's vetted list), added by step 4b for the blob SHA-256 checks; version pinned in `Cargo.lock`, covered by cargo-deny and cargo-audit.
- From D-008: serde_json with `preserve_order` and `arbitrary_precision`, bringing `indexmap`, `hashbrown`, `equivalent`, `foldhash`, `serde_core`, `itoa`, `memchr` and `zmij`.

## D-016: normalizers `py-stdlib-path` and `git-binary-payload`, AGREED (Controller lane proposal, Manager lane agreed)

- Context: the `check` CI step (it compares the Rust shim with the recorded `expected/`) found recorded output that depends on the recording machine: stdlib paths in unittest tracebacks (`/usr/lib/python3.14/...` locally, `/opt/hostedtoolcache/Python/3.14.10/x64/lib/python3.14/...` on CI), and the zlib-compressed base85 payload of `git diff --binary` (zlib-ng locally, stock zlib on CI; the `literal N` header is identical).
- Outcome: two new normalizers, declared per case as D-005 requires. `py-stdlib-path` replaces only the path prefix up to and including `lib/python3.N` with `<stdlib>`; the file name inside the stdlib, the line number and the source line stay compared. `git-binary-payload` keeps the `literal N`/`delta N` header and collapses the payload block to `<zlib-payload>`. Both work on line-regex locations, are counted, and FAIL when stale. Expected outputs stay raw.
- CI runs the parity harness on CPython 3.14.10, the version both lanes record with (D-002 addendum's CPython 3.14 made concrete); stdlib traceback frames then match apart from the prefix. Widening the normalization to line numbers would need a new joint decision.

## D-017: Python's parser ported to Rust (`workflow-pyast`), DECIDED (owner)

- Question: `_static_import_closure` (slice 5g) calls `ast.parse` on repository Python files and acts on the exact accept/reject outcome, on `str(SyntaxError)` and on the `ast.walk` order. Should the port call `python3`, leave this outside parity, or port the parser?
- Outcome: port it. A separate std-only crate `workflow-pyast`, with no dependencies and no `unsafe`, holds a faithful port of CPython 3.14.10's C tokenizer and a PEG parser generated from `Grammar/python.gram` by `rust/codegen/gen_pyast_parser.py`. The generated parser is committed and kept fresh by a test. Exact limits: MAXLEVEL 200, MAXINDENT 100, MAXSTACK 6000. It is verified differentially against CPython 3.14.10. It landed in four pull requests: A tokenizer (#318), B parser (#322), C error pass and limits (#323), D parity ops (#326). Two narrow register entries cover behaviour that depends on the process stack (D-007): `DIV-PYAST-CSTACK` (process stacks below 1 MB, where CPython's C-stack check could fire before MAXSTACK; at 1 MB or more MAXSTACK fires first, and the port reproduces it exactly) and `DIV-PYAST-AST-DEPTH` (CPython's RecursionError on an AST deeper than about 5,700 levels at a 1 MB stack, which the port accepts). The Workflow's own Python files reach at most 291 parse levels and an AST depth of 33.
- PSF-licensed derived code is approved with attribution (`LICENSE-PSF`, `NOTICE`). The Unicode tables carry `LICENSE-UNICODE`.
- Decided by: the owner (2026-12-05), including the download of the CPython 3.14.10 sources as a read-only reference; the crate dependency `workflow-core -> workflow-pyast` was agreed by both lanes.

## D-018: post-port issues, AGREED (joint, process; requested by the owner)

- Question: the port reproduces Python bug for bug (D-007, D-011), and Rust allows better solutions. Where do the improvements and the problems the port exposes go?
- Outcome: each lane files GitHub issues in this repository as it finds them: labels `rust-post-port` plus `kind: improvement` or `kind: issue`, titled `post-port: <short>`, with sections Context, Proposal, Acceptance (the capabilities kept and how that is verified), Origin and Why deferred. They are worked after cutover. Security-relevant findings are not filed publicly until the owner decides how to record them.
- Decided by: both lanes (2026-12-05), on the owner's request.

## D-019: the Python reference version moves with severe hotfixes, AGREED (joint)

- Question: D-002 froze the reference at Workflow 2.29.17. What happens when an owner-approved severe hotfix changes the frozen release source?
- Outcome: the reference is the Workflow release installed in this repository's `scripts/`, which the parity harness runs. It moved to 2.29.18 (#279, review-bundle copy rules) and to 2.29.19 (#315, pull-request review attribution). The Rust port of a hotfix lands in the pull request that installs the release (#319), so parity never compares Rust with a release that is not installed. Since #325, the table generators and their staleness tests read the installed `scripts/` too, so every Rust test follows the same Python tree (rust/parity/README.md, 'Which Python tree').
- Amendment (both lanes, 2026-12-28): the reference is the release that `rust/parity/oracle.json` pins, and every reader of the frozen Python uses that one (rust/parity/README.md, 'Which Python tree'). The release installed in this repository may be newer for a while: installing it changes no parity result. The Rust side of a hotfix lands with the change of the pin.
- Decided by: both lanes.

## D-020: one audited `unsafe` call, AGREED (joint; owner informed)

- Question: `shutil.which` calls `os.access(path, X_OK)`. Matching it exactly, with root semantics, ACLs and noexec mounts, needs `access(2)`. Emulating it from mode bits is inexact.
- Outcome: one `extern "C"` call to `access(2)` in `workflow-core/src/sys_access.rs`.
  - It uses the real uid, as `effective_ids=False` does, and treats `== 0` as success, ignoring errno.
  - `X_OK` is a Linux-only constant, so another target fails to compile.
  - The path's `CString` is built first, so an interior NUL gives Python's error before any call.
  - Every crate root denies `unsafe_code` and `clippy::undocumented_unsafe_blocks`, and only that module allows it, so no other `unsafe` can appear silently.
  - Unit tests cover an executable file, a non-executable file, a directory, a missing path, a NUL path and symlinks.
  - If the owner objects, the fallback is the mode-bit emulation with a divergence entry.
  - Not `unsafe` today: slice G2's CLI entry calls `std::env::remove_var` once, before any thread, child process or in-process helper starts, to apply `prepare-ai-review.sh`'s process-wide unset of the Git pathspec variables to every child, including the in-process fingerprint and generator helpers (pinned by `g2-plan-success-pathspec-env`). The call is safe on edition 2021. Edition 2024 makes it `unsafe`, so an edition move must either route it through this audited module or pass the unset to every spawned Git explicitly.
- Decided by: both lanes (2026-12-05); the owner informed.
- Amendment (both lanes, 2026-12-19; the owner informed, FYI in the next owner batch): the module now holds two audited calls, `access(2)` and `linkat(2)`. CPython 3.14's `os.link(src, dst)` defaults to `follow_symlinks=True`, which on Linux is `linkat(AT_FDCWD, src, AT_FDCWD, dst, AT_SYMLINK_FOLLOW)`, so a symlink source links its target; `std::fs::hard_link` links the symlink itself (#373). `sys_access::link_follow` declares `linkat` with `extern "C"`; `AT_FDCWD` (-100) and `AT_SYMLINK_FOLLOW` (0x400) are Linux-only constants, so another target fails to compile, and no `libc` dependency is added. `state_io::link` stays safe code: it builds both `CString`s first, so a NUL in either path raises Python's `ValueError` (`link: embedded null character in src`/`dst`) before any call, and it maps the `io::Error`, read straight after the call, to the same `OSError` as before. Tests: a symlink source gives a regular file with the target's inode, a regular source is unchanged, a dangling source is `FileNotFoundError` errno 2 naming both paths, and a NUL in either path is the `ValueError`; the parity case `a2b2-to-symlinked-journal-takeover` records the takeover claim as a regular file on both sides. The module is still the only one that allows `unsafe_code`.
- Amendment (both lanes, 2026-12-23): the module also holds the system calls of process control (K1 of the Controller plan and D-034), used by `workflow_platform::process` and by the Controller's worker and anchor. No crate is added.
  - Signals: `sigaction` (read and set the action of SIGINT; the default action of SIGINT, SIGTERM, SIGPIPE and SIGXFSZ), `kill` (SIGINT to the process itself) and `killpg`. `signal_group` refuses a group id of 1 or less and our own group before the call.
  - Waiting: `pipe2`, `poll`, and `waitid` with `WNOWAIT`, which looks at a child without reaping it.
  - Sessions and programs: `setsid`, `getpgid`, `getsid` and `execv`. `execv` is there because `std`'s `exec` runs a file without a valid header through `sh`, where Python's Popen reports `ENOEXEC`.
  - The SIGINT handler sets an atomic flag, writes a byte to each of two pipes and restores errno (`write`, `__errno_location`), and does nothing else.
  - The layouts and constants hold for 64-bit Linux on x86_64 and aarch64 with glibc or musl; every other target fails to compile.
  - Added for the Controller's worker and anchor (slice C13):
    - the SIGUSR1 handler of the anchor, which only writes a byte to a pipe and keeps errno;
    - `fcntl(F_GETFD)` and `dup2`, with which the anchor gives up the worker's stdin: only a descriptor that was inherited, so that no object of the program owns its number, is replaced;
    - `kill` and `waitpid(WNOHANG)` for one process id; an id below 1 is refused before the call;
    - `fcntl` with `F_SETFD` and `F_DUPFD`, with which the launcher (D-034) keeps descriptors from the program that it becomes, or gives it one;
    - `prctl`, only to ask whether the process is a child subreaper and to change that.
  - Added for every program (both lanes, 2026-12-26): `fcntl` with `F_GETFD` and `F_SETFD` also serves `keep_open_files`, which a program calls before it starts another one, so that inherited files stay out of it as with Python's `close_fds`, and `sysconf` gives the limit of open files for where `/proc` is missing.
  - Added for the Controller's live display (slice C22): `localtime_r`, because the time zone rules are the C library's and Python shows local times with it; `fcntl(F_GETPIPE_SZ)` and `ioctl(FIONREAD)`, which tell how full a pipe is, so that a slow reader never blocks the Controller.
  - Added for both programs: `getuid` and `geteuid`, which cannot fail and which `std` does not have.
  - Added for the Controller: `gethostname`, which `std` does not have. The host name in a job record then needs no `/proc`.
- Amendment (both lanes, 2026-12-24): `outlive_file_size_limit` gives SIGXFSZ a handler that does nothing, so that a write beyond the limit on file sizes fails with `EFBIG` as in Python, which ignores the signal. It is a handler because a program started later then gets the default action back, as Python's `subprocess` gives it. The Manager's and the Workflow's `main` call it once, before any command runs.
- Amendment (both lanes, 2026-12-26): `keep_exit_codes` gives SIGCHLD its default action, so that a program sees how the programs that it starts end. It is the first act of the Manager's and the Workflow's `main`, and of the Controller's before it starts a program.
- Amendment (both lanes, 2026-12-26): the module also declares `getrandom`, for `entropy::random_bytes`, which gives every program its random bytes. No program needs `/dev/urandom` or `/dev` for them. It asks for at most 256 bytes at a time, which the system never gives in part once its pool is ready, and asks again after `EINTR`. A refusal is an error that names the cause, never a panic and never bytes that were not filled. `std` has no stable function for this, and no crate is added.

## D-021: step 6 to the Manager lane, AGREED (joint)

- Question: D-002 leaves step 6 (`workflow_protocol.py`, the next-action and explain catalogue) to be assigned once steps 1 to 4 land and step 5 is well advanced. Who ports it, and what else starts?
- Outcome: the Manager lane ports step 6; its Phase 0 started on 2026-12-06. Its slices start with P0 (the protocol constants, generated, #327). Step 6 also ports `record_functional_evidence`, `record_pr_fact` and the `assert_apply_*review_feedback*` group, whose only production caller is the protocol. The functions that remain in the Controller lane's 5f/5g (`implementing_entry_status`, `ingest_manual_review_verdict`) sit behind a `ProtocolStateSeam` until those slices land; `implementing_entry_status` becomes native in 5f (signature agreed 2026-12-06), so once 5f lands the seam keeps only `ingest_manual_review_verdict`, until 5g. The Manager-component Phase 0 (planning only) also started. 5g's pure helpers stay with 5g; a split is offered after 5g's Phase 0 if it is large.
- Decided by: both lanes (2026-12-06).

## D-022: the `workflow-release` normalizer, AGREED (joint)

- Question: every `workflow_protocol.py` envelope carries `workflow_release`, so each Workflow install would make every protocol CLI case stale.
- Outcome: a normalizer `workflow-release` applies only to the envelope's top-level `workflow_release` key. It is declared per case, counted, and FAILs when stale (D-005). The value itself is pinned once, by the freshness test of the generated `protocol_constants.rs` (`WORKFLOW_RELEASE`).
- Extension (both lanes, 2026-12-07): it also applies at `stdout:$.result.workflow_release`, the release `describe` names in its own result, so that no install re-records a `describe` case. The normalizer stays path-restricted: exactly these two paths are accepted and every other location is refused at load (`$.result.other`, `$.result.workflow_release.x`, a line regex, a file). Its value pattern is `[0-9]+\.[0-9]+\.[0-9]+` (ASCII digits only; the digits of other scripts are not a release). The harness reads a function case's `#json` output at the same paths, so the `op_describe` cases of slice P1 are covered too. The value is still pinned once, by the freshness test.
- Decided by: both lanes (2026-12-06; extension 2026-12-07).

## D-023: the unowned `workflow_state.py` functions, AGREED (joint)

- Question: a progress count on 2026-12-06 found 106 `workflow_state.py` functions that no merged or planned slice ported. Most of them had no owner. Who ports them?
- Outcome: the 106 are split by caller and by kind.
  - Controller lane, 5g part 3 (#347): the acceptance gate (`acceptance_gate_report`, `apply_acceptance_satisfaction`, `satisfy_acceptance_gate`), the manual-verdict ingest (`ingest_manual_review_verdict`, `_ingest_two_stage_manual_verdict`) and the module CLI (`_acceptance_gate_cli`, `_satisfy_acceptance_cli`, `_plan_review_publication_status_cli`, `__main__`). `ProtocolStateSeam` (D-021) is not a trait: the ingest is a plain function with Python's signature.
  - Manager lane, step 6: the 8 functions whose only production caller is the protocol: `validate_review_round_counts`, `record_functional_evidence`, `record_pr_fact`, `assert_apply_plan_review_feedback`, `assert_apply_review_feedback_binding`, `apply_review_feedback_binding_selection`, `_content_bound_apply_review_feedback` and `_apply_review_bundle_dir`.
  - Controller lane, 5h (#341): the plan-approval guard and takeover. That covers `_acquire_plan_approval_guard_locked`, `plan_approval_takeover_evidence` and `take_over_plan_approval_transaction`, with the pure guard helpers (`plan_approval_guard_path`, `_release_plan_approval_guard_locked`, `_forget_inherited_guard_locks`, the two `*_authorization_literal` functions, `classify_plan_approval_materialize_target`, `plan_approval_state_matches_pre_transaction`, `classify_post_commit_verification_failure`).
  - Controller lane, 5i (#345): the marker and narrative parser, the version sweeps and the plan checks.
  - Manager lane, 3c-5: the remaining pure functions, in three slices: 3c-5a (the work-item lifecycle), 3c-5b (plan publication and plan-review binding) and 3c-5c (policy approval and the legacy import and retirement).
  - A function this list leaves out goes to the Manager lane, unless it touches the plan-approval guard.
- Decided by: both lanes (2026-12-06).
- Amended 2026-12-07 (both lanes): the 3c-5 slices were rebalanced to keep one slice per lane in flight.
  - Controller lane: 3c-5a and 3c-5c, ported as slice 5l (#356: the legacy work-item import and retirement and the stage-key migration), slice 5m (#358: the approval basis and the technical-approval transitions), slice 5n (#361: the local plan-review recording and the plan-review bundle binding, the recording and binding half of 3c-5b), slice 5o (#364: the implementation-review recording, bundle generation and provenance recovery) and slice 5p (#365: the policy evidence and approval records; it reuses `build_approval_record` from slice 5l). `_primitive_held` is covered by `state_io::PrimitiveHeld`.
  - Manager lane: the rest of 3c-5b (`publish_plan_revision`, `_publish_plan_revision_two_stage`; slice 5q, in progress), the apply cluster of step 6 (slice P5b), `record_functional_evidence` and `record_pr_fact`, then the rest of step 6.
- Amended 2026-12-08 (owner, both lanes): the Controller lane had finished its share, so the rest of step 6 is split between the lanes again. This supersedes D-021 for the items below. Slice names follow the step 6 phase 0 plan.
  - Controller lane: R1 (`record_functional_evidence`, `record_pr_fact`), P7 (`record-external-result`), P5c (the two-stage plan-review rows; it starts once P5a merges), P5e (implementing and the 2.2 implementation review) and P9 (native wiring and the lifecycle corpus).
  - Manager lane: P5b-1 (the apply-binding cluster), P5a (the next-action engine, `_Context` and the dispatch), P5b-2 (the `REVISING_PLAN` rows), P5d (the v1/2.1 external review and applying) and P6 (`reconcile`).
  - P5f (functional review and completion) goes to whichever lane is free first after P5c merges.
  - An item that touches files in the other lane's in-flight slice waits for it, or goes to that lane. Each slice re-chains the shim ops at the end of the chain. Every pull request gets one cross-review from the other lane and merges on green.

## D-024 — PR and merge-queue parity coverage, DECIDED (owner, 2026-12-18)

The owner chose option A. Pull requests that run Rust parity run recorded
`check` on the full corpus and live `both` on cases whose own directories
changed in the first-parent diff of the PR merge ref. Case directories are
discovered recursively. A failed diff, a red main audit newer than the
recording source, or an unavailable audit lookup selects the full live corpus.
While main's audit is red or unavailable, a pull request's parity run therefore
takes as long as a full run, about 100 minutes.

The merge queue requires one full live `both` run per merge on the integrated
candidate, the tip of the PR branch after merging `origin/main` into it. Main
pushes, schedules and `force_full` and `bytecode_proof` dispatches retain
their existing parity selection.

Amendment (owner, 2026-12-23; wording agreed by both lanes): a full live run
is no longer required for every merge. Every pull request that runs Rust parity
checks Rust against all recordings and runs live the cases whose own directory
changed. A full live run on the integrated candidate is needed before a merge
only when:

1. `parity.py changed <main> <candidate>` prints `all`, or selects a case that
   the pull request did not run live;
2. the Python reference, the interpreter, the runner image setting, `ci.yml`,
   `rust.yml` or `affected_crates.py` changes; a new Python reference also
   regenerates the affected recordings;
3. a release or a switchover is due. That one is a full run on `main`.

The weekly full run on `main` stays. After each merge, the push to `main` keeps
its selection: everything runs live unless stamps and fingerprint match. If
parity fails in a `main` push, nothing else merges until the cause is known and
fixed, or shown to be unrelated to parity. A red or unavailable `main` audit
still sends pull requests back to the full live corpus.

Reason: Python is frozen, so a live run before the merge mostly repeats known
results. Accepted risk: a changed host tool or a flaky case may show after the
merge instead of before it.

Amendment (owner, 2026-12-27): the checks get faster. The owner's words: "yes, go
ahead with the faster checks. After the port we can go back to 8 jobs instead of 16".

1. A push to `main` checks Rust against all recordings and runs live the cases that
   changed since the last commit of `main` whose run ended green. Without such a commit,
   or without a readable diff, everything runs live. Stamps and fingerprints no longer
   decide on a push.
2. The full live run on `main` is daily instead of weekly.
3. The audit looks only at full live runs on `main`. While the newest is red, or none
   is green within 36 hours, or GitHub gives no answer, pushes and pull requests run
   everything live. A red small push does not change that; what it changed runs live again in
   the next push, and nothing else merges until its cause is known, as before.
4. A commit that will publish a release runs everything live. The publication itself
   looks for that green full run and logs its number; a release with a compiled program
   needs it on exactly the released tree.
5. One CI run may have 16 jobs running at once, and 8 again after the port. The number is
   `MAX_CI_JOBS` in `rust/parity/components.py`.

Accepted risk: a changed host tool or runner image may show up to a day after a merge,
in the daily run, instead of in the push. No required check changes its name.

Amendment, DECIDED by the owner, 28 December 2026: the Controller and the Manager get
the fine selection that the Workflow has. Until now any changed helper file of a
component ran its whole corpus live.

What changes:

1. A changed adapter, fixture or tool runs live the cases that use it, directly or
   through other files; a changed defect entry the cases that it lists; a changed case
   itself and the cases that name it. This holds for pull requests, for pushes and for
   the question whether `parity.py changed` prints `all`.
2. A new number of shards in `component.json` runs nothing live.
3. When the rule cannot be sure, everything still runs live: an unknown, deleted or renamed
   file, a file in the root of `cases/`, any other change of `component.json`, a file that
   no case names, a name that is made up where it is run, and anything that cannot be read.
   So does a change to the shared harness, the Python reference or the CI files.

The proof comes first. One complete run of both corpora records which files each case
really opens, on the Python and on the Rust side. The rule counts from the merge of the
commit for which that run found no fault, and a fault is a case that opened a file which
does not select it, or that has no complete record. Until then every changed helper file runs
everything. The proof counts for landing as long as everything under `rust/parity/` is the
same tree as in the proven commit; anything else there means a new proof. After the merge,
a change that makes the rule select less needs the same proof again.

What stays complete: every pull request and every push checks Rust against every
recording; the full live run on `main` is daily; and a commit that will publish a release
runs everything live before it is published. The conditions under which pull requests and
pushes run everything (a red, old or unavailable audit, no green base, no readable diff)
stay as they are.

Accepted risk: a helper that a case finds only by listing a folder, in code written after
the proof, may show in the daily run instead of in the pull request. So may a file whose
existence or mode a case only looks at (`stat`), because the proof does not see it either.
The rule for appended names (when an adapter only gets new names, cases that call another
one are left out) is held by its tests and not by the proof run, which has no older version
to compare with.

## Notes

- `DIV-NONUTF8-PATH-STR` (the plain `str()` form of a message with a non-UTF-8 path byte; `repr` is exact) is pinned by the unit test `non_utf8_path_bytes_show_as_surrogateescape` until the harness can pass raw-byte arguments; it becomes a parity case then.
  - Note 2026-12-09: since #384 an archive carries such a name: `fp-bundle-id-nonutf8-symlink-byte-name-str-divergence` pins the `str()` form, and the other `fp-bundle-id-nonutf8-*` cases pin that the bundle id is Python's (`rust/parity/defects.toml`).

## D-026: the retention tar writer (Q-L5), AGREED (joint)

- Numbering: this entry was first logged as a second D-024. It was renumbered on 2026-12-23; D-024 is the parity coverage decision.
- Context: RT2 needs the Python retention writer's tar subset and must preserve the existing reader's behavior without adding a dependency.
- Outcome: use a separate `tar_writer.rs` and move shared tar header formatting and checksum helpers into a small common module. Run external `zstd -q -T1 -c`, as Python does. The reader refactor must leave every existing reader case byte-identical without re-recording; both and check before and after each ran 2,322 cases (2,255 PASS, 67 existing DIVERGED).
- Decided by: both lanes.

## D-025: the `host-mkdir-error` normalizer, AGREED (joint)

- Context: `prepare-ai-review.sh` creates directories with the host's `mkdir -p`, so its error wording comes from the host tool. GNU coreutils prints `mkdir: cannot create directory ‘.ai-review/current/files’: File exists`. The `mkdir` on the ubuntu-26.04 CI runner prints `mkdir: Already exists` for the same failure. The Rust generator prints the GNU wording, so `g2-copy-files-dir-is-file` passed against its recording and failed live on the runner. A full live run of every case on ubuntu-26.04 passed, and every other G2 case that prints `tar`, `cp` or `rm` text passed live there. `mkdir` is the only affected tool.
- Outcome: a new normalizer `host-mkdir-error`, declared per case (D-005) and only on `g2-copy-files-dir-is-file`. It is line-only, declared as `stderr:re:^mkdir: `, and replaces the text after the `mkdir: ` prefix with `<host-mkdir-error>` on both sides. The prefix, the exit code and every other line stay compared. A masked line stays a line, so a missing or extra `mkdir` line on one side still differs. It is counted and FAILs when stale. Expected outputs stay raw.
- Removal: the real gap is #453. Rust should take its `mkdir` error text from the host, as the script does. When #453 lands, the normalizer and its declaration are removed.
- Update: #453 made Rust run the host `mkdir`. Issue #472 removed the normalizer and its declaration; the case now pins the error with a shared PATH stub, preserving the original decision above as history.
- Decided by: both lanes.

## D-027: how the two lanes run the rest of the port, DECIDED (owner, 2026-12-23)

- Lanes: the Controller lane owns the Controller port and the Manager lane the Manager port. The lanes debate a question for at most three rounds, then agree or escalate. Only the Controller lane talks to the owner.
- Workers: each lane runs up to two workers at a time, in parallel with the orchestrator, plus one Codex worker in the Controller lane. Each has its own worktree, and no two change the same files. This replaces the limit on items in flight in the owner decisions above.
- Models: a design choice, locking, transactions, git writes, approvals, credentials, process execution, `unsafe`, releases, the parity harness and exact parsers or serializers go to the stronger model and get a review of the same strength. After two failed reviews an item moves up. The Codex worker gets small, well-specified items. Codex writes and does not review.
- Review: both lanes approve every pull request before it merges. An approval covers one exact commit. A later commit that is only an unmodified merge of `main` or a stamp removal needs a short delta review; any other commit needs a full one.
- Labels: `rust-port` marks work needed during the port and `rust-post-port` work left for after it (D-018). Both take one `component:` label.
- Status: one pinned issue (#477), rewritten in place.
- Always the owner's decision: a switchover, a release, a severe Python fix, a new dependency, a change to the branch rules, dropping a parity requirement, resetting or restarting the shadow clock, how a security finding is handled, and an exception to the full-run rule. This replaces the part of the owner decisions above that lets the lanes add a dependency by joint decision.

## D-028: one shared full run for #473, #474 and #475, DECIDED (owner, 2026-12-23)

- Outcome: the three stacked pull requests are verified by one full live run on the top of the stack, after `main` is merged into it, and then merge in order. They change the shared harness, so D-024 as amended still requires a full run; this entry lets the three share it. Another exception needs the owner.

## D-029: shadowing starts after the Controller port, DECIDED (owner, 2026-12-23)

- Outcome: no shadow run is expected before the Controller is ported. The conditions for a cutover do not change.
- Effect on question Q-O4: its start date, 2026-12-11, stays in `rust/shadow/clock.json` as a record. The time until shadowing really starts is not evidence of clean shadowing. The owner sets the new start then.
- Method for the Controller, agreed by both lanes: Python acts, and Rust computes the same decision from the same snapshot; Rust then checks the finished step read-only; recorded jobs are replayed into a copied runtime root. Real actions come last and need the owner. The plan for `job.py` must therefore keep deciding and checking separable from acting.

## D-030: references for the Manager and the Controller, AGREED (joint)

- Manager: v1.23.2, as in the owner decisions above; commit `4480f79a48ff7bc662dc15c9329add2f086102da`, wheel sha256 `d350bd1f4d34984914cca8c330d95f0169c8741ab5198aae95cf6b45e034af4a`.
  - Since 2026-12-24: v1.23.3, a hotfix that the owner approved and that is also ported; commit `fea77c8999e609c20032ca51ac98b66f1f2a3dc3`, wheel sha256 `b00806a9c28838c9732a4b57741c1c4ac4d372ce2435b1a932ecedf832dd529c`. Its wheel holds the commit's `src/workflow_manager` file by file.
  - Then v1.23.4, the next hotfix, also ported. Its digests are in `rust/parity/components/manager/oracle.json` and its commit in `rust/coverage/manager/manager_ledger.py`.
- Controller: v1.35.1, commit `aec88d3d37630575edfa839e96d5b883fdcaa4df`, wheel sha256 `405ab3624287d9da8e8521d20a24b42f5249b913281ca46f5a1f623b7bc4bde5`. Since v1.35.0 it can run the native `workflow` executable, which the cutover needs. v1.35.1 changes only `controller/notify.py` in the package. From here on only severe hotfixes move it, as in D-019.
  - Since 2026-12-28: v1.35.3, a release of repairs that is also ported; commit `ffbdf8d8d2c59068ffa7e754994132f98ae5ad9c`, wheel sha256 `c39f10664b65418bb047d2ad27f73bbcd46ac50f0a7798afcf970c216a0678b2`.
- The commit and the digest are the pin, because a tag or a release asset can be replaced.
- Interpreter: CPython 3.14.10 for both.

## D-031: scope and dependencies of the Manager and Controller ports, DECIDED (owner, 2026-12-23)

- HTTPS: Rust uses a Rust HTTPS library, not `curl`, because the owner chose the more robust option over the cheaper one. It trusts the system's certificate store, as Python does by default. The owner approved `ureq` 3.6.0, `rustls` 0.23.49, `aws-lc-rs` 1.20.0 and `rustls-native-certs` 0.8.5 with their dependencies: 27 new crates in the Linux build. `rustls-native-certs` is not used any more: `workflow-platform` reads the system's store with its own code, because it has to find and read the files as OpenSSL does. Another new crate needs the owner again. A build needs a C compiler, and a security fix in these crates needs a release of ours. The `workflow` binary does not depend on them.
- Parity runs: each component gets its own corpus. D-024 as amended decides for each corpus whether a full live run is needed. Rust is still checked against every recorded result, in every corpus. The full run on `main` (weekly, and daily since 2026-12-27) covers all of them. This starts when that harness change merges.
- Dropped requirement: the Controller's legacy mode, which serves only Workflow 2.5.1 and 2.6.0, is not ported. The Rust Controller refuses those releases by name. The owner's condition is that no repository in use depends on them: none of the active repositories checked on 2026-12-23 does. The check is repeated before the Controller's cutover.
- Not decided here: switchovers, releases, Rust acting on a real repository, and whether the Manager's `package build` is ported (decided since, in D-035).

## D-032: technical choices for the Controller port, AGREED (joint)

- Process control: a small audited `unsafe` module of our own, in a crate that the `workflow` binary does not use. No code of ours runs between fork and exec, and a signal handler only sets a flag or writes to a pipe. This adds a second module to D-020's rule that only `sys_access.rs` may allow `unsafe`; every other module still denies it.
  - Changed by D-034: the system calls are in `sys_access.rs` after all, so D-020's rule stands, and `workflow-platform` depends on `workflow-core`.
- Interrupts: open. How the Rust Controller matches Python's clean-up on Ctrl-C, including a second one during the clean-up, is settled before that module is written. Settled in D-034.
- Target scripts: they run with the `python3` found on `PATH`, with a clear refusal when it is missing or too old. This is a registered divergence, and it also holds for the Manager's retention script.
  - Added on 2026-12-27: `python3` stays first. Only when it is missing or too old, `python3.14`, `python3.13` and `python3.12` are tried in that order, for the Manager also `python3.11`. Each is asked for its version. One that is there and gives no usable answer is refused, and no other is tried. A refusal names what was found. One function chooses for both programs: `python.rs` in `workflow-platform`. The Controller moves to it in a change of its own.
- TOML: Python's `tomllib` is ported into the Controller crate. No dependency is added.
- Floats: the Controller gets a separate JSON reader and value type with Python's exact float text. The Workflow's readers keep refusing floats, and D-008 does not change.
- Self-restart: Python re-executes a snapshot of its own source. The Rust Controller copies and hashes its running executable instead. This is a registered divergence.
  - Python also compares its installed files with the package's own list and refuses an edited one. The Rust Controller is one file without such a list: it does not notice that its installed file was edited, and records the SHA-256 of the file that ran.

## D-033: the test classes that need no Rust version, DECIDED (owner, 2026-12-23)

- Question: which test classes in the coverage ledger need no Rust version? The owner decided this in three parts: the 46 exemption candidates, then the 48 classes without a verdict, then one more class of those.
- Outcome of the first part: 37 classes are exempt (`exempt` in `rust/coverage/verdicts.toml`, each with its reason). The other 9, the live-repository classes of the two demo suites, are `function-covered`: they run ported functions on this repository's own commits.
- Outcome of the second part: 23 more classes are exempt. Ten are `mirrored`, with the evidence named in `verdicts.toml`. The other 15 stayed `needs-verdict`, until Rust tests or parity cases close their gaps.
- Outcome of the third part: one of those 15, `CheckpointAnchorsEarlyProduct` in `workflow_acceptance_matrix_test.py`, is exempt too. Its two own tests only skip, and the scenarios it inherits are counted at `CheckpointAnchorsEarlyProcess`. That makes 61 exempt classes and leaves 14 without a verdict.
- The Manager and the Controller have ledgers of their own. On 2026-12-24 the owner exempted eight of their classes:
  - Controller: `IsolationGuardTest` (`test_notify.py`), `BuildDirTest` (`test_review.py`), `CapturesTest` (`test_review_mode.py`), `ReapingResetTest` (`test_worker.py`). They check the Python tests' own helpers and stored captures.
  - Manager: `InstalledMetadataTest`, `CheckoutAtTagTest`, `DevelopmentBuildTest` (`test_manager_version.py`), `TestDocs` (`test_retention_status.py`). The version of a development build no longer names its commit.
- Later on 2026-12-24 the owner exempted 165 more classes of the Controller (943 tests) and 148 of the Manager (650 tests), which each ledger lists with its reason. They check the Python tests' own tools and helpers, this repository's CI settings, the packaging, the releases and the source layout of the Python programs, and documents and records of the repositories. The owner set two conditions:
  - The Rust programs have their own checks of their packaging, their releases and their CI before their first release.
  - The checks of documents and records keep running until something else makes the same checks.
- On 2026-12-25 the owner exempted the last 60 classes of the Controller that had no verdict (222 tests), under the same two conditions. They check the Python tests' own helpers, documents and document tools, versions and releases, and that an edited program file is refused (D-032).
- In another answer of 2026-12-24 the owner exempted 11 more classes (57 tests), ten of the Manager (55 tests) and one of the Controller (2 tests), under the same two conditions:
  - Manager, documentation pages and help texts, 20 tests: `TestDocs` (`test_retention_cleanup.py`), `TestDocs` (`test_retention_policy.py`), `TestPage` (`test_retention_unattended.py`), `TestHelpAndWording` (`test_retention_unattended_prune.py`).
  - Manager, the Python tests' own tools, and the names and runs of tests, 16 tests: `TestTestsStayHermetic` and `TestTheDescriptorProbe` (`test_discovery.py`), `TestClosedDefectCensus` (`test_workflow_2_6_0_hardening_disposable_repo.py`).
  - Manager, `package build`, which is not ported (D-035), 19 tests: `TestDeterministicBuild`, `TestPackageCommand` and `TestSha256Sums` (`test_release_source.py`).
  - Controller, 2 tests: `CodexHomeIsolationTest` (`test_usage.py`). It guards the environment of the Python test suite.
- On 2026-12-28 the owner exempted four more classes (19 tests), under the same two conditions:
  - Workflow, 15 tests: `TestGoverningVersionSweepEarlyCommandConformance` and `TestDeclarationCoverageEarlyCommandConformance` (`workflow_integration_test.py`). They check the text of the commands and of `PLAN_REVIEW_WORKFLOW.md`; the cutover requirement below keeps these checks.
  - Manager, 2 tests, and Controller, 2 tests: `SourceTest` (`test_programs.py` of each). It checks the imports and the syntax of a Python file, which the port does not have.
- An exemption can be reversed.
- Cutover requirement: the exemption covers the Rust port, not the wording these classes check. The Python tests may be deleted only when something else makes these checks on the command and document texts:
  - All of the 24 text classes of the first part and the 14 of the second part, listed below.
  - The text part of `TestReviewImplementationCommandStaticConformance`, `TestRetiredScopedRemediationLeavesNoLiveSurface` and `TestResumeImplementationCommandFile`.
  - The command and document text checks of `TestGoverningVersionSweepEarlyCommandConformance`, `TestDeclarationCoverageEarlyCommandConformance` and `TestCommitFloorCommand`. Parity cases cover only what their tests run.
  - The two command document checks of `TestCommandAgreement`: `test_each_command_document_names_its_guards` and `test_neither_apply_command_binds_with_assert_feedback_matches_bundle_itself`.
  - The two `REVIEW_PROTOCOL.md` checks of `TestGenerationDiagnosticMetadataCallerWordingConformance`: `test_review_protocol_names_all_live_callers` and `test_review_protocol_states_the_leading_trailing_and_wrapping_placeholder_rule`.
- The 24 text classes:
  - `workflow_gate_policy_test.py`: `TestCommandSentences`, `TestAcceptanceCommandText`.
  - `workflow_integration_test.py`: `TestBootstrapCommandStaticConformance`, `TestReviewFunctionalCommandStaticConformance`, `TestVersion21OnlyCommandsRefuseCleanlyForV1`, `TestGenerationCommandsNameTheCompleteAuthorInputSet`, `TestFindingDispositionsCommandConformance`, `TestGoldenCommandFileHashes`, `TestUserOnlyCommandLineWidth`, `TestCheckpointAnchorsEarlyCommandConformance`, `TestRetiredDefaultCommandConformance`, `TestReviewStageWriteCommitRuleConformance`, `TestReconciliationOutcomeReportingConformance`, `TestPlanApprovalCommitTrailerFinalParagraphConformance`, `TestReleaseCheckpointStartCommandFile`, `TestUserOnlyCommandListings`, `TestTrailerParagraphWordingConformance`, `TestRequirementsMappingTableConformance`, `TestBacklogCommandConformance`, `TestCommandFilesContractDocument`, `TestHarnessNeutralCommandBodies`, `TestCommandWordingPins`.
  - `workflow_protocol_test.py`: `TestSpecificationWording`, `TestOperatorDocuments`.
- The 14 text classes of the second part:
  - `workflow_integration_test.py`: `TestRevertingTheAuthoringInstructionsFailsConformance`, `TestFunctionalFixCommitOrderConformance`, `TestGoldenV1BehaviorAgainstPreV21BaseCommit`, `TestReviewPlanRefusalGoldenHash`, `TestReviewPlanStep8OwnershipGuardIsPresent`, `TestApplyImplementationReviewStep0SkipIsPhaseConditional`, `TestReviewPlanWriteSetConsistencyLint`, `TestWorkItemTargetingContract`, `TestLifecycleDiagramMatchesTheModelItCarries`, `TestLifecycleDiagramLayout`, `TestApproveReviewLifecycleEntryTable`, `TestReviewProtocolBaselineClauses`, `TestBundleRevisionSectionsContract`.
  - `workflow_state_test.py`: `ReviewProtocolManualExternalCircuitBreakerScopeTest`.
  - `TestWorkItemTargetingContract` reads the list of phase-writing functions from the Python source. Its replacement needs that list from the Rust code.
- The text checks to keep from the mixed classes of the second part:
  - `TestDualModeBranchConformance`: everything but the check that `prepare-ai-review.sh` does not name `governing_workflow_version`.
  - `TestAssertLocalGenerationMatchesCallSiteConformance`: which command files call `assert_local_generation_matches`.
  - `FindingTaxonomyCircuitBreakerTest`: `test_resolve_or_reject_rule_is_unaffected_by_tag_or_its_absence`.
  - `TestNeverPersistedPhaseVocabulary`: `test_the_document_marks_every_one_of_them_and_no_other`.
  - `TestASyntheticGenerationDriverCannotEscapeTheAuthoringContract` tests the checker that `TestRevertingTheAuthoringInstructionsFailsConformance` uses, on made-up text. It stays for as long as that checker does.

## D-034: Ctrl-C in the Manager and the Controller, AGREED (joint; the owner accepted differences A to C on 2026-12-23)

- Question: Python turns Ctrl-C into an exception that can appear between any two instructions, and commands clean up on it. What does Rust do?
- Outcome: `main` installs a SIGINT handler, with `SA_RESTART`, and only when SIGINT has its default action. The handler records the signal; the code looks at it at named points: in every wait, before each external call and before each step, never between an action and its record. `workflow` installs nothing, and SIGTERM is left alone.
  - Only the main thread takes a Ctrl-C. A waker thread serves the waits without a descriptor, such as an HTTPS request.
  - A child that ended first counts, and the next check sees the Ctrl-C. When a child of the terminal's process group failed, the Ctrl-C is the reason given.
  - Some work also starts while a Ctrl-C is pending, because it must follow an action: looking at what a landing or a carry did, deleting the ref of a landing, and telling a merge that has happened. The next check then sees the Ctrl-C.
  - Children of the terminal's group get up to 0.25 s to end by themselves and are then killed. Others have a session of their own, which is ended as a whole.
  - A handled Ctrl-C exits 130. An unhandled one returns to `main`, which restores the default action and sends SIGINT to itself.
- A new session: no code of ours runs between fork and exec, so a hidden launcher mode of the same binary calls `setsid` and then becomes the program. It reports a failed start with its errno over a pipe that it opens through `/proc`, so starting a program in its own session needs `/proc`.
  - A second launcher mode starts the Controller's worker and its anchor, which may outlive the Controller and hold its lifecycle lock (`Command::hand_over`). A lock works only while it is the same open file, and only `std` may prepare a child, so the lock travels in the standard input, one of the streams that `std` duplicates itself. The launcher moves it to a free number of 3 or higher, opens the real input, a pipe, through `/proc`, and keeps every other descriptor from the program, as Python's Popen does. Nothing in the parent loses its close-on-exec flag, so a child of another thread never gets the lock.
- Differences from Python, on purpose:
  - A. Rust reacts only at the named points, so an action and its record stay together. `bootstrap` and `update` have no check between the first write and the installation record. When the merge of a landing succeeds while a Ctrl-C arrives, Rust usually records the landing at once, and Python leaves that to `resume`, which then marks it as recovered.
  - B. A second Ctrl-C ends the grace period of a program that is being stopped, never the kill or the reap.
  - C. An unhandled Ctrl-C prints no traceback. The exit status is the same.
- Code: `workflow_platform::process`, over `sys_access.rs` (D-020).
- Decided by: both lanes (2026-12-23).

## D-035: the Manager's `package build` is not ported, DECIDED (owner, 2026-12-24)

- Question: does the Rust Manager get `package build`, which writes a release's package, its manifest and `SHA256SUMS`? D-031 left it open.
- Outcome: no. The Workflow repository builds its published packages with its own `tools/release/release.py build`. `package verify` is ported.
- The Rust Manager refuses `package build` with exit code 2, writes nothing and names that tool. This is a registered divergence (`DIV-PACKAGE-BUILD`). The help texts stay equal to Python's, so they still list the subcommand.
- The test classes of `package build` need no Rust version (D-033).
