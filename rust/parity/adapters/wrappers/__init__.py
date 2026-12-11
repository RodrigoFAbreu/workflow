"""The parity wrappers, one module per slice (`<slice>.py`), and `_common.py`, the helpers that
more than one slice's wrappers use.

A function case names a wrapper as `parity_wrappers.<name>` (`function.python` in case.json);
`adapters/parity_wrappers.py` imports every slice module here, so each wrapper is reached under
that name. A slice adds its wrappers to its own module only (README.md, "Wrapper modules")."""
