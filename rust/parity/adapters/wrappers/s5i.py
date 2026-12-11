"""Parity wrappers: slice 5i: the marker and narrative parser, the sweeps and the early plan checks.

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state


# --- slice 5i: the marker and narrative parser, the sweeps and the early plan checks ------------
# A `MarkdownUnit` and a sweep finding are objects, not JSON: the wrappers answer them as dicts
# (a unit with its children nested), and the unit functions take the document text and a `which`
# (`"doc"` for `document_level_unit`, else the index into `parse_markdown_units`).
def _ps7_unit_view(unit):
    return {
        "level": unit.level, "heading": unit.heading, "own_text": unit.own_text,
        "full_text": unit.full_text, "start_line": unit.start_line,
        "children": [_ps7_unit_view(child) for child in unit.children],
    }


def _ps7_unit(text, which):
    if which == "doc":
        return workflow_state.document_level_unit(text)
    return workflow_state.parse_markdown_units(text)[which]


def ps7_parse_markdown_units(text):
    return [_ps7_unit_view(unit) for unit in workflow_state.parse_markdown_units(text)]


def ps7_document_level_unit(text):
    return _ps7_unit_view(workflow_state.document_level_unit(text))


def ps7_unit_state(text, which):
    return list(workflow_state.unit_state(_ps7_unit(text, which)))


def ps7_find_named_top_level_units(text, names):
    found = workflow_state.find_named_top_level_units(workflow_state.parse_markdown_units(text), names)
    return {name: None if unit is None else _ps7_unit_view(unit) for name, unit in found.items()}


def ps7_key_order_of_find_named_top_level_units(text, names):
    return list(workflow_state.find_named_top_level_units(workflow_state.parse_markdown_units(text), names))


def ps7_check_narrative_content(text, which):
    return workflow_state.check_narrative_content(_ps7_unit(text, which))


def _ps7_governing_view(finding):
    return {"path": finding.path, "offset": finding.offset, "line": finding.line,
            "form": finding.form, "snippet": finding.snippet}


def _ps7_claim_view(finding):
    return {"path": finding.path, "offset": finding.offset, "line": finding.line, "snippet": finding.snippet}


def ps7_find_governing_version_occurrences(path, text, **kwargs):
    found = workflow_state.find_governing_version_occurrences(path, text, **kwargs)
    return [_ps7_governing_view(finding) for finding in found]


def ps7_sweep_governing_version_enumeration(paths_and_texts):
    return [_ps7_governing_view(f) for f in workflow_state.sweep_governing_version_enumeration(paths_and_texts)]


def ps7_find_applying_review_feedback_version_claims(path, text):
    return [_ps7_claim_view(f) for f in workflow_state.find_applying_review_feedback_version_claims(path, text)]


def ps7_sweep_applying_review_feedback_version_claims(paths_and_texts):
    return [_ps7_claim_view(f) for f in workflow_state.sweep_applying_review_feedback_version_claims(paths_and_texts)]


def ps7_key_order_of_plan_named_paths(plan_text):
    return list(workflow_state.plan_named_paths(plan_text))


def _ps7_paths(kwargs):
    kwargs = dict(kwargs)
    if kwargs.get("pin_dir") is not None:
        kwargs["pin_dir"] = Path(kwargs["pin_dir"])
    return kwargs


def ps7__plan_early_check_work_item(repo_root, work_item_id, **kwargs):
    return workflow_state._plan_early_check_work_item(
        Path(repo_root), work_item_id, kwargs.get("state"),
        allow_bound_regeneration=kwargs.get("allow_bound_regeneration", False))


def ps7_assert_plan_checkpoint_anchors(repo_root, work_item_id, **kwargs):
    return workflow_state.assert_plan_checkpoint_anchors(Path(repo_root), work_item_id, **_ps7_paths(kwargs))


def ps7_assert_plan_governing_version_sweep(repo_root, work_item_id, **kwargs):
    return workflow_state.assert_plan_governing_version_sweep(Path(repo_root), work_item_id, **_ps7_paths(kwargs))


def ps7_assert_plan_artifact_declaration_coverage(repo_root, work_item_id, **kwargs):
    return workflow_state.assert_plan_artifact_declaration_coverage(
        Path(repo_root), work_item_id, **_ps7_paths(kwargs))
