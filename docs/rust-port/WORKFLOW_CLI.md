# Rust port: the `workflow` binary's command line

> For: the two orchestrator lanes and the workers of step 7. What `rust/crates/workflow` accepts, prints and exits with, slice A1 (the
> `protocol` and `state` pass-through words). Later slices append their own section.

## Slice A1: the dispatch, `workflow protocol` and `workflow state`

### Grammar

```
workflow                       the version line
workflow --version             the version line
workflow -h | --help           the usage and the subcommands, on stdout, exit status 0
workflow protocol <argv...>    scripts/workflow_protocol.py <argv...>
workflow state <argv...>       scripts/workflow_state.py <argv...>
```

- The first argument alone decides. `--version`, `-h` and `--help` must be alone.
- `protocol` and `state` are the pass-through words of the step 7 grammar (A2-INV section 1.4). Everything after the word goes to the
  Python command line's own parser unchanged, so `workflow protocol --version` and `workflow state protocol` are that parser's errors, not
  the dispatcher's.
- The grammar's global options (`--repo-root`, `--now`) belong before a step noun. A1 has no step noun, and a pass-through word takes
  its legacy options after the word (`workflow protocol --repo-root P describe`), so an option before the word is a usage error.
- The words are case-sensitive. The words of later slices (`fingerprint`, `backlog`, `retention`, `prepare-review` and the step nouns)
  are dispatched by their respective slices.

The help (`-h` or `--help`), exactly, with a newline after the last line:

```
usage: workflow [-h] [--version] {protocol,state,fingerprint,backlog,retention,prepare-review,generator,plan,review,bundle,gate,amendment,checkpoint,impl,functional,remediation,accept,pr,policy,legacy,archive} ...

The Workflow's command line.

subcommands:
  protocol        scripts/workflow_protocol.py's command line
  state           scripts/workflow_state.py's command line
  fingerprint     scripts/workflow_fingerprint.py's command line
  backlog         scripts/workflow_backlog.py's command line
  retention       scripts/workflow_retention.py's command line
  prepare-review  scripts/prepare-ai-review.sh's command line
  generator       one helper of the review bundle generator

steps ([--repo-root PATH] [--now ISO8601] <noun> <verb> [--option value ...]):
  plan, review, bundle, gate, amendment, checkpoint, impl,
  functional, remediation, accept, pr, policy, legacy, archive

options:
  -h, --help  show this help message and exit
  --version   print the version line and exit
```

`-h` is the one short option of the binary, an exception to the grammar's long-form-only rule (A2-INV section 1.1). It is kept as
argparse's own alias of `--help`, which every pass-through user already types; no other short option is added.

The version line is `workflow <release version>` plus a newline, where the version is what the build got in
`WORKFLOW_RELEASE_VERSION`. A build without it prints `workflow development build`, as the Rust Manager does. The cases
`wcli-top-bare` and `wcli-top-version` record a build without a version.

### Usage errors

A usage error writes nothing on stdout and two lines on stderr, in argparse's layout, and exits with status 2:

```
usage: workflow [-h] [--version] {protocol,state,fingerprint,backlog,retention,prepare-review,generator,plan,review,bundle,gate,amendment,checkpoint,impl,functional,remediation,accept,pr,policy,legacy,archive} ...
workflow: error: <message>
```

| input | message |
|---|---|
| a word that is not a subcommand | `unknown subcommand "<word>" (choose from 'protocol', 'state', 'fingerprint', 'backlog', 'retention', 'prepare-review', 'generator', 'plan', 'review', 'bundle', 'gate', 'amendment', 'checkpoint', 'impl', 'functional', 'remediation', 'accept', 'pr', 'policy', 'legacy', 'archive')` |
| an option before the word | `unrecognized option "<option>"` |
| `--version`, `-h` or `--help` followed by anything | `<flag> takes no arguments (got "<next argument>")` |

The word is quoted with Rust's `Debug` form of an `OsStr`: a byte that is not UTF-8 shows as `\xFF`, so the line is always UTF-8. Usage
errors are not step outcomes: A2-INV's JSON envelope (section 1.2) begins with the step words, and A1 has none.

The `Debug` form is the standard library's, pinned by `rust-toolchain.toml`. A toolchain bump that changes how `OsStr` escapes bytes
changes the bytes of the `wcli-top-*` oracle cases; regenerate them in that change (a deliberate, reviewed diff).

**Agreed direction for step nouns (A2a).** The dispatcher's usage errors stay text, as above, while A1 has no step noun: no step is
identified, so the envelope's `step` would be empty, and argparse-style text matches the pass-throughs. Once A2a adds step nouns:

- any invalid request after a step noun (an unknown verb, a missing or unknown option, a bad `--stage`, an argument that is not UTF-8)
  is A2-INV's JSON `invalid_request` envelope (sections 1.2 and 1.3) on stdout, exit status 2, because a step's caller always parses
  stdout;
- an unknown first word is that envelope too, with `"step": null`, because a mistyped noun comes from a step caller;
- only the pass-through words (`protocol`, `state` and the later ones), bare `workflow`, `--version` and `--help` keep text.

### Exit status

| subcommand | statuses | from |
|---|---|---|
| version, help | 0 | |
| usage error | 2 | |
| `protocol` | 0 ok, 1 `internal_error`, 2 `invalid_request`, 3 a refusal | `protocol_cli::exit_code_for`, as `workflow-core-protocol-cli` |
| `state` | 0, 1 (a JSON `{"error", ...}` row or an escaping exception), 2 (argparse) | `plan_review_publication_status_cli`, as `workflow-core-state-cli` |
| any panic | 1 | the panic mapping below (`protocol`: the `internal_error` envelope on stdout) |

### `prog` of `workflow state` (owner decision Q-O3 = A)

`prog` follows the invocation, chosen from `argv[0]` alone, with no added argument:

- When the last component of `argv[0]` ends in `.py`, the binary was started by a Python launcher and `prog` is that component. This is
  Python's own `os.path.basename(sys.argv[0])`, so usage, help and errors are byte-identical to the script's.
- Otherwise `prog` is `workflow state`. That covers `workflow`, a renamed binary, a last component that is not UTF-8, and no
  `argv[0]`.
- `argv[0]` is split on its bytes (`/`, and `\` on Windows) and only the last component is decoded. A launcher under a directory whose
  name is not UTF-8 (`/x/caf\xe9/scripts/workflow_state.py`) still prints `workflow_state.py`, as Python does
  (`wcli-state-nonutf8-dir-launcher`).

The launcher contract for A3: `scripts/workflow_state.py` execs the binary as

```python
os.execv(binary, [sys.argv[0], "state"] + sys.argv[1:])
```

and `scripts/workflow_protocol.py` does the same with `"protocol"`. `argv[0]` is the launcher's own path, which is the Controller's
private copy when the Controller runs it; only its last component is read. No environment variable is involved.

The launcher runs only as a script (`python3 scripts/workflow_state.py ...` or the file executed directly), never as
`python3 -m workflow_state`. Under `-m`, Python's own `prog` is `python3 -m workflow_state`, while the launcher's `sys.argv[0]` is the
module's path, so the binary would print `workflow_state.py`. No caller uses `-m`; A3 states this in the launcher's docstring.

`workflow protocol` never prints its `prog` (`protocol_cli::PROG`: its parsers raise instead of printing a usage), so `argv[0]` changes
nothing there.

The `workflow state` text is not a registered divergence. It is Python's own output when `sys.argv[0]` is `workflow state`. The
`*-direct` cases record it from the frozen script, run in `__main__` with that `argv[0]`.

### Arguments that are not UTF-8

- **A subcommand word:** a usage error (`unknown subcommand "prot\xFFcol" ...`).
- **After `protocol`:** the `DIV-NONUTF8-ARGV` refusal of `workflow-core-protocol-cli`, the same bytes. It is an `invalid_request`
  envelope naming the first UTF-8 operation, with exit status 2.
- **After `state`:** the `DIV-NONUTF8-ARGV` refusal of `workflow-core-state-cli`, with exit status 2. Its stderr line names the `prog`
  chosen above.

When two arguments are not UTF-8, the first is named, after either word (as the aliases do).

The last two are pinned by `rust/crates/workflow/tests/cli.rs` and by four parity cases (`wcli-*-nonutf8-*-divergence`, below), which
`rust/parity/defects/a1.toml` lists as an `[[extend]]` of the `DIV-NONUTF8-ARGV` entry in `defects/_shared.toml`.

The state refusal's text is formatted in `rust/crates/workflow/src/state.rs`, a copy of `workflow-core-state-cli`'s format string, not a
shared core function: `cli.rs` pins both progs byte-exact, so a drift fails there. The two collapse into one when the 847 cases are
re-pointed after B2 and the alias binaries go.

### Panics: the exit-1 audit

`main` runs the whole invocation, from reading argv to building the output, inside `catch_unwind`. Only then does it write. Every
subcommand returns its stdout as one `String`, built before anything is written, so a panic never leaves partial output. A panic
gives:

- the default hook's message on stderr;
- under `workflow protocol`: the `internal_error` envelope on stdout, the shape Python's `run` writes for an unexpected exception
  (its last `except`), so the Controller always gets an envelope. `protocol::run` builds it before the operation runs, from the
  argv alone: `operation` is the hint over the UTF-8 arguments (Python's value before its parse), `message` is the fixed
  `panic: the workflow binary panicked (its message is on stderr)` (Python's is `<class>: <message>`; the panic's own message is on
  stderr), `retryable` false, `native` null. It replaces the output as a whole; nothing the operation built is kept;
- everywhere else (`state`, the dispatcher): nothing on stdout, as Python's state CLI writes only a traceback;
- exit status 1, which is Python's status for an uncaught exception.

A unit test in `protocol.rs` injects a panic through a test-only hook (compiled only under `cfg(test)`) and pins the envelope bytes.
If a panic were to occur after a parse picked an operation other than the hint (an option's value equal to an operation name), the
envelope's `operation` is the hint, where Python's would be the parsed one; no such panic is known.

A `compile_error!` refuses a build with `panic = "abort"`, and the workspace sets no panic profile.

| path | panics? | outcome |
|---|---|---|
| argv and working directory (`args_os`, `current_dir().ok()`) | no: neither panics, and `args_os` never decodes | |
| `dispatch::parse`, `state_prog`, version, help, usage error | no: iterators, `to_str`, `format!`; no index, `unwrap` or arithmetic | |
| `protocol::run`: building the panic envelope | `expect("an envelope is writable")` on a fixed envelope | caught by `main`: exit 1, empty stdout |
| `protocol::run`: `refuse_non_utf8` | `expect("an envelope is writable")` on a fixed envelope | caught: exit 1, the `internal_error` envelope |
| `protocol::run`: `protocol_cli::main` and everything below it | any panic | caught: exit 1, the `internal_error` envelope |
| `state::run`: `plan_review_publication_status_cli` (`unreachable!` on `ParseError::Raised`) and everything below it | any panic | caught: exit 1, empty stdout. The verifier's `StderrWarnings` go to stderr as they happen, as Python's `warnings` do |
| `state_io::state_transaction` (writes of `--satisfy-acceptance` and the protocol's `record-external-result`) | any panic in the mutator | its own `catch_unwind` runs `on_failure`, then resumes the unwind; then caught: exit 1 (under `protocol`, the envelope). The state file is published by rename only after the mutator returns, so a panic never leaves a partial file |
| subprocess pipe readers (`PipeThread` in `git.rs`, also used by `forge.rs`) | a panic in a reader thread; a thread that the system refuses | not propagated: `join().unwrap_or_default()` gives empty output. The threads only `read_to_end` into a `Vec`, so the only panic is allocation failure, which aborts. The threads are made before the program starts, so that a refused one is an error and nothing runs |
| `emit` (write and flush stdout and stderr) | no: an error of stdout is exit 120 with Python's message, one of stderr is ignored, and `ExitCode::from(u8::try_from(status).unwrap_or(1))` | exit 120 also for a pipe that nobody reads any more (Rust ignores `SIGPIPE`). An answer beyond Python's buffer (128 KiB) that cannot be written ends with 1 and a traceback there, with 120 here. `prepare-review` writes before it is over, where the script does (`g2.md`, Output) |

Outside the mapping, because these are aborts and not panics: a stack overflow, where the JSON readers bound nesting (D-008, D-011); an
allocation failure; and a panic while unwinding. `workflow-core-protocol-cli` and `workflow-core-state-cli` are unchanged aliases and have
no mapping (a panic exits 101).

### Parity cases (`wcli-*`)

There are 50 CLI cases, using only existing harness machinery: CLI cases, `{PYTHON}`, `{WF}`, `{RUST_TARGET}` and `sh -c` wrappers. Only
the four non-UTF-8 cases list a defect (`DIV-NONUTF8-ARGV`, through `defects/a1.toml`), and no case edits an existing case.

- **`wcli-top-*` (10): the binary's own words.** They have no Python counterpart. The Python side is `python3 -c` writing the bytes this
  page documents (the usage-error table and the help above), so `both` checks the binary against this page. The generator that writes
  the cases is not committed; the oracle bytes are in each `case.json`.
- **`wcli-protocol-*` (20).** Copies of `protocol-p5a/p6/p7/p8/p9b` cases with the Rust side `{RUST_TARGET}/workflow protocol ...`:
  - each of the six operations with exit status 0, plus statuses 1, 2 and 3;
  - a removed working directory, a relative `--repo-root` and a subdirectory;
  - no argument, `--version` or `state` after the word;
  - the launcher form;
  - an argument that is not UTF-8, as the operation (`operation` null) and as the work item id (`operation` named): the
    `DIV-NONUTF8-ARGV` envelope, copies of `protocol-p8-nonutf8-operation-divergence` and `protocol-p8-nonutf8-work-item-divergence`.
- **`wcli-state-*` (20).** Copies of `git5g3-cli` cases:
  - statuses 0, 1 (a JSON row and an escaping exception) and 2;
  - a removed working directory;
  - a help text that cannot be written (`wcli-state-help-size-limit`, `-full-stdout`, `-closed-pipe`): exit 120;
  - `prog` both ways. Help, no argument, a missing value, two options of the group, and `protocol` or `--version` after the word run
    through the launcher (`prog` `workflow_state.py`, against the plain script) or directly (`prog` `workflow state`, against the script
    run with `sys.argv[0] = 'workflow state'`);
  - a launcher under a directory that is not UTF-8 (`wcli-state-nonutf8-dir-launcher`): the Rust side execs with a bytes `argv[0]`,
    the Python side runs the script with the same `argv[0]`, surrogate-escaped as Python decodes it;
  - an argument that is not UTF-8, called directly and through the launcher: the `DIV-NONUTF8-ARGV` refusal with each `prog`
    (`wcli-state-nonutf8-argv-direct-divergence`, `wcli-state-nonutf8-argv-launcher-divergence`), copies of
    `git5g3-cli-nonutf8-argv-divergence`.
- **The launcher form.** On the Rust side, `python3 -c` runs `os.execv(binary, ["scripts/workflow_<x>.py", "<word>", ...])`, the A3
  contract above.

The 847 existing protocol and state CLI cases keep running `workflow-core-protocol-cli` and `workflow-core-state-cli`. They are
re-pointed to `workflow protocol` and `workflow state` after refactor B2 re-encodes the case directories. `parity.py binaries` already
lists `workflow`, because the new cases run it.

## Where programs are looked up

`git`, `python3`, `tar`, `mkdir`, `zstd` and a backlog generator that is declared by a bare name are looked up in the absolute folders of `PATH` outside the repository that the command works on. Its main checkout, its linked worktrees and a repository around it count too. The home folder itself does not count, also when it is a checkout; a repository below it does. The next one on `PATH` is taken; when none is left, the program is missing. A child (a hook, a filter of `tar`, a script) gets that `PATH`. A generator declared by a path is started as it is. The Python commands follow the same rule since Workflow 2.29.24. The launchers start no program to find the checkout (`DIV-LAUNCHER-CHECKOUT-ROOT`, `defects/programs.toml`).

## Which `GIT_*` variables reach Git

The folder that a command works on decides which repository, index, objects and settings Git uses. Git, `gh`, the review-bundle script and a declared backlog generator get these `GIT_*` variables of the caller and no others, as in the Python commands since Workflow 2.29.24 (the list is `workflow_core::git_environment`):

- who commits: `GIT_AUTHOR_*`, `GIT_COMMITTER_*`;
- the network and a login: `GIT_SSH*`, `GIT_ASKPASS`, `GIT_HTTP_*`, `GIT_SSL_*`, `GIT_PROXY_*`, `GIT_TERMINAL_PROMPT`, `GIT_ALLOW_PROTOCOL`, `GIT_PROTOCOL_FROM_USER`, and `GIT_LFS_*`;
- the configuration: `GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM`, `GIT_CONFIG_NOSYSTEM`, `GIT_ATTR_NOSYSTEM`, and the settings in the environment (`GIT_CONFIG_COUNT` with its keys and values, `GIT_CONFIG_PARAMETERS`);
- where the search for a repository ends: `GIT_CEILING_DIRECTORIES`, `GIT_DISCOVERY_ACROSS_FILESYSTEM`;
- `GIT_NO_REPLACE_OBJECTS` and `GIT_OPTIONAL_LOCKS`;
- `GIT_INDEX_FILE`, when the innermost Git folder at or above the file is that of this checkout, or when there is none. So a command in a hook uses the index of the commit, and one that a hook starts in another worktree uses the index of that worktree. A name that leads through a file, such as `.git/index` in a linked worktree, is not used.

In a `pre-receive` hook Git names the folder of the pushed objects with variables that are not in the list, so a command does not see the pushed commits there.

A repository that only `GIT_DIR` or `GIT_WORK_TREE` names is not found. A line on standard error names the variable then:

```
note: no Git repository at or above /home/me/files; GIT_DIR of the environment is not used
```

## Slice A2a: the step subcommands

```
workflow [--repo-root PATH] [--now ISO8601] <noun> <verb> [--option value ...]
```

- The arguments are a step call when, past any leading `--repo-root`/`--now` pairs, the next word
  is a step noun (`plan`, `review`, `bundle`, `gate`, `amendment`, `checkpoint`, `impl`,
  `functional`, `remediation`, `accept`, `pr`, `policy`, `legacy`, `archive`). The step's own
  parser then reads every argument and always answers with one JSON envelope on stdout, exit
  status 0 to 4: an unknown verb, an unknown, missing or repeated option, a value the step does not
  admit and an argument that is not UTF-8 are its `invalid_request` (exit 2). The grammar, the
  envelope, the exit statuses, the transaction runner and the commit writer are
  `rust/crates/workflow-core/docs/protocol/step-conventions.md`; the steps of this slice are
  `a2a.md` beside it.
- Other dispatch behavior remains as in A1. Help and usage errors list all dispatched words;
  a global option before a pass-through word remains an unrecognized option.
- Of the agreed direction above, the first bullet holds (an invalid request after a step noun is
  the JSON envelope). The second (an unknown first word as the envelope with `"step": null`), and
  with it the third's "only", are not taken in this slice: an unknown first word keeps A1's text,
  because the envelope would change the recorded bytes of five `wcli-top-*` cases and the help.
  It stays open for the lanes to decide.


## Slice FG3: `workflow fingerprint`

```
workflow fingerprint <argv...>    scripts/workflow_fingerprint.py <argv...>
```

- `fingerprint` is a pass-through word, as `protocol` and `state` are: everything after it goes to
  the frozen script's own parser, unchanged (`rust/crates/workflow-core/docs/protocol/fg3.md` is
  the port's record). The word is case-sensitive, and a global option before it is A1's usage error
  (`unrecognized option "--repo-root"`).
- **Help and usage errors** list `fingerprint` alongside the other dispatched words.
- **`prog`** follows the invocation, as `workflow state`'s does (Q-O3 = A, applied to this word):
  the last component of `argv[0]` when it ends in `.py` (the launcher,
  `os.execv(binary, [sys.argv[0], "fingerprint"] + sys.argv[1:])` from
  `scripts/workflow_fingerprint.py`, prints `workflow_fingerprint.py`), else
  `workflow fingerprint`. `dispatch::prog_for(argv0, word)` serves both words.
- **Arguments that are not UTF-8** are refused before the parse, the first one named, with
  `workflow state`'s text and status 2 (`DIV-NONUTF8-ARGV`, `defects/fg3.toml`), so `-h` with such
  an argument is the refusal, not the help.
- **The parser** is `workflow_fingerprint.py`'s, byte for byte: one optional positional `base`,
  `--write-manifest`, `--work-item-id`, `--rebind`, `--stage {plan,implementation}`,
  `--derive-plan-stage-document`, `--finalize-bundle BUNDLE_DIR ARCHIVE_PATH`,
  `--generation-stage {plan,implementation,post-fix,functional-review}`, `--staging-token`,
  `--resolve-feedback-path WORK_ITEM_ID`, with argparse's abbreviations, `=` forms and `--`. The
  help and usage are coloured when `_colorize.can_colorize()` would answer true for the process,
  and wrap at `COLUMNS` as A1's `state` does.

### Exit status

| outcome | status | output |
|---|---|---|
| help | 0 | the help on stdout |
| a parse error | 2 | the usage and `<prog>: error: <message>` on stderr |
| an argument that is not UTF-8 | 2 | the `DIV-NONUTF8-ARGV` refusal on stderr |
| `--resolve-feedback-path`, `--derive-plan-stage-document`, `--write-manifest`, the inspection | 0 | their lines on stdout |
| `--finalize-bundle` (in place or staged) | 0 for `status: ok`, else 1 | `status: ...` and the other keys |
| `raise SystemExit("error: ...")` | 1 | the message on stderr |
| an exception escaping `__main__` | 1 | what was printed before it on stdout; `Traceback (most recent call last):` and the exception's last line on stderr |
| a panic | 1 | nothing on stdout (the guard of slice A1) |

### Parity cases (`fg3-*`)

277 CLI cases (`rust/parity/tools/fg3/gen_cases.py`), listed by group in `protocol/fg3.md`: the
parser at several widths and colours, every path and its exits, every flag alone and in pairs, the
launcher form, a removed working directory, and three `DIV-NONUTF8-ARGV` divergences. Their Python
side is the oracle's script run as `__main__` with the prog the Rust side prints; a `git` wrapper on
`PATH` fixes the recorded `worktree_root`, which `bundle_id` hashes.

## Slice BK2

`workflow backlog [--repo-root PATH] <command> ...` runs the structured backlog
commands from frozen `scripts/workflow_backlog.py`. The parser uses the script’s
fixed program name `workflow_backlog.py` in help and usage. With an omitted or
empty `--repo-root`, it asks git for the working directory’s top level and
falls back to the working directory. Supply `--repo-root` after `backlog` and
before the command.

| Command | Successful result |
|---|---|
| `status` | Declaration and validity, item counts and roadmap freshness when available |
| `next` | Selected item, other in-progress items and warnings |
| `preflight-accept ID` | The item’s current status and affected paths |
| `accept ID [--release RELEASE]` | The accepted item, status, paths and optional release |
| `generate [--replace]` | The generated roadmap path and generator kind |
| `check` | The path to the fresh roadmap |

Each successful invocation prints one sorted JSON line and exits 0. With no
declaration every command prints `{"declared": false}`. `status` reports invalid
declarations, invalid backlog data and stale roadmap pages inside its JSON
result. Command refusals write an `error:` line and a `next step:` line to
stderr. A stale page in `check` exits 1 and other refusals exit 2. Usage errors
exit 2 and print usage followed by `error: usage:`. Help exits 0 on stdout.
Exceptions escaping the command print the traceback heading and exception-only
line to stderr and exit 1.

See the [BK2 slice record](../../rust/crates/workflow-core/docs/protocol/bk2.md)
for generator behavior, recovery and parity evidence.

## Slice G1 — `workflow generator`

`workflow generator <helper> <operands...>` runs one generator helper.
The helper names are `plan-preflight`, `plan-check-pin`,
`implementation-guard`, `plan-seed-inputs`, `plan-refresh-pin`,
`plan-amendment-diff`, `plan-changes`, `implementation-changes`, `token`,
and `realpath`.

Operands are positional and retain the frozen shell call's order. Paths use
the current directory wherever the corresponding Python body uses a relative
path. An empty operand stays an empty operand. A missing operand in an
existing helper follows that body's exit-1 error path. A missing or
unrecognized helper name is a dispatcher error on stderr with status 2.

Preflight and the implementation guard return line-oriented results on stdout
for the shell to interpret. The realpath helper writes a path or refusal
without a final newline, preserving filesystem bytes. The token helper emits
32 lowercase hex digits and one newline. The file writers can emit warnings
on stderr. See the [G1 record](../../rust/crates/workflow-core/docs/protocol/g1.md)
for the call-site operands, exit behavior, reuse, and parity evidence.

Signal cleanup for `prepare-review` differs from the Bash launcher: Rust installs no signal handler (DIV-NO-SIGNAL-HANDLERS). The flat-layout signal case pins intent-to-add index entries left by Rust and reset by Bash. Rust buffers output until exit, so stderr emitted by Bash before the signal can be lost.

The inactive protocol launcher and cutover entry point are documented in [launchers/README.md](../../rust/launchers/README.md).

Signal cleanup for `prepare-review` differs from the Bash launcher: Rust installs no signal handler (DIV-NO-SIGNAL-HANDLERS). The flat-layout signal case pins intent-to-add index entries left by Rust and reset by Bash. Rust buffers output until exit, so stderr emitted by Bash before the signal can be lost.

The inactive protocol launcher and cutover entry point are documented in [launchers/README.md](../../rust/launchers/README.md).
