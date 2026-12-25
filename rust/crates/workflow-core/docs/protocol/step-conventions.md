# The step conventions of the `workflow` command line

> Written by slice A2a; frozen once A2a lands. Every later step slice (A2b to A2f) cites this
> page and follows it; a change to it is a pull request of its own. The source of the step
> inventory is A2-INV (step 7, phase 0); the owner decisions it applies are named where they
> apply.

The agent-facing surface of the Workflow is one subcommand per command step: `workflow <noun>
<verb>`. Each call holds the locks the body's step takes, checks its preconditions, writes,
commits where the body commits, and answers with one JSON object. This page fixes what every step
shares. The steps themselves, their options, results and refusals are in each slice's record
(`a2a.md`, ...).

## 1. Grammar

```
workflow [--repo-root PATH] [--now ISO8601] <noun> <verb> [--option value ...]
```

- **Nouns:** `plan`, `review`, `bundle`, `gate`, `amendment`, `checkpoint`, `impl`, `functional`,
  `remediation`, `accept`, `pr`, `policy`, `legacy`, `archive` (`step_cli::NOUNS`). A noun no
  slice has given a verb yet is still a noun.
- **Pass-through words** (`protocol`, `state`, and later `fingerprint`, `backlog`, `retention`,
  `prepare-review`) are never nouns; they keep their own argv and output (`WORKFLOW_CLI.md`).
- **The dispatcher** reads the arguments as a step call when, past any leading global options
  taken as pairs, the next word is a noun. Everything else keeps slice A1's dispatch and its text
  usage errors, byte for byte (`workflow`, `--version`, `--help`, the pass-throughs, an unknown
  first word, a global option before anything but a noun). The text of an unknown first word is
  **open**: `WORKFLOW_CLI.md` may still change it to the step envelope with `"step": null`, which
  is a pull request of its own.
- **Global options**, before the noun only: `--repo-root PATH` and the hidden `--now ISO8601`
  (the oracle's and the shadow replay's clock; default the system clock, an empty value too).
- **Step options**, after the verb: long form only, always `--name value` as two arguments (no
  `--name=value`, no flag without a value, no positional argument). A step declares its options:
  required or not, repeatable or not, and for some the values it admits. Option names in use:
  `--work-item`, `--stage`, `--attribution` (repeatable), `--base`; later slices add theirs
  (`--confirmation`, `--authorization`, `--stage-path`, ...).
- **No mode flag** turns a reading step into a writing one: they are different verbs.
- **Arguments that are not UTF-8:** once the call is a step call, the first argument that is not
  UTF-8 is refused before the parse, by its 1-based position: `argument N is not UTF-8
  (refused: DIV-NONUTF8-ARGV)`. The Python reference step refuses identically, so this is not a
  divergence.

The parser's refusals, all `invalid_request` (section 3), in the order it checks:

| input | message |
|---|---|
| a global option twice | `option --now given twice` |
| a global option with no value | `option --now needs a value` |
| no verb | `missing verb after 'gate'` |
| an unknown verb | `unknown step 'gate bogus'` |
| a word that is not an option | `unexpected argument 'x'` |
| a global option after the verb | `option --repo-root goes before the step noun` |
| an option the step does not take | `unknown option '--x'` |
| an option with no value | `option --stage needs a value` |
| a single option twice | `option --stage given twice` |
| a required option missing | `missing required option --stage` |
| a value the step does not admit | `--stage 'acceptance' is not admitted by gate check` |
| an `--attribution` that is not one `Key: value` line | `--attribution '...' is not one 'Key: value' line` |

Strings are quoted with Python's `repr`. **No message enumerates a set a later slice can extend**
(the verbs of a noun, the stages a step admits), so a later slice never changes a recorded
refusal of an earlier one.

## 2. The repository root, the clock and the work item

1. **Repository root:** `--repo-root` is `Path(arg).resolve()` and must be a directory, else
   `invalid_request` (`--repo-root <path> is not a directory`); without it, `git rev-parse
   --show-toplevel` in the working directory (outside a repository: git's own failure,
   `internal_error`).
2. **Clock:** `--now`, else the system clock (`_utc_now_stamp`). Every frozen transition the step
   runs takes this one value.
3. **Work item** (every item-scoped step): the state file is read with `_load_json`:
   - absent: `StateMissing`; JSON `null`: `StateMalformed`; not an object holding a `work_items`
     object: `StateMalformed` (the acceptance commands' texts);
   - `--work-item ID` given: the item, `"work_item_source": "argument"`;
   - else `active_work_item_id`: absent or `null` is `WorkItemRequired`; not a string is
     `StateMalformed`; else `"work_item_source": "active"`;
   - an id that is not a `work_items` key is `UnknownWorkItem` (message: the id); an entry that is
     not an object is `StateMalformed`.

   A step whose body forbids the default (every user-only step, and the others A2-INV section 1.1
   lists) declares `--work-item` required, so its absence is `invalid_request`.

## 3. The envelope

stdout carries exactly one JSON object, `json.dumps(obj, sort_keys=True, indent=2)` plus a newline
(ASCII-escaped, as Python's default), on every exit status.

- **Success** (exit 0): `{"ok": true, "step": "<noun> <verb>", "result": "<named result>",
  "work_item_id", "work_item_source", "state_changed", "commit", ...the step's own fields}`.
  stderr is empty.
- **Refusal** (exit 3 or 4): `{"ok": false, "step", "refusal", "message", "state_changed",
  "commit"}`, plus `"code"` when there is one and `"evidence"` when the step gives one. stderr is
  one line, `error: <refusal>: <message>`.
- **Invalid request** (exit 2): the refusal shape with `"refusal": "invalid_request"`,
  `"state_changed": false`, `"commit": null`, and `"step"` null until the parser has found the
  step. stderr `error: invalid_request: <message>`.
- **Internal error** (exit 1): the refusal shape with `"refusal": "internal_error"` and `"message":
  "<Class>: <str(exc)>"` (a panic: `panic: the workflow binary panicked (its message is on
  stderr)`, the panic's own text on stderr before the error line).

`state_changed` is computed, never claimed: the SHA-256 of the state file's bytes at the start of
the step against the end (an unreadable file is "no digest"). `commit` is the step's own commit on
a success, and on a refusal the new `HEAD` when `HEAD` moved during the call, else `null`. Several
steps refuse after writing (A2-INV section 1.2); the two fields say so.

## 4. Exit statuses and refusal names

| exit | meaning |
|---|---|
| 0 | a named result (no-ops and skips are results: `nothing_to_commit`, `unreachable`, ...) |
| 1 | `internal_error`: an exception that is not a Workflow class (a builtin, `CalledProcessError`), or a panic |
| 2 | `invalid_request` |
| 3 | a named refusal |
| 4 | a named refusal after the step's own commit (`HEAD` moved): the commit stays; never amend it, never re-run the step to repair it |

- **A Workflow exception class** (one `workflow_state`'s namespace holds: its own and those of
  `workflow_fingerprint`, `workflow_gate_policy`, `workflow_forge`) is a named refusal with its
  class name verbatim and `str(exc)` as the message; `code` is the exception's own `code`
  attribute when it is a string. Classes are never renamed.
- **A frozen class with a message the step composes:** where the body stops on a value a frozen
  reader returns (no exception), the step raises the frozen class the body's text names and puts
  the reader's own vocabulary in `code`. A2a: `GateNotSatisfiableError` for an unreachable gate
  wrapper (`code`: its cause) and for an evaluation that is human or unmet (`code`: `human_gate` or
  `requirement_unmet`).
- **Names that are not classes** exist only where the body names a refusal no frozen class
  carries. Slice A2a's: `StateMissing`, `StateMalformed`, `UnknownWorkItem` (the acceptance
  commands' names), `WorkItemRequired`, `UnsupportedGoverningVersion`, and `GeneratorFailed`
  (`bundle generate` while it runs the frozen generator script, until slice G2). A later slice
  lists its own in its record.

## 5. The transaction runner

`step_txn::with_locks` runs a committing step:

1. **The lifecycle lock** (primitive 9), when the body takes it, first and for the whole step: it
   is a pure source and is refused while this process holds any other primitive
   (`LifecycleLockOrderError`, `workflow_state.py`'s held-primitives set).
2. **`WORKFLOW_STATE.lock`** (primitive 2) is held only for each `state_transaction`-equivalent
   (`Txn::publish`: the re-read, the checks it re-runs on the re-read state, the mutator, the
   pin-ledger check, the canonical publish) and released when that call returns: the evaluations
   between writes, the staging, the `git commit` (with the hooks it runs) and the post-commit
   validators run without it, as the frozen bodies do. A refusal before the body's first write
   takes no lock and creates no lock file, as in Python.
   **Nothing else is acquired while the state lock (2) is held.** Primitive 2 is a sink of the
   documented lock order. The assertion is debug-only (release builds do not check) and scoped to
   `with_locks`: `state_io::note_primitive_acquired` checks it only for acquisitions made under the
   step runner, and the frozen functions' own lock-order cases acquire under the lock on purpose.
   A later step that takes (3), (5), (6) or (9) does so before or after a write, never inside it.
3. **The write** (`Txn::publish`) is `state_transaction`'s body: re-read
   (`_load_json(path) or {}`), the mutator, the pin-ledger check, the canonical publish. A step
   never calls a ported function that opens its own `state_transaction` inside a `publish`
   (that is `StateLockReentrancyError`): it composes that function's parts in the same order, or
   shares one body with it through hooks (A2a: `commit_gate_policy_floor_with`).
4. **Children.** The lock descriptors are close-on-exec (Python's are non-inheritable, PEP 446),
   so `git commit`, a child process whose hooks run, inherits none of them, and it runs with the
   state lock free: a hook that probes or takes the lock finds it as it finds it under the frozen
   bodies.

## 6. The commit writer

- `git commit -q -m <subject> [-m <attribution lines>] -m <trailer lines>`: git joins the
  paragraphs with one blank line, so the trailers are the message's final paragraph and nothing
  else is in it, and the `--attribution` lines (`Co-Authored-By:`, `Claude-Session:`) are their own
  paragraph before it (OPUS-R129-001; the layout `commit_pending_applying_review_feedback_entry`
  writes). Each `--attribution` value must be one `Key: value` line (a key of letters, digits and
  dashes starting with a letter, `": "`, a value with no line break ending in a character that is
  not whitespace); anything else is `invalid_request`.
- **Subject** (owner decision OQ3): `chore(workflow): <noun> <verb> <work item id>`, except where a
  frozen function fixes the subject and the message (the floor commit: `chore: record gate policy
  floor <12>`, no attribution).
- **Staging** is the frozen code's for that commit (`_stage_state_for_commit`: the item- or
  top-level-scoped blob, else a plain `git add` of the state file); the commit takes the index as
  the frozen body's plain `git commit` does.
- **Post-commit validators** run on the new commit; their refusal is exit 4.

## 7. Crash windows (owner decision OQ2)

A step that writes the state and then commits has two windows the frozen bodies leave open (A2-INV
section 6). The rule: **this changes only what happens after a failed or interrupted commit; every
successful path stays byte-identical to Python.**

- **Restore on a failed commit.** `Txn::publish_for_commit` remembers the state file's bytes and
  its index entries (every stage, the modes, the skip-worktree and assume-unchanged marks, an
  intent to add) before the write the step commits; entries it cannot read in full refuse the step
  before that write. When the step then fails (an error or a panic) before its commit lands, the
  runner puts both back under the state lock (and only while the file is still what the step
  published, and the entries what it staged; the index first), and the envelope says
  `"state_changed": false`. Git needs two calls to put back an intent to add: a stop between them
  leaves the path out of the index and the published write in the file. A commit has landed when
  `HEAD` moved: `Txn::commit` records `HEAD` before it runs git, and a git that exits non-zero
  after it moved `HEAD` counts as committed (no restore; the envelope
  reports the commit). A write that is not committed by design (A2a:
  the BLOCK pin `gate satisfy` records) uses `Txn::publish` and is never restored; a failure after
  the commit restores nothing.
- **Pending own write.** A step whose own write may already be published but uncommitted
  recognises it before writing again: the working item differs from `HEAD`'s only inside the
  step's commit field set and the fields the write always sets are among the difference
  (`step_txn::pending_field_set`); Rust then rebuilds the record like Python does (the fields the
  write sets taken back to `HEAD`'s values, the revision to one below the published one, the frozen builder and applier run with the published
  record's `recorded_at` as the clock) and requires the result to equal the working item. It then
  commits that write as it is (`"recovered": true`). Anything that does not match is not its write, and the step runs as the
  frozen body does.
- **One registered deviation per affected row** (`defects/<slice>.toml`, kind `divergence`), each
  with a case on both paths: the Python reference step records Python's behaviour in `expected/`,
  the Rust behaviour is in `expected-rust/`. A2a's: `DIV-OQ2-RESTORE-ON-FAILED-COMMIT` (every
  committing step; a later slice extends it) and `DIV-OQ2-PENDING-TECHNICAL-APPROVAL` (row 8).

## 8. User-only guards

A step that records a person's decision takes the literal as an argument (`--confirmation`,
`--authorization`) and runs the frozen validator inside the writing step, before any write, where
the frozen body runs it. **As today, the binary cannot prove that the text was typed by the user**:
the guard was never stronger than the text the agent passes, and the body's rule (never invoke it on
the user's behalf; never fabricate, infer or carry over the text) stays the body's. No literal
defaults from stdin, the environment or another command's output. A step that records no person's
decision (`gate satisfy`) takes no such option, so `--confirmation` is `unknown option`.

## 9. The parity oracle

- **The reference step:** `rust/parity/tools/steps/step.py` is the framework (sections 1 to 4 in
  Python); `steps_<slice>.py` holds one function per step, composed only of frozen functions of
  `scripts/` called in the order the command body calls them, plus the body's prose checks
  (A2a: the governing-version refusal). It never reimplements a frozen check.
- **A step case** (`<slice>-*`, kind `cli`) runs the reference step on the Python side and
  `{RUST_TARGET}/workflow` on the Rust side, both with `--now` fixed, on a repository fixture:
  - the fixtures are lifecycle states recorded by slices P9c and P9d (their `repo` objects),
    edited per case; a state a step itself leaves (a write published by a run whose commit a hook
    refused) is derived by running the reference step once with that hook;
  - every repository case runs in a `sh -c` wrapper that may install a refusing `pre-commit`
    hook, runs the step, then writes the new `HEAD`, its tree, its message and the porcelain
    status of tracked paths to `.a2a-git`: the files snapshot compares the commit (its sha is a
    function of the tree, message and parent under the hermetic dates) and what a failed commit
    left in the index;
  - a case compares stdout, stderr, the exit status and the files;
  - a divergence case names its OQ2 entry and carries `expected-rust/`.
- **The generator** of a slice's cases is `rust/parity/tools/<slice>/gen_cases.py`.
- **The coverage ledger** credits, for each step case with a Rust side, the frozen functions its
  reference step calls (`rust/coverage/ledger.py`, `step_functions`).

## 10. Adding a step (a later slice `<s>`)

1. Python: `rust/parity/tools/steps/steps_<s>.py` with a `STEPS` tuple of `Step(noun, verb,
   options, run)`; append `"steps_<s>"` to `SLICES` in `step.py` (a one-line append).
2. Rust: `workflow-core/src/step_<s>.rs` with `pub static STEPS: [StepDef; N]`; chain it in
   `step_cli::steps()` (a one-line append). A committing step runs in `step_txn::with_locks`,
   writes with `publish_for_commit` and commits with `Txn::commit` and `commit_argv`.
3. Its cases (`<s>-*`), its register entries (`defects/<s>.toml`; an OQ2 row of its own, or an
   `[[extend]]` of `DIV-OQ2-RESTORE-ON-FAILED-COMMIT`), its record (`protocol/<s>.md`, with its
   steps, results, refusals and new names), per `index.md`'s "Adding a slice".
4. A noun gains verbs; it never becomes a pass-through word, and no pass-through word becomes a
   noun.
