"""What a run compares live: the one decision, without Git, network or files.

`check` always runs every case. This says for which cases the two programs also run side by side
(`both`). actions_runs.py finds the inputs, parity_ci.py turns the answer into case ids; the
workflows only call them. The table is in rust/parity/README.md, "What runs live", and
test_live_plan.py holds it."""

EVERYTHING = "everything"  # every case of the component
CHANGED = "changed"        # the cases that the diff can affect
OWN = "own"                # the cases whose own directory changed; a full run is still needed
STAMPS = "stamps"          # the cases that no recording stamp covers

#: The state of the full live runs on main (actions_runs.py), and the reason that it gives.
GREEN = "green"
STALE = "stale"
RED = "red:"  # followed by the run's id


def audit_reason(state):
    """Why `state` sends every case live; None when the newest full live run is green and recent."""
    if state == GREEN:
        return None
    if state == STALE:
        return "audit-stale"
    if isinstance(state, str) and state.startswith(RED):
        return "audit-red"
    return "audit-unavailable"


def decide(event, *, forced=False, release=False, audit=None, base=None, every=False, workflow=True):
    """(which cases run live, the reason when it is every case).

    forced    a full run was asked for (force_full, bytecode_proof)
    release   the commit will publish a release
    audit     GREEN, STALE, RED + a run id; anything else means that it could not be read
    base      a push: the last commit of main whose run ended green, or nothing
    every     whether the diff reaches what every case runs; None when there is no diff
    workflow  whether this is the Workflow's corpus, which is too large to run whole for a pull request
    """
    if forced or event == "schedule":
        return EVERYTHING, "forced-full"
    if release and event != "pull_request":
        return EVERYTHING, "release"
    if reason := audit_reason(audit):
        return EVERYTHING, reason
    if event == "push" and not base:
        return EVERYTHING, "no-green-base"
    if event in ("pull_request", "push"):
        if every is None:
            return EVERYTHING, "diff-unavailable"
        return (OWN if every and workflow and event == "pull_request" else CHANGED), None
    return STAMPS, None  # a dispatch without force_full
