# Rust port: decision log

> For: the two orchestrator lanes and the owner. Decisions of the Rust port of the Workflow, the Workflow Manager and the Workflow Controller. Last checked with: Workflow 2.29.17.

One entry per decision: id, question, both positions, outcome and who decided. Tiers: **JOINT** (both lanes agree), **AREA OWNER** (decided inside one lane's area, logged, the other lane may challenge) and **ESCALATE** (after 3 rounds without agreement; only the Controller lane sends the owner the escalation). The owner's standing decisions are in the first section.

## Owner decisions (settled)

- One Cargo workspace in this repository for the whole port; proposed crates `workflow-core` (library), `workflow` (CLI), `workflow-manager`, `workflow-controller`. Whether to split into the proper repositories is decided at cutover.
- The Python Workflow, Manager and Controller are frozen except for a SEVERE defect (data loss, security, a wrong merge or release): that gets a Python hotfix that is also ported. Every other defect goes to the defect register and is fixed only in Rust after cutover. Rust matches the frozen Python bug for bug until then; Workflow 2.29.17 and Manager 1.23.2 are the reference.
- Pull requests run the tests of the changed crates and their dependents (from the `cargo metadata` graph); main always runs the full suite. Independent versions and tags per component; a `workflow-core` change releases every binary that embeds it. x86_64 Linux only. Dependencies: serde_json, sha2, clap and regex, nothing else without a joint decision; pinned lockfile, cargo-deny and cargo-audit in CI.
- Cutover per component (core and Workflow, then the Manager, then the Controller), each needing byte-identical corpus parity (except defect-register entries), passing goldens, every Python test module covered, at least 4 weeks and 10 items in shadow mode with zero unexplained differences, PR CI under 20 minutes, and the previous Python release installable for one cycle.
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
  - serde_json's recursion limit is below Python's (about 1000): a state nesting more than 127 containers (serde_json's 128 counts the scalar level) is refused with a named error (`NestingTooDeep`) and pinned by a divergence case (D-007, D-009). Through the parity shim the usable depth is 125, because the request wraps the state in two containers; this is a shim artifact, not a behaviour of `parse_state`. The 4301-digit refusal matches Python and is a Rust unit test, not a divergence.
- Decided by: both lanes.

## D-009: deliberate divergences in the parity harness, AGREED (round 2, joint)

- Question: D-007 pins a divergence outside the parity domain with a defect-register entry and a parity case, but the harness's `defect` field means "Rust reproduces the recorded Python output", so a deliberate divergence (D-006, the D-008 refusals) had no way to pass.
- Outcome: the defect register has two entry kinds, `reproduce` (the default: Rust must reproduce the recorded Python output) and `divergence`. A divergence case keeps both sides pinned: `check` and `both` compare the Python side against `expected/` (a change in the frozen Python is still caught) and the Rust side against a committed `expected-rust/` directory in the same format; the report prints `DIVERGED <id>` with a count, never a silent PASS. The harness refuses a divergence case without `expected-rust/`, a divergence entry whose description cites no decision id (D-0xx), and a divergence id used by a `reproduce` case or the other way round. Divergence cases are the cases listed for the owner at cutover (D-007).
- Implementation: the Controller lane (the harness's area owner), in a small follow-up pull request after the parity harness lands.
- Decided by: both lanes (proposal: Manager lane).

## D-010: the state reader on a corrupt or non-UTF-8 state file, SUPERSEDED by D-011

- Question: Python's state reader raises `CorruptJsonError` with `f"{path}: {exc}"`, embedding the json decoder's own wording and line/column numbers, and a raw `UnicodeDecodeError` on bytes that are not UTF-8; reproducing every decoder message would mean emulating Python's json decoder.
- Outcome: a corrupt or non-UTF-8 state file arises only from a hand edit, never through Workflow commands, so it is outside the parity domain (D-007). Rust raises the same exception class with its own message, pinned by the divergence entries `DIV-CORRUPT-STATE` and `DIV-STATE-NOT-UTF8`. Every other reader path is byte-identical: a valid state, an absent file, a directory at the path, an integer over 4300 digits, and an empty or whitespace-only file or a leading byte-order mark (Python's exact "Expecting value: line L column C (char K)" and BOM messages, including the newline translation `read_text()` applies first).
- Decided by: the Manager lane (area owner); the Controller lane accepted it.

## D-011: one Python-exact JSON reader, DECIDED (Manager lane, area owner of JSON and the state; accepted by the Controller lane)

- Question: step 4b brought `pyjson`, a reader reproducing `json.loads` including `JSONDecodeError`'s text and position, next to step 1's serde_json-based `parse_state`. Keep two readers, drop `pyjson` and treat corrupt committed JSON as a divergence, or make `pyjson` the only reader?
- Facts: `workflow_state.py` parses 33 JSON inputs; several are files an agent writes during normal Workflow use (the plan registry and mapping, read from the worktree and from commits; dispositions; the gate policy; journals). A malformed one (a trailing comma) is an input produced through Workflow commands, and the decoder message reaches the agent, which fixes the file from it.
- Outcome: corrupt JSON is inside the parity domain. `pyjson` is the single JSON reader of `workflow-core` and builds the D-008 ordered serde_json value; `json::parse_state` and the state reader move onto it (a consolidation by the Manager lane after step 4b lands) and apply the state rules on its result: the float refusal (`DIV-FLOAT`) and the lone-surrogate refusal (`DIV-LONE-SURROGATE`) stay, because the value cannot reproduce Python's float output or hold a lone surrogate; `DIV-NESTING` is retired if `pyjson` reproduces Python's nesting behaviour. D-010 is superseded: `DIV-CORRUPT-STATE` and `DIV-STATE-NOT-UTF8` are retired and replaced by exact parity (the `read_text()` `UnicodeDecodeError` text comes from `pyfmt`'s strict UTF-8 error texts).
- Decided by: the Manager lane (area owner); the Controller lane accepted it.

## Dependency log

- `sha2` (on the owner's vetted list), added by step 4b for the blob SHA-256 checks; version pinned in `Cargo.lock`, covered by cargo-deny and cargo-audit.
- From D-008: serde_json with `preserve_order` and `arbitrary_precision`, bringing `indexmap`, `hashbrown`, `equivalent`, `foldhash`, `serde_core`, `itoa`, `memchr` and `zmij`.

## Notes

- `DIV-NONUTF8-PATH-STR` (the plain `str()` form of a message with a non-UTF-8 path byte; `repr` is exact) is pinned by the unit test `non_utf8_path_bytes_show_as_surrogateescape` until the harness can pass raw-byte arguments; it becomes a parity case then.
