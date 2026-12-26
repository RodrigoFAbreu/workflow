
import inspect
import json
import re
import subprocess
import sys
from pathlib import Path

INTERFACE = json.loads(INTERFACE_JSON)
ROLES = {"plan": "LOCAL_MODEL_PLAN_REVIEW", "implementation": "LOCAL_MODEL_IMPLEMENTATION_REVIEW"}


class Refuse(Exception):
    def __init__(self, cause, cls=None, message=""):
        super().__init__(message)
        self.cause, self.cls, self.message = cause, cls, message


def refuse_from(exc, cause="workflow_refused"):
    return Refuse(cause, type(exc).__name__, str(exc))


def modules():
    import workflow_fingerprint
    import workflow_state
    return {"workflow_state": workflow_state, "workflow_fingerprint": workflow_fingerprint}


def probe(mods):
    for module_name, functions in INTERFACE.items():
        for name, expected in functions.items():
            function = getattr(mods[module_name], name, None)
            if function is None:
                raise Refuse("recorder_interface_changed", None, f"{module_name}.{name} does not exist")
            found = tuple(inspect.signature(function).parameters)
            if found != tuple(expected):
                raise Refuse("recorder_interface_changed", None,
                             f"{module_name}.{name} takes {list(found)}, the recorder calls it with {list(expected)}")


def git(root, *args):
    return subprocess.run(["git", *args], cwd=root, stdin=subprocess.DEVNULL, capture_output=True, check=False)


def guards(root, stage, wid, mods):
    """The command's version, phase and bundle guards, in its order. Writes
    nothing. Returns the values the header needs."""
    ws, fp = mods["workflow_state"], mods["workflow_fingerprint"]
    try:
        state = json.loads((root / "docs/ai-workflow/WORKFLOW_STATE.json").read_text(encoding="utf-8"))
        wi = state["work_items"][wid]
    except (OSError, ValueError, KeyError) as exc:
        raise refuse_from(exc)
    advisory = None
    if stage == "implementation":
        if wi.get("governing_workflow_version") != "2.2" or wi.get("phase") != "AWAITING_LOCAL_IMPLEMENTATION_REVIEW":
            raise Refuse("recorder_branch_unsupported", None,
                         f"{wid} is at phase {wi.get('phase')!r}, governing version "
                         f"{wi.get('governing_workflow_version')!r}: the command routes it to its advisory branch")
        try:
            ws.validate_local_implementation_review_preconditions(wi)
        except Exception as exc:
            raise refuse_from(exc)
        staged = git(root, "diff", "--cached", "--name-only", "-z")
        if staged.returncode != 0:
            raise Refuse("workflow_refused", "GitError", staged.stderr.decode("utf-8", "replace").strip())
        if staged.stdout:
            names = [n for n in staged.stdout.decode("utf-8", "replace").split("\0") if n]
            raise Refuse("recorder_index_dirty", None, f"the index holds staged content: {', '.join(names[:5])}")
    else:
        try:
            ws.validate_local_plan_review_preconditions(wi)
        except Exception as exc:
            raise refuse_from(exc)
    try:
        bundle_rel = fp.resolve_bundle_dir(root, wid, stage="plan") if stage == "plan" else fp.resolve_bundle_dir(root, wid)
        bundle_dir = root / bundle_rel
        manifest = bundle_dir / "MANIFEST.md"
        fp.assert_local_generation_matches(root, manifest)
        fp.assert_bundle_not_rejected(root, wid)
    except Exception as exc:
        raise refuse_from(exc)
    try:
        if stage == "implementation":
            fresh = ws.verify_implementation_review_bundle(root, wid, state=state)
            bundle_id, content_id = fresh["bundle_id"], fresh["review_content_id"]
        else:
            bundle_id = fp.compute_bundle_id(bundle_dir)[0]
            content_id = fp.compute_review_content_id_plan_stage_for_work_item(root, wid)[0]
            fields = fp.read_plan_stage_manifest_fields(manifest)
            for label, fresh_value, recorded in (("bundle_id", bundle_id, fields.get("bundle_id")),
                                                 ("review_content_id", content_id, fields.get("review_content_id"))):
                if fresh_value != recorded:
                    raise Refuse("recorder_identity_mismatch", None,
                                 f"{label}: MANIFEST.md records {recorded!r}, the bundle recomputes to {fresh_value!r}")
    except Refuse:
        raise
    except Exception as exc:
        name = type(exc).__name__
        raise refuse_from(exc, "recorder_identity_mismatch" if name == "ImplementationReviewBundleUnverifiedError"
                          else "workflow_refused")
    if stage == "plan":
        try:
            advisory = ws.validate_local_plan_review_preconditions_bound(root, wi)
        except Exception as exc:
            raise refuse_from(exc)
    try:
        feedback = root / fp.resolve_feedback_dir(root, wid) / "REVIEW_FEEDBACK.md"
        existing = feedback.read_text(encoding="utf-8") if feedback.is_file() else None
        fp.assert_feedback_not_owned_by_other_work_item(existing, work_item_id=wid, state=state)
    except Exception as exc:
        raise refuse_from(exc, "recorder_feedback_foreign"
                          if type(exc).__name__ == "FeedbackOwnedByOtherWorkItemError" else "workflow_refused")
    counts = (wi.get("review_round_counts") or {}).get(stage) or {}
    revision_key = "plan_revision" if stage == "plan" else "implementation_revision"
    return state, wi, {
        "bundle_id": bundle_id, "review_content_id": content_id, "base_commit": wi["base_commit"],
        "work_item_id": wid, "reviewer_role": ROLES[stage],
        "revision_label": "Plan revision reviewed:" if stage == "plan" else "Implementation revision reviewed:",
        "revision": str(wi.get(revision_key)), "round": int(counts.get("local", 0)) + 1,
        "advisory": advisory,
        "gate": ws.review_stage_gate_context(root, state, wid, stage),
    }


def header_value(text, label):
    head = text.split("\n## ", 1)[0]
    for line in head.splitlines():
        if line.startswith(label):
            return line[len(label):].strip()
    return None


def do_check(root, stage, wid):
    mods = modules()
    probe(mods)
    _state, _wi, values = guards(root, stage, wid, mods)
    return values


def do_record(root, stage, wid, verdict_file):
    mods = modules()
    probe(mods)
    ws, fp = mods["workflow_state"], mods["workflow_fingerprint"]
    text = Path(verdict_file).read_bytes().decode("utf-8")
    status = header_value(text, "Status:")
    now = header_value(text, "Completed at:")
    if status not in ("APPROVE", "REVISE", "BLOCK") or not now:
        raise Refuse("workflow_refused", "MalformedVerdictError", "the composed verdict has no Status: or Completed at: line")
    state, wi, values = guards(root, stage, wid, mods)
    for label, key in (("Reviewed bundle ID:", "bundle_id"), ("Reviewed base commit:", "base_commit"),
                       ("Work item:", "work_item_id"), ("Reviewed review_content_id:", "review_content_id"),
                       ("Reviewer role:", "reviewer_role"), ("Review round:", "round")):
        if header_value(text, label) != str(values[key]):
            raise Refuse("recorder_identity_mismatch", None,
                         f"{label} {header_value(text, label)!r} is not the recomputed {values[key]!r}")
    try:
        fp.assert_bundle_not_rejected(root, wid)
        feedback_dir = root / fp.resolve_feedback_dir(root, wid)
        feedback = feedback_dir / "REVIEW_FEEDBACK.md"
        existing = feedback.read_text(encoding="utf-8") if feedback.is_file() else None
        fp.assert_feedback_not_owned_by_other_work_item(existing, work_item_id=wid, state=state)
    except Exception as exc:
        raise refuse_from(exc, "recorder_feedback_foreign"
                          if type(exc).__name__ == "FeedbackOwnedByOtherWorkItemError" else "workflow_refused")
    try:
        fp.ensure_feedback_dir(root, wid)
        fp.assert_verdict_well_formed(text)
        ws._write_review_feedback_atomically(feedback, text)
        rel = feedback.relative_to(root).as_posix()
        writer = ws.record_local_plan_review if stage == "plan" else ws.record_local_implementation_review

        def mutator(current):
            return writer(
                current, wid, verdict=status, bundle_id=values["bundle_id"],
                review_content_id=values["review_content_id"], round=values["round"], now=now,
                audit=ws.local_review_audit(root, current, wid, stage, feedback_text=text, feedback_path=rel),
                verdict_text=text)

        written = ws.state_transaction(root, mutator)
    except Exception as exc:
        raise refuse_from(exc)
    item = written["work_items"][wid]
    answer = {"ok": True, "status": status, "phase": item["phase"], "round": values["round"],
              "feedback_path": rel, "state_revision": item.get("state_revision"), "committed": None}
    if stage == "implementation" and status == "REVISE":
        try:
            answer["committed"] = ws.commit_pending_applying_review_feedback_entry(root, wid, attribution=())
        except Exception as exc:
            raise Refuse("recorder_commit_pending", type(exc).__name__, str(exc))
    return answer


def do_commit_pending(root, wid):
    mods = modules()
    probe(mods)
    try:
        committed = mods["workflow_state"].commit_pending_applying_review_feedback_entry(root, wid, attribution=())
    except Exception as exc:
        raise Refuse("recorder_commit_pending", type(exc).__name__, str(exc))
    return {"ok": True, "committed": committed}


def do_carry_state(root, wid, payload_file):
    mods = modules()
    probe(mods)
    ws = mods["workflow_state"]
    payload = json.loads(Path(payload_file).read_bytes().decode("utf-8"))
    before, after = payload["before"], payload["after"]

    def mutator(current):
        entry = current["work_items"].get(wid)
        if entry == after:
            return current
        if entry != before:
            raise Refuse("carry_managed_changed", None, f"the entry of {wid} in the state file is not the one carried in")
        fresh = dict(current)
        fresh["work_items"] = {**current["work_items"], wid: after}
        return fresh

    try:
        current = json.loads((root / "docs/ai-workflow/WORKFLOW_STATE.json").read_text(encoding="utf-8"))
        if current["work_items"].get(wid) == after:
            return {"ok": True, "written": False}
        ws.state_transaction(root, mutator)
    except Refuse:
        raise
    except Exception as exc:
        raise refuse_from(exc)
    return {"ok": True, "written": True}


def main(argv):
    operation, stage, wid = argv[0], argv[1], argv[2]
    root = Path.cwd()
    try:
        if operation == "commit_pending":
            answer = do_commit_pending(root, wid)
        elif operation == "carry_state":
            answer = do_carry_state(root, wid, argv[3])
        elif operation == "check":
            answer = {"ok": True, **do_check(root, stage, wid)}
        else:
            answer = do_record(root, stage, wid, argv[3])
    except Refuse as refusal:
        answer = {"ok": False, "cause": refusal.cause, "class": refusal.cls, "message": refusal.message}
    except Exception as exc:
        answer = {"ok": False, "cause": "workflow_refused", "class": type(exc).__name__, "message": str(exc)}
    sys.stdout.write(json.dumps(answer, sort_keys=True) + "\n")


main(sys.argv[1:])
