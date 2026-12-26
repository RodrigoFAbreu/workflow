#!/usr/bin/env python3
"""The cases of `functional_review` (`c16-*`): the wrapper that they call, and the scene that they run in.

1. `calls([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op
   `functional.calls` does. An outcome is {"ok": VALUE}, {"refused": {...}} or {"raised": "Class: text"},
   with "asked", the paths that a checklist's reader was asked for, when the call has one.
   NAME is a function of the module, or
       "constants"
       "line"        what each pattern of the reader makes of one line
       "outcomes"    `outcome_of` with the flows of `defect_entries` and `environment_entries`
   A flow is [ID, LABEL, TEXT], an entry an object with the fields of `Entry`, a refused pattern
   [PATTERN, REASON]. The files that a checklist can link to are {PATH: TEXT or null}; null is no
   reader. Bytes are a text or {"hex": BYTES}.

2. `functional_wrappers.py SCENE -- COMMAND [ARG ...]` makes the files of SCENE in an empty directory, runs
   COMMAND (one side) there once with all calls, and prints each call and its outcome.

SCENE is {"files": [ACTION, ...], "calls": [CALL, ...]}. An ACTION is
    {"write": PATH, "text" or "hex" or "json": CONTENT, "mode": "000"}, {"dir": PATH, "mode": "000"},
    {"link": PATH, "to": TARGET} or {"fifo": PATH}
and a text anywhere in SCENE may be made here:
    {"repeat": TEXT, "times": N}, {"join": [TEXT, ...]}, {"lines": [TEXT, ...]}
    {"checklist": TEXT}     a document whose checklist section holds TEXT
"""
import json
import os
import re
import subprocess
import sys
from pathlib import Path

CONSTANTS = (
    "ACTION_ID", "SATISFIED_BY", "ROW", "JOB_KIND", "RESULT_KIND", "RESULTS_FILE", "CAUSE_TIMEOUT", "CAUSE_LEFT_OUT",
    "FLOW_ID_PREFIX", "SECTION_TITLE", "EMPTY_NAME", "LABEL_RULE", "UNREAD_FLOW_SHAPE", "UNREAD_FLOW_FIX",
    "HOST_RERUN_AREA", "HOST_SETUP_AREA", "ROUND_BOUND", "MAX_RESULTS_BYTES", "LOG_EXCERPT_CHARS", "SUMMARY_LIMIT",
    "EVIDENCE_NAMES", "NEAR_MISS_HEADINGS", "OUTCOMES", "FAULT_GATES", "GATES", "STATUSES", "REASONS", "NEVER_FLOWS",
    "FLOW_SHAPES", "QUALIFIERS", "SANDBOX_LIMITS", "SHARED_SANDBOX_LIMITS")
#: The patterns that only say yes or no, in the order of the Rust op.
TESTS = ("_LABEL_RE", "_OLD_LABEL_RE", "_BOLD_LABELLED_RE", "_SECTION_END_RE", "_REGION_OPEN_RE", "_BOLD_FLOW_RE",
         "_FLOWS_BOLD_RE", "_FLOWS_INTRODUCER_RE", "_SEPARATOR_RE", "_FENCE_ONLY_RE", "_FIRST_WORD_EXIT_RE")


# ------------------------------------------------------------------ the wrapper

def raw(value):
    return bytes.fromhex(value["hex"]) if isinstance(value, dict) else value.encode("utf-8")


def shown_bytes(value):
    return None if value is None else {"hex": value.hex()}


def line(fr, text):
    def fence(pattern):
        found = pattern.match(text)
        return found and [len(found[1]), found[2]]

    def mark(pattern):
        found = pattern.match(text)
        return found and (["label", found["label"]] if found["label"] else ["token", found["token"]])

    flow = fr._HEADING_FLOW_RE.match(text)
    label = fr._FLOW_LABEL_RE.match(text)
    link = fr._LINK_RE.match(text)
    heading = fr._heading(text, False)
    return {"fence": fence(fr._FENCE_RE), "loose_fence": fence(fr._LOOSE_FENCE_RE), "heading": heading,
            "bold": mark(fr._BOLD_RE), "heading_mark": mark(fr._HEADING_MARK_RE), "numbered": mark(fr._NUMBERED_RE),
            "after_flow": text[flow.end():] if flow else None, "flow_label": label and label["label"],
            "flow_word": re.match(r"[^ \t.:)]*", text).group(), "link": link and link["target"],
            "is": [getattr(fr, name).match(text) is not None for name in TESTS]}


def call(name, args, asked):
    from controller import functional_review as fr

    def flows(value):
        return [fr.Flow(*item) for item in value]

    def shown_flows(found):
        return [[flow.flow_id, flow.label, flow.text] for flow in found]

    def entry(value):
        content = value.get("log_content")
        return fr.Entry(value["flow_id"], value["status"], value["summary"], value.get("reason"),
                        Path(value["log_path"]), value["log_digest"], None if content is None else raw(content),
                        value.get("rerun"))

    def shown_entries(found):
        return [{**vars(item), "log_path": str(item.log_path), "log_content": shown_bytes(item.log_content)}
                for item in found]

    if name in ("read_flows", "host_setup"):
        text, files = (*args, None)[:2]
        read = None
        if files is not None:
            asked.append([])

            def read(path):
                asked[0].append(path)
                return files.get(path)
        found = getattr(fr, name)(text, read_file=read)
        return shown_flows(found) if name == "read_flows" else found
    if name == "constants":
        return {key: getattr(fr, key) for key in CONSTANTS}
    if name == "line":
        return line(fr, *args)
    if name == "checklist_section":
        found = fr.checklist_section(*args)
        return found and vars(found)
    if name == "host_commands":
        return fr.host_commands(fr.Flow("flow-1", "1", *args))
    if name in ("sha256_bytes", "git_blob_id"):
        return getattr(fr, name)(raw(*args))
    if name == "sha256_file":
        return fr.sha256_file(Path(*args))
    if name == "validate_results":
        return shown_entries(fr.validate_results(Path(args[0]), flows(args[1])))
    if name == "not_run_log":
        given, cause, job, seconds = args
        return shown_bytes(fr.not_run_log(*flows(given), cause=cause, job_id=job, timeout_seconds=seconds))
    if name == "complete_entries":
        folder, given, entries, timed_out, job, seconds = args
        return shown_entries(fr.complete_entries(Path(folder), flows(given), [entry(item) for item in entries],
                                                 timed_out=timed_out, job_id=job, timeout_seconds=seconds))
    if name == "log_excerpt":
        return fr.log_excerpt(entry(args[0]), *args[1:])
    if name == "evidence_input":
        given, head, blob, job, ran_at, version = args
        return fr.evidence_input(entry(given), head=head, ran_at=ran_at, job_id=job, version=version,
                                 checklist_blob=blob)
    if name == "outcomes":
        entries = [entry(item) for item in args[0]]
        return [fr.outcome_of(entries), [item.flow_id for item in fr.defect_entries(entries)],
                [item.flow_id for item in fr.environment_entries(entries)]]
    if name == "findings_text":
        entries, given, head, blob, job = args
        return fr.findings_text([entry(item) for item in entries], flows(given), head=head, checklist_blob=blob,
                                job_id=job)
    if name == "as_mapping":
        return fr.as_mapping(entry(*args))
    if name == "derive_writable_locations":
        admitted, refused = fr.derive_writable_locations(*args)
        return [admitted, [[item.pattern, item.reason] for item in refused]]
    if name == "tester_prompt":
        given, options = args
        options = {**options, "clone_dir": Path(options["clone_dir"]), "output_dir": Path(options["output_dir"]),
                   "refused": [fr.RefusedPattern(*item) for item in options["refused"]]}
        return fr.tester_prompt(flows(given), **options)
    return getattr(fr, name)(*args)


def calls(requests):
    from controller.errors import ControllerError

    out = []
    for name, *args in requests:
        asked = []
        try:
            answer = {"ok": call(name, args, asked)}
        except ControllerError as exc:
            answer = {"refused": {"class": type(exc).__name__, "code": exc.code, "message": exc.message,
                                  "evidence": exc.evidence}}
        except (OSError, ValueError, TypeError) as exc:
            answer = {"raised": f"{type(exc).__name__}: {exc}"}
        out.append({**answer, **({"asked": asked[0]} if asked else {})})
    return out


# -------------------------------------------------------------------- the scene

def made(value):
    """`value` with the texts that are made here."""
    if isinstance(value, list):
        return [made(item) for item in value]
    if not isinstance(value, dict):
        return value
    if set(value) == {"repeat", "times"}:
        return value["repeat"] * value["times"]
    if set(value) == {"join"}:
        return "".join(made(value["join"]))
    if set(value) == {"lines"}:
        return "\n".join(made(value["lines"]))
    if set(value) == {"checklist"}:
        return f"# Active\n\n## Functional review checklist\n\n{made(value['checklist'])}\n\n## Next\n\nnot a flow\n"
    return {key: made(item) for key, item in value.items()}


def act(root, action):
    kind = next(key for key in ("write", "dir", "link", "fifo") if key in action)
    path = root / action[kind]
    path.parent.mkdir(parents=True, exist_ok=True)
    if kind == "link":
        path.symlink_to(action["to"])
    elif kind == "fifo":
        os.mkfifo(path)
    elif kind == "dir":
        path.mkdir()
    elif "hex" in action:
        path.write_bytes(bytes.fromhex(action["hex"]))
    else:
        path.write_text(json.dumps(action["json"]) if "json" in action else action["text"], "utf-8", newline="")
    if "mode" in action:
        path.chmod(int(action["mode"], 8))


def shortened(text):
    return re.sub(r"(.)\1{199,}", lambda found: f"<{len(found[0])} times {found[1]}>", text)


def main(argv):
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    root.mkdir()
    actions = made(spec.get("files", []))
    for action in actions:
        act(root, action)
    requests = made(spec["calls"])
    request = {"op": "functional.calls", "args": [requests], "kwargs": {}}
    done = subprocess.run(argv[2:], input=json.dumps(request).encode("utf-8"), cwd=root, capture_output=True,
                          timeout=100)
    for action in actions:  # so that the harness can remove them
        if "mode" in action:
            (root / next(iter(action.values()))).chmod(0o700)
    tag, _, payload = done.stdout.partition(b"\n")
    if done.returncode or done.stderr or tag != b"#json":
        sys.stderr.write(done.stderr.decode("utf-8", "replace") + f"the side exited {done.returncode}\n")
        return 3
    for request, answer in zip(requests, json.loads(payload), strict=True):
        print(shortened("== " + json.dumps(request)))
        (kind, value), *more = answer.items()
        # A text by its lines, everything else on one line with its keys in their order.
        lines = value.split("\n") if isinstance(value, str) else [value]
        print("\n".join(shortened(f"{kind} {json.dumps(item)}") for item in lines))
        for key, item in more:
            print(f"{key} {json.dumps(item)}")
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
