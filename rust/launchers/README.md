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
