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
  are unknown subcommands until their slice lands.

The version line is `workflow_core::version_line("workflow", CARGO_PKG_VERSION)`: `workflow 0.0.0` plus a newline while the workspace
version is the placeholder. A release that stamps a version changes `wcli-top-bare` and `wcli-top-version`.

### Usage errors

A usage error writes nothing on stdout and two lines on stderr, in argparse's layout, and exits with status 2:

```
usage: workflow [-h] [--version] {protocol,state} ...
workflow: error: <message>
```

| input | message |
|---|---|
| a word that is not a subcommand | `unknown subcommand "<word>" (choose from 'protocol', 'state')` |
| an option before the word | `unrecognized option "<option>"` |
| `--version`, `-h` or `--help` followed by anything | `<flag> takes no arguments (got "<next argument>")` |

The word is quoted with Rust's `Debug` form of an `OsStr`: a byte that is not UTF-8 shows as `\xFF`, so the line is always UTF-8. Usage
errors are not step outcomes: A2-INV's JSON envelope (section 1.2) begins with the step words, and A1 has none.

### Exit status

| subcommand | statuses | from |
|---|---|---|
| version, help | 0 | |
| usage error | 2 | |
| `protocol` | 0 ok, 1 `internal_error`, 2 `invalid_request`, 3 a refusal | `protocol_cli::exit_code_for`, as `workflow-core-protocol-cli` |
| `state` | 0, 1 (a JSON `{"error", ...}` row or an escaping exception), 2 (argparse) | `plan_review_publication_status_cli`, as `workflow-core-state-cli` |
| any panic | 1 | the panic mapping below |

### `prog` of `workflow state` (owner decision Q-O3 = A)

`prog` follows the invocation, chosen from `argv[0]` alone, with no added argument:

- When the last component of `argv[0]` ends in `.py`, the binary was started by a Python launcher and `prog` is that component. This is
  Python's own `os.path.basename(sys.argv[0])`, so usage, help and errors are byte-identical to the script's.
- Otherwise `prog` is `workflow state`. That covers `workflow`, a renamed binary, an `argv[0]` that is not UTF-8, and no `argv[0]`.

The launcher contract for A3: `scripts/workflow_state.py` execs the binary as

```python
os.execv(binary, [sys.argv[0], "state"] + sys.argv[1:])
```

and `scripts/workflow_protocol.py` does the same with `"protocol"`. `argv[0]` is the launcher's own path, which is the Controller's
private copy when the Controller runs it; only its last component is read. No environment variable is involved.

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

The last two are pinned by `rust/crates/workflow/tests/cli.rs`, not by parity cases. A parity case that names `DIV-NONUTF8-ARGV` must be
listed in that `defects.toml` entry, and A1 does not edit the register.

### Panics: the exit-1 audit

`main` runs the whole invocation, from reading argv to building the output, inside `catch_unwind`. Only then does it write. Every
subcommand returns its stdout as one `String`, built before anything is written, so a panic leaves stdout empty. A panic gives:

- the default hook's message on stderr;
- nothing on stdout;
- exit status 1, which is Python's status for an uncaught exception.

A `compile_error!` refuses a build with `panic = "abort"`, and the workspace sets no panic profile.

| path | panics? | outcome |
|---|---|---|
| argv and working directory (`args_os`, `current_dir().ok()`) | no: neither panics, and `args_os` never decodes | |
| `dispatch::parse`, `state_prog`, version, help, usage error | no: iterators, `to_str`, `format!`; no index, `unwrap` or arithmetic | |
| `protocol::run`: `refuse_non_utf8` | `expect("an envelope is writable")` on a fixed envelope | caught: exit 1, empty stdout |
| `protocol::run`: `protocol_cli::main` and everything below it | any panic | caught: exit 1, empty stdout |
| `state::run`: `plan_review_publication_status_cli` (`unreachable!` on `ParseError::Raised`) and everything below it | any panic | caught: exit 1, empty stdout. The verifier's `StderrWarnings` go to stderr as they happen, as Python's `warnings` do |
| `state_io::state_transaction` (writes of `--satisfy-acceptance` and the protocol's `record-external-result`) | any panic in the mutator | its own `catch_unwind` runs `on_failure`, then resumes the unwind; then caught: exit 1. The state file is published by rename only after the mutator returns, so a panic never leaves a partial file |
| subprocess pipe readers (`git.rs` 267-309, `forge.rs` 674-722) | a panic in a reader thread | not propagated: `join().unwrap_or_default()` gives empty output. The threads only `read_to_end` into a `Vec`, so the only panic is allocation failure, which aborts |
| `emit` (write and flush stdout and stderr) | no: errors are ignored, and `ExitCode::from(u8::try_from(status).unwrap_or(1))` | a closed stdout is not an error (Rust ignores `SIGPIPE`) |

Outside the mapping, because these are aborts and not panics: a stack overflow, where the JSON readers bound nesting (D-008, D-011); an
allocation failure; and a panic while unwinding. `workflow-core-protocol-cli` and `workflow-core-state-cli` are unchanged aliases and have
no mapping (a panic exits 101).

### Parity cases (`wcli-*`)

There are 42 CLI cases, using only existing harness machinery: CLI cases, `{PYTHON}`, `{WF}`, `{RUST_TARGET}` and `sh -c` wrappers. No
case lists a defect, and no case edits an existing case.

- **`wcli-top-*` (10): the binary's own words.** They have no Python counterpart. The Python side is `python3 -c` writing the bytes this
  page documents, so `both` checks the binary against this page.
- **`wcli-protocol-*` (18).** Copies of `protocol-p5a/p6/p7/p8/p9b` cases with the Rust side `{RUST_TARGET}/workflow protocol ...`:
  - each of the six operations with exit status 0, plus statuses 1, 2 and 3;
  - a removed working directory, a relative `--repo-root` and a subdirectory;
  - no argument, `--version` or `state` after the word;
  - the launcher form.
- **`wcli-state-*` (14).** Copies of `git5g3-cli` cases:
  - statuses 0, 1 (a JSON row and an escaping exception) and 2;
  - a removed working directory;
  - `prog` both ways. Help, no argument, a missing value, two options of the group, and `protocol` or `--version` after the word run
    through the launcher (`prog` `workflow_state.py`, against the plain script) or directly (`prog` `workflow state`, against the script
    run with `sys.argv[0] = 'workflow state'`).
- **The launcher form.** On the Rust side, `python3 -c` runs `os.execv(binary, ["scripts/workflow_<x>.py", "<word>", ...])`, the A3
  contract above.

The 847 existing protocol and state CLI cases keep running `workflow-core-protocol-cli` and `workflow-core-state-cli`. They are
re-pointed to `workflow protocol` and `workflow state` after refactor B2 re-encodes the case directories. `parity.py binaries` already
lists `workflow`, because the new cases run it.
