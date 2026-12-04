"""Python-side wrappers for function cases whose Workflow function takes a
type JSON cannot carry (a `Path`). Resolved by `py_call.py` through the
adapters directory; each wrapper only converts its arguments and calls the
real function, nothing else."""
from pathlib import Path

import workflow_state


def state_load(path):
    """`workflow_state._load_json(Path(path))`; `path` is relative to the case's cwd."""
    return workflow_state._load_json(Path(path))


# --- workflow_fingerprint (port step 2a) -------------------------------------
# Arguments or results JSON cannot carry: a `Path` result becomes `str`, a
# `bytes` argument travels as a Latin-1 string (one character per byte).

import tempfile  # noqa: E402

import workflow_fingerprint as fp  # noqa: E402


def _b(text):
    return text.encode("latin-1")


def fp_naming_work_item(work_item_id, declaration, raised):
    """Raise `raised` ({class, message, path, stage}) inside `naming_work_item`; answer what comes out."""
    cls = getattr(fp, raised["class"])
    try:
        with fp.naming_work_item(work_item_id, declaration):
            if raised["class"] == "UnclassifiedPathError":
                raise cls(raised["message"], raised.get("path"), raised.get("stage"))
            raise cls(raised["message"])
    except Exception as exc:  # noqa: BLE001
        return {
            "class": type(exc).__name__, "message": str(exc),
            "path": getattr(exc, "path", None), "stage": getattr(exc, "stage", None),
        }


def fp_artifacts_path_for_work_item(work_item_id):
    return str(fp.artifacts_path_for_work_item(work_item_id))


def fp_resolve_plan_review_inputs_dir(repo_root, work_item_id):
    return str(fp.resolve_plan_review_inputs_dir(Path(repo_root), work_item_id))


def fp_plan_stage_staging_paths(repo_root, work_item_id, token):
    return {k: str(v) for k, v in fp.plan_stage_staging_paths(repo_root, work_item_id, token).items()}


def fp_pin_dir_for_work_item(repo_root, work_item_id):
    return str(fp._pin_dir_for_work_item(Path(repo_root), work_item_id))


def fp_stage_baseline_root(repo_root, work_item_id):
    return str(fp._stage_baseline_root(repo_root, work_item_id))


def fp_stage_baseline_role_dir(repo_root, work_item_id, role):
    return str(fp._stage_baseline_role_dir(repo_root, work_item_id, role))


def fp_split_lines_preserve_trailing(content):
    lines, trailing = fp._split_lines_preserve_trailing(_b(content))
    return [[x.decode("latin-1") for x in lines], trailing]


def fp_join_lines_preserve_trailing(lines, had_trailing_nl):
    return fp._join_lines_preserve_trailing([_b(x) for x in lines], had_trailing_nl)


def fp_normalize_changed_files_header(content):
    return fp._normalize_changed_files_header(_b(content))


def fp_strip_manifest_self_reference(content):
    return fp._strip_manifest_self_reference(_b(content))


def fp_reject_foreign_bundle_id_field(rel, content):
    return fp._reject_foreign_bundle_id_field(rel, _b(content))


def fp_compute_bundle_id_files(files, manifest_content_override=None):
    """The real `compute_bundle_id` over a scratch directory holding `files`."""
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch) / "bundle"
        root.mkdir()
        for spec in files:
            path = root / spec["rel"]
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(_b(spec["content"]))
            path.chmod(0o755 if spec.get("executable") else 0o644)
        override = None if manifest_content_override is None else _b(manifest_content_override)
        digest, entries = fp.compute_bundle_id(root, manifest_content_override=override)
        return [digest, entries]


def _section(section):
    if isinstance(section, str):
        return section
    return {**section, "diff": _b(section["diff"])}


def fp_render_section(role, section):
    return b"".join(fp._render_section(role, _section(section))).decode("latin-1")


def fp_render_changes_since_review(work_item_id, stage, current_id, current_revision, sections):
    return fp._render_changes_since_review(
        work_item_id=work_item_id, stage=stage, current_id=current_id, current_revision=current_revision,
        sections=[(role, _section(body)) for role, body in sections],
    ).decode("latin-1")
