"""Wrappers for Manager functions whose arguments or result JSON cannot carry.

A case names `manager_wrappers.<name>`, or `workflow_manager.<module>.<function>` directly when
no conversion is needed. A wrapper only converts (a `Path`, a set in a stated order); it never
catches a refusal and never decides anything. Import the Manager inside the wrapper, so that
one case loads only what it tests.
"""


def parity_echo(value):
    """The demonstration op: the value, through both encodings. No Manager code."""
    return value


def parse_manifest_manager(text):
    from workflow_manager import release

    return release.parse_manifest_manager(text.encode("utf-8"))
