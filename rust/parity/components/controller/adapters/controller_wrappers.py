"""Wrappers for Controller functions whose arguments or result JSON cannot carry.

A case names `controller_wrappers.<name>`, or `controller.<module>.<function>` directly when
no conversion is needed. A wrapper only converts (a `Path`, a dataclass, a set in a stated
order); it never catches a refusal and never decides anything. Import the Controller inside
the wrapper, so that one case loads only what it tests.
"""
import dataclasses


def parity_echo(value):
    """The demonstration op: the value, through both encodings. No Controller code."""
    return value


def conventional_commit_parse(subject):
    from controller import conventional_commit

    return dataclasses.asdict(conventional_commit.parse(subject))
