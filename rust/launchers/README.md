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
termination. A failed exec exits 1, prints one diagnostic to stderr and writes
an `internal_error` protocol envelope to stdout. The caller supplies the
packaged Python release literal to the launcher. Rust's release identity is set
at build time with `WORKFLOW_RELEASE_VERSION`, defaulting to `2.29.22`.
