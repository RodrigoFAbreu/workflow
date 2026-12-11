"""Parity wrappers: workflow_protocol (port step 6, slice P1).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""


# --- workflow_protocol (port step 6, slice P1) -------------------------------
# `Row.covers` and `Row.remedy_commands_for` are methods of a catalogue row, which JSON cannot
# carry: the row travels by its id and is looked up as `ROWS_BY_ID[row_id]`.

import workflow_protocol as protocol  # noqa: E402


def protocol_row_covers(row_id, phase, version):
    return protocol.ROWS_BY_ID[row_id].covers(phase, version)


def protocol_remedy_commands_for(row_id, phase, version):
    return protocol.ROWS_BY_ID[row_id].remedy_commands_for(phase, version)
