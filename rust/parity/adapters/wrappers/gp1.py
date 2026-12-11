"""Parity wrappers: workflow_gate_policy (port slice GP-1).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""


# --- workflow_gate_policy (port slice GP-1) ---------------------------------------------------
# Most functions take decoded JSON and are called directly; these wrappers carry what JSON
# cannot: a `bytes` argument as a Latin-1 string, the `*parts` of `key_string`, and the
# evidence `_next_seq` changes in place (answered with the new value).
import workflow_gate_policy as gate_policy  # noqa: E402


def gp_parse_gp(raw):
    return list(gate_policy._parse_gp(raw.encode("latin-1")))


def gp_parse_policy_bytes(raw):
    return gate_policy._parse_policy_bytes(raw.encode("latin-1"))


def gp_key_string(parts):
    return gate_policy.key_string(*parts)


def gp_next_seq(evidence):
    seq = gate_policy._next_seq(evidence)
    return [evidence, seq]
