"""Convert structured arguments and results for the round and report parity calls."""

from dataclasses import asdict
from types import SimpleNamespace

from controller import pr_report, review_rounds


def record_key(record):
    """Expose the sort key as a JSON list."""
    return list(review_rounds.record_key(record))


def split_rounds(snapshot, stage):
    """Expose the named tuple in local, external order."""
    rounds = review_rounds.split_rounds(snapshot, stage)
    return None if rounds is None else list(rounds)


def effective_caps(local, external, deprecated, *, deprecated_given):
    """Expose the named tuple in local, external order."""
    return list(review_rounds.effective_caps(local, external, deprecated, deprecated_given=deprecated_given))


def split_cap_decision(action_id, rounds, caps):
    """Read the count and cap pairs in local, external order."""
    return review_rounds.split_cap_decision(action_id, review_rounds.SplitRounds(*rounds), review_rounds.RoundCaps(*caps))


def anchor_commit(work_item):
    """Expose work item fields as attributes."""
    return pr_report.anchor_commit(SimpleNamespace(**work_item))


def pending_checks(raw, *, row, reason_text):
    """Expose the wait verdict in dataclass field order."""
    return asdict(pr_report.pending_checks(raw, row=row, reason_text=reason_text))


def pending_text(wait, deadline_note=""):
    """Read the wait verdict from its object fields."""
    return pr_report.pending_text(pr_report.Wait(**wait), deadline_note)
