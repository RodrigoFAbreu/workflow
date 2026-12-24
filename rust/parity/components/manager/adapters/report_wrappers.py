"""Wrappers for the report of `compatibility.py`, by the rules of `manager_wrappers.py`.

Each takes `world=`, the steps of `fixtures/m6_world.py`.
"""
import types
from pathlib import Path

from compatibility_wrappers import _in_world, _path, _plain


def _module():
    from workflow_manager import compatibility

    return compatibility


def _failed(error):
    return {"exception": [type(error).__name__, str(error)]}


def _answer(call):
    try:
        return call()
    except Exception as error:  # noqa: BLE001 -- the exception is the result
        return _failed(error)


def _metadata(spec):
    if spec is None:
        return None
    from workflow_manager import release

    blocks = {version: None if raw is None else release.parse_manager_block(raw)
              for version, raw in (spec.get("blocks") or {}).items()}
    found = _module().ReleaseMetadata(
        versions=tuple(spec.get("versions") or ()), blocks=blocks, unreadable=dict(spec.get("unreadable") or {}),
        catalog_incomplete=spec.get("catalog_incomplete"), listed=tuple(spec.get("listed") or ()))
    if spec.get("listing") is not None:
        found.listing = spec["listing"]
    return found


def _item(spec):
    m = _module()
    declarations = spec.get("declarations")
    if declarations is not None:
        declarations = m.ItemDeclarations(m._stage(declarations.get("plan_stage")),
                                          m._stage(declarations.get("implementation_stage")))
    return m.WorkItemFacts(spec["id"], spec["phase"], spec["governing"], spec.get("work_item_type"),
                           spec.get("parent"), spec.get("entry"), declarations,
                           tuple(spec.get("registry_ids") or ()))


def _facts(spec):
    """The repository facts: read from a directory, or given field by field."""
    m = _module()
    if spec.get("read") is not None:
        facts = m.read_repository(_path(spec["read"]))
    else:
        from workflow_manager.installation import Installation

        record = spec.get("installation")
        facts = m.RepositoryFacts(
            target=Path(spec["target"]), managed=spec.get("managed") or False,
            installation=None if record is None else Installation.from_dict(record),
            items=[_item(item) for item in spec.get("items") or ()],
            plan_inputs_dirs=list(spec.get("plan_inputs_dirs") or ()),
            missing_templates=tuple(t for t in m.STATE_TEMPLATES if t in (spec.get("missing_templates") or ())),
            problems=list(spec.get("problems") or ()), holds_data=spec.get("holds_data") or False,
            gate_policy_present=spec.get("gate_policy_present") or False,
            **{name: spec.get(name) for name in (
                "installation_error", "config_default", "state", "active_work_item_id", "dirty", "worktree_count",
                "retirement_trailer", "activation_trailer", "amendment_witnesses")})
    if spec.get("options"):
        facts.options_for = lambda version: (("--release-source", f"for {version}"),)
    return facts


def _refusal(spec):
    if spec is None:
        return None
    from workflow_manager import install

    message = spec["message"]
    found = [install.Drift("a", "modified", detail) for detail in spec.get("details") or ()]
    if spec["kind"] == "drift":
        return install.DriftError(message, found)
    if spec["kind"] == "collision":
        return install.CollisionError(message, found)
    return install.InstallError(message) if spec["kind"] == "install" else RuntimeError(message)


def _command(command):
    return {"family": command.family, "argv": list(command.argv), "note": command.note}


def _finding(finding):
    return {"severity": finding.severity, "id": finding.id, "title": finding.title, "detail": finding.detail,
            "commands": [_command(c) for c in finding.commands]}


def _whole(report):
    m = _module()
    found = {name: getattr(report, name) for name in (
        "repository", "installed", "profile", "installed_at", "updated_at", "source", "latest", "target")}
    return found | {
        "pinned": list(report.pinned), "config_default": report.config_default,
        "items": [[i.id, i.phase, i.governing] for i in report.items],
        "active_work_item_id": report.active_work_item_id,
        "findings": [_finding(f) for f in report.findings],
        "new_work_only": [list(note) for note in report.new_work_only],
        "recovery": [{"text": s.text, "commands": [_command(c) for c in s.commands]} for s in report.recovery],
        "inspection_complete": report.inspection_complete, "latest_note": report.latest_note,
        "headline": report.headline, "exit_code": report.doctor_exit_code,
        "has_downgrade": report.has("downgrade"), "warnings": report.ids(m.WARNING), "ids": report.ids(),
        "text": m.render_report(report)}


def _report(call):
    inputs = call.get("inputs") or {}
    plan = types.SimpleNamespace(writes=[types.SimpleNamespace(path=p) for p in inputs.get("writes") or ()],
                                 removals=list(inputs.get("removals") or ()))
    refusal, metadata = _refusal(inputs.get("refusal")), _metadata(inputs.get("metadata"))

    def build():
        return _plain(_whole(_module().build_report(
            _facts(call["facts"]), plan, target_version=inputs.get("target_version"),
            latest_version=inputs.get("latest_version"), pinned_versions=list(inputs.get("pinned") or ()),
            refusal=refusal, installed_resolved=inputs.get("installed_resolved") is not False,
            target_arg=inputs.get("target_arg"), metadata=metadata,
            latest_note=inputs.get("latest_note") or "")))

    return _answer(build)


@_in_world
def report(calls):
    return [_report(call) for call in calls]


def _release_data(data, missing):
    boundary = data.boundary
    return {"posture": boundary.posture, "signals": [[s.name, s.description] for s in boundary.signals],
            "undetectable": boundary.undetectable, "new_work_only": list(data.new_work_only),
            "gate_change": data.gate_change, "missing": list(missing)}


@_in_world
def tables():
    m = _module()
    versions = sorted(m.DOWNGRADE_BOUNDARIES, key=m.version_key)
    assert set(versions) == set(m.NEW_WORK_ONLY) == set(m.GATE_DEFAULT_CHANGES)
    return {"BUILTIN_VERSIONS": versions, "BUILTIN_THROUGH": m.BUILTIN_THROUGH,
            "data": {v: _release_data(*m.ReleaseMetadata().data(v)) for v in versions},
            "RELEASE_COVERAGE_TITLES": list(m.RELEASE_COVERAGE_TITLES),
            "RECORD_UNREADABLE_TITLE": m.RECORD_UNREADABLE_TITLE,
            "gate_modes": [[list(pair) for pair in m.gate_modes(g, human).items()]
                           for g in m.GOVERNING_VERSIONS for human in (False, True)]}


def _releases(call):
    m = _module()
    installed, target = call.get("installed"), call.get("target")
    metadata = _metadata(call.get("metadata")) or m.ReleaseMetadata()
    version, needs = call.get("version") or "", call.get("needs")
    special = {"newer": m.NEWER_BLOCK, "malformed": m.MALFORMED_BLOCK, "unreadable": m.UNREADABLE}
    ask = None if needs is None else (lambda v: special.get(needs.get(v), needs.get(v)))
    return {
        "in_range": _answer(lambda: m.in_range(version, installed, target)),
        "is_inspected": _answer(lambda: m.is_inspected(version, installed, target)),
        "is_comparable": m.is_comparable(version),
        "coverage": _answer(lambda: [_finding(f) for f in m.coverage_findings(installed, target, metadata)]),
        "new_work_only": _answer(lambda: [list(n) for n in m.new_work_only(installed or "", target or "", metadata)]),
        "all_versions": _answer(metadata.all_versions),
        "newest_listed": _answer(lambda: metadata.newest_listed),
        "read_listed": list(metadata.read_listed),
        "newest_read": _answer(lambda: metadata.newest_read),
        "data": _release_data(*metadata.data(version)),
        "latest": _answer(lambda: list(m.explicit_latest(call.get("known") or [], metadata, ask, "page"))),
    }


@_in_world
def releases(calls):
    return [_releases(call) for call in calls]


@_in_world
def anywhere(object, name, value):
    m = _module()
    return [m.keys_anywhere(object, name), m.values_anywhere(object, name, value)]


@_in_world
def data(target, missing, findings):
    m, path = _module(), _path(target)
    given = [m.Finding(f["severity"], f["id"], f["title"], f["detail"]) for f in findings]
    holds, computed = m.holds_data(path), m.data_findings(path)
    return _plain({
        "files": [[f.path, f.state, f.backup] for f in m.data_files(path, tuple(missing), given)],
        "withheld": m.writes_withheld(given, tuple(missing), holds),
        "computed_withheld": m.writes_withheld(computed, tuple(missing), holds),
        "computed": [_finding(f) for f in computed]})
