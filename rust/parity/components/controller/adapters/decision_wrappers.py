"""Convert the values of `controller.decision` to and from JSON.

A state value is passed as it is. `{"no_phase": true}` stands for `NO_PHASE`, which JSON has no
value for. Sets are written sorted.
"""
import dataclasses
from pathlib import Path
from types import SimpleNamespace

from controller import decision

NO_PHASE = {"no_phase": True}


def _phase_in(value):
    return decision.NO_PHASE if value == NO_PHASE else value


def _phase_out(value):
    return NO_PHASE if value is decision.NO_PHASE else value


def _decision(result):
    out = dataclasses.asdict(dataclasses.replace(result, observed_phase=None))
    out["observed_phase"] = _phase_out(result.observed_phase)
    return out


def _item(item):
    keys = ("work_item_id", "phase", "governing_workflow_version", "plan_approval")
    return SimpleNamespace(**{key: item.get(key) for key in keys})


def tables():
    """Every constant of the module; a set sorted, a table in source order."""
    triples = sorted(
        ([_phase_out(phase), version, token] for phase, version, token in decision.AUTOMATIC_TRIPLES),
        key=repr,
    )
    return {
        "NO_PHASE": repr(decision.NO_PHASE),
        "NO_PHASE_WIRE": decision.NO_PHASE_WIRE,
        "KNOWN_PHASES": sorted(decision.KNOWN_PHASES),
        "TERMINAL_PHASES": sorted(decision.TERMINAL_PHASES),
        "VOCABULARY_PHASES": sorted(decision.VOCABULARY_PHASES),
        "AUTOMATIC_TRIPLES": triples,
        "COMMANDS_REL_DIR": decision.COMMANDS_REL_DIR,
        "SELECTED_COMMANDS": sorted(decision.SELECTED_COMMANDS),
        "DELIBERATELY_NOT_SELECTED_COMMANDS": decision.DELIBERATELY_NOT_SELECTED_COMMANDS,
        "CATEGORIES": [
            decision.CATEGORY_SELECTED,
            decision.CATEGORY_DELIBERATELY_NOT_SELECTED,
            decision.CATEGORY_USER_ONLY,
        ],
        "PLAN_APPROVAL_GATED_VERSIONS": sorted(decision._PLAN_APPROVAL_GATED_VERSIONS),
        "STATIC_GATES": {phase: list(entry) for phase, entry in decision._STATIC_GATES.items()},
        "DISPATCH": list(decision._DISPATCH),
        "BRANCH_GATE_PHASE": decision.BRANCH_GATE_PHASE,
        "BRANCH_GATE_TEXTS": decision.BRANCH_GATE_TEXTS,
        "BRANCH_GATE_TEXTS_SQUASH": decision.BRANCH_GATE_TEXTS_SQUASH,
    }


def decide(root, items):
    repo = SimpleNamespace(root=Path(root))
    return [_decision(decision.decide(repo, None, _item(item))) for item in items]


def decide_no_work_item(bases):
    repo = SimpleNamespace(root=Path("target"))
    return [_decision(decision.decide_no_work_item(repo, base=base)) for base in bases]


def classify_selected_action(calls):
    return [
        dataclasses.asdict(decision.classify_selected_action(_phase_in(phase), version, command))
        for phase, version, command in calls
    ]


def uniform_decline_reason(calls):
    return [
        decision.uniform_decline_reason(_phase_in(phase), version, command)
        for phase, version, command in calls
    ]


def apply_dispatch_rule(selections, version):
    """Each selection gives the fields the rule reads; it carries a gate code to show what is kept."""
    out = []
    for item in selections:
        command = item.get("command")
        selected = decision.Decision(
            observed_phase=_phase_in(item["phase"]), evidence=("seen",),
            action=None if command is None else decision.Action(command=command),
            automatic=item["automatic"], gate=None, declined=False, reason="selected", gate_code="kept",
        )
        out.append(_decision(decision.apply_dispatch_rule(selected, version)))
    return out


def phase_to_wire(phases):
    return [decision.phase_to_wire(_phase_in(phase)) for phase in phases]


def phase_from_wire(wires):
    return [_phase_out(decision.phase_from_wire(wire)) for wire in wires]


def command_token(commands):
    return [decision.command_token(command) for command in commands]


def recognisers(texts):
    """For each text, whether each of the two recognisers claims it."""
    return [
        [decision.carries_user_confirmation_guard(text),
         decision.carries_disable_model_invocation_flag(text)]
        for text in texts
    ]


def classify_command_files(path):
    return decision.classify_command_files(Path(path))


def command_surface(path):
    """The partition of a command directory, the denylist, and what each recogniser claims alone."""
    directory = Path(path)
    texts = {file.stem: file.read_text() for file in sorted(directory.glob("*.md"))}
    return {
        "classification": decision.classify_command_files(directory),
        "user_only": sorted(decision.derive_user_only_commands(directory)),
        "guard": [s for s, text in texts.items() if decision.carries_user_confirmation_guard(text)],
        "flag": [s for s, text in texts.items() if decision.carries_disable_model_invocation_flag(text)],
    }


def explain_gate_command(root, work_item_ids):
    return [decision.explain_gate_command(Path(root), wid) for wid in work_item_ids]


def branch_human_gate(repository, gates, phase=None):
    kwargs = {} if phase is None else {"phase": phase}
    return [
        dataclasses.asdict(decision.branch_human_gate(repository, SimpleNamespace(**gate), **kwargs))
        for gate in gates
    ]
