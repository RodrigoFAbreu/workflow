"""Convert usage call arguments and results to the parity frame's types."""

from pathlib import Path

from controller import usage_record, worker_stream


def load(path):
    return usage_record.load(Path(path))


def from_claude_results(*args, **kwargs):
    return usage_record.from_claude_results(*args, **kwargs).to_dict()


def from_claude_block(*args, **kwargs):
    return usage_record.from_claude_block(*args, **kwargs).to_dict()


def from_codex_rollouts(*args, **kwargs):
    return usage_record.from_codex_rollouts(*args, **kwargs).to_dict()


def batch(name, calls):
    """Run several calls of one usage function and return their results in order."""
    functions = {
        "usage_record.cost_of": usage_record.cost_of,
        "usage_record.reasoning_tokens": usage_record.reasoning_tokens,
        "usage_record.parse_rollout": usage_record.parse_rollout,
        "usage_record.from_codex_rollouts": from_codex_rollouts,
        "worker_stream.session_telemetry": worker_stream.session_telemetry,
    }
    function = functions[name]
    return [function(*call["args"], **call["kwargs"]) for call in calls]


def _stream_data(data):
    return bytes.fromhex(data["hex"]) if isinstance(data, dict) else data.encode("utf-8")


def _stream_facts(facts):
    return worker_stream.SupervisorFacts(**facts) if isinstance(facts, dict) else facts


def _describe_stream(stream, ending):
    return {
        "offset": stream.offset,
        "line_count": stream.line_count,
        "turns": [vars(turn) for turn in stream.turns],
        "turn_open": stream.turn_open,
        "results": stream.results,
        "malformed_lines": stream.malformed_lines,
        "unknown_events": list(stream.unknown_events.values()),
        "tasks": {key: vars(task) for key, task in stream.tasks.items()},
        "wakeups": {key: vars(wakeup) for key, wakeup in stream.wakeups.items()},
        "wakeup_stops": stream.wakeup_stops,
        "brackets": [{**vars(bracket), "broken": bracket.broken} for bracket in stream.brackets],
        "anomalies": stream.anomalies,
        "ignored_settlements": stream.ignored_settlements,
        "rejected_limits": stream.rejected_limits,
        "open_tasks": stream.open_tasks(),
        "owned_work": stream.owned_work(),
        "has_owned_work": stream.has_owned_work(),
        "quiescent": stream.quiescent(),
        "snapshot": stream.snapshot(),
        "usage_limit": stream.usage_limit(),
        "diagnosis": stream.diagnosis(ending=ending),
    }


def read_stream(data, facts=None, ending=None):
    """Expose the complete state and diagnosis of a stream."""
    return _describe_stream(worker_stream.read_stream(_stream_data(data), _stream_facts(facts)), ending)


def read_stream_chunks(data, cuts, facts=None, ending=None, recover=False):
    """Feed at byte offsets and expose progress before EOF and final state."""
    data = _stream_data(data)
    facts = _stream_facts(facts)
    stream = worker_stream.WorkerStream()
    after_feeds = []
    start = 0
    for end in [*cuts, len(data)]:
        errors = []
        try:
            stream.feed(data[start:end])
        except Exception as error:
            if not recover:
                raise
            errors.append(f"{type(error).__name__}: {error}")
        after_feeds.append([stream.offset, stream.line_count, *errors])
        start = end
    stream.finish()
    if facts is not None:
        stream.settle_wakeups(facts.settled_wakeups)
    return {"after_feeds": after_feeds, "stream": _describe_stream(stream, ending)}


def classify(data, *, mode, facts=None, returncode):
    """Classify a stream with optional supervisor facts."""
    return worker_stream.classify(
        _stream_data(data), mode=mode, facts=_stream_facts(facts), returncode=returncode)


def classify_with_escaped_result_text(data, *, mode, returncode):
    """Show a lone surrogate in final result text as an escape in the UTF-8 frame."""
    outcome, result, diagnosis = classify(data, mode=mode, returncode=returncode)
    result["result"] = result["result"].encode("utf-8", "backslashreplace").decode("utf-8")
    return outcome, result, diagnosis


def stream_batch(calls):
    """Run independent stream calls in order, preserving any exceptions."""
    operations = {
        "worker_stream.read_stream": read_stream,
        "worker_stream.read_stream_chunks": read_stream_chunks,
        "worker_stream.classify": classify,
    }
    results = []
    for call in calls:
        try:
            result = operations[call["op"]](*call["args"], **call["kwargs"])
        except Exception as error:
            result = {"exception": type(error).__name__, "message": str(error)}
        results.append(result)
    return results
