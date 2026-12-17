# Protocol launcher

This is the protocol half of the launcher mechanism. It is inactive until the
release cutover; the scripts in `scripts/` remain the shipped implementation.
The cutover must package the helper and include it in private copies, and use
`workflow_protocol_main.py` as the module's main block.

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
cwd. Without an explicit root it uses the Git worktree top level, or cwd when
Git cannot determine one. The private executable handoff takes precedence and
is consumed before exec. A failure prints one line with the selected path and
reason to stderr and exits 1.

The frozen parser defaults to the invoked script's parent repository. An
absolute launcher invoked from an unrelated cwd instead uses that cwd's Git
root (or cwd); supply `--repo-root` to select the former target. The Manager's
cwd is the target root. The canonical `workflow_retention.py` name retains its
usage spelling; under Q-O3, a renamed `.py` launcher uses its own basename in
Rust usage. The complete Python module and its in-process interface remain in
place; only the main block is replaced at cutover.
