# Protocol launcher

This is the protocol half of the launcher mechanism. It is inactive until the
release cutover; the scripts in `scripts/` remain the shipped implementation.
The cutover must package the helper and include it in private copies, and use
`workflow_protocol_main.py` as the module's main block. Launchers resolve their
own path before loading the helper so symlinked launchers find the packaged file.

The executable is selected in order: `WORKFLOW_PRIVATE_EXECUTABLE` (consumed
before execution), the last explicit root accepted by the complete legacy
protocol parser, then the current directory. Root candidates use
`scripts/workflow` beneath the root. The selected candidate is final; there is
no directory or PATH search. Relative paths use the invocation directory.

A successful exec preserves streams, working directory, exit status and signal
termination. On failure the generic launcher prints one diagnostic with the selected path
and OS reason to stderr, then returns the failure callback’s result, or 1 if
there is no callback. The protocol callback prints the frozen module’s
`internal_error` envelope to stdout and returns its internal-error exit code.
A parser failure provides no root hint, so discovery uses the current directory. Rust's release identity is set
at build time with `WORKFLOW_RELEASE_VERSION`, defaulting to `2.29.22`.

## Cutover difference

Python's protocol runs the code of the script that was invoked (it imports from
its own directory) against `--repo-root`. The launcher runs the target's
executable, `<root>/scripts/workflow`, and never looks in its own directory. So
`<A>/scripts/workflow_protocol.py --repo-root <B>` runs release A under Python
and release B through the launcher. The Controller's private runs set
`WORKFLOW_PRIVATE_EXECUTABLE`, and the Manager runs the scripts from the target
root, so both select the same release either way. The test
`test_explicit_root_wins_over_launcher_directory` pins this choice.

## Retention launcher

The inactive retention main block selects `scripts/workflow` under the last
`--repo-root` accepted by the subcommand grammar, resolving relative roots from
cwd. Without an explicit root, it selects the invoked script's repository and
injects that root as an explicit `--repo-root` for the subcommand. Direct
`workflow retention` invocations default to the Git worktree top level, then
cwd. The private executable handoff takes precedence and is consumed before
exec. A failure prints one line with the selected path and reason to stderr and
exits 1. The Manager's cwd is the target root. The canonical `workflow_retention.py` name retains its
usage spelling; under Q-O3, a renamed `.py` launcher uses its own basename in
Rust usage. The complete Python module and its in-process interface remain in
place; only the main block is replaced at cutover.

## Checkout root

The state, fingerprint, backlog and prepare-review launchers take the nearest
folder at or above the current one that has a `.git` (a folder or a file), with
links resolved. When that folder or its `.git` belongs to another user, or there
is none, they take the current folder. They read the folders and start no
program for it. Only the folders count: the `GIT_*` variables, `safe.directory`
and what is in the `.git` do not change the choice. So a folder inside `.git`
and a bare repository inside a checkout select that checkout.
`test_checkout_root.py` pins this.

## State and fingerprint

The inactive state and fingerprint main blocks select `scripts/workflow` under
the checkout root ("Checkout root", above). The private executable
handoff takes precedence. An execution failure prints one path and reason on
stderr, produces no stdout, and exits 1.

Python runs the invoked script's own code. The cutover block runs
`<checkout root>/scripts/workflow`. For example, `--help` from a
directory outside any Git repository without a `scripts/workflow` prints usage
under Python but exits 1 through the launcher.

At cutover the full Python modules remain available for in-process imports,
including the Controller's functions, signatures, constants and source literals;
only their main blocks change.

`python3 -I scripts/workflow_state.py` fails with `ModuleNotFoundError` before
any main block runs, because the module imports `workflow_fingerprint` from its
own directory and isolated mode leaves that directory off `sys.path`. The frozen
script behaves the same, and the cutover leaves the module body unchanged. The
`-I` tests therefore put the copied directory on `sys.path` before running the
module.

## Backlog

The inactive backlog main block selects the last explicit `--repo-root` accepted
by the legacy parser, resolving relative roots from cwd. When the full parse fails,
it still keeps an explicit `--repo-root` so that root's binary reports the usage
error. Otherwise it uses the checkout root ("Checkout root", above). The private
handoff takes precedence. An execution failure writes one path and reason to stderr, emits no
stdout and exits 1. The full Python module and its in-process interfaces remain
available; only the main block changes at cutover.

Q-O3 = A: usage uses the launcher basename, including nested usage. The canonical
`workflow_backlog.py` retains Python's program name; a renamed `.py` launcher
uses its new basename. Direct `workflow backlog` keeps `workflow_backlog.py`.
A launcher whose name does not end in `.py` (for example a symlink without the
extension) prints `workflow_backlog.py`, where Python prints the invoked name.

## Prepare-review launcher

The inactive `prepare-ai-review.sh` selects `WORKFLOW_PRIVATE_EXECUTABLE` first
and consumes it, otherwise `scripts/workflow` under the checkout root
("Checkout root", above). The selected path is final;
a failure prints one diagnostic to stderr and exits 1. The exec preserves the
original launcher spelling for usage; direct invocation prints `workflow
prepare-review`. The generator declaration `# state_writer: false` is retained.

Outside a worktree, or when the binary is missing, the launcher's one-line
failure replaces the frozen script's usage and not-a-repository messages (exit 1
either way). If the binary exists but cannot be executed, Bash prints its own
diagnostic, also with exit 1.
