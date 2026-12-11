"""Single-edit Rust mutants of existing code slice P9c's histories reach, value-level included:
`reconcile`'s classifier (the gate dispositions, the allowed-results check, the phase change, the
recorded stage) and its same-phase proof (`checkpoint_completed`, the checkpoint delta's
statuses); `next-action`'s identity check before a launch; `record-external-result`'s
applicability (the governing version, the verdict and evidence kinds); and the 38d trigger
compare (`pr_query_trigger`: the stored fact, the policy switch, the sequence order and the
signature). `EQUIVALENT` holds the mutants no history state can kill, each argued in docs/protocol/p9c.md
(slice P9c, "Mutants")."""
import re
from dataclasses import dataclass

RC = "crates/workflow-core/src/protocol_reconcile.rs"
NX = "crates/workflow-core/src/protocol_next.rs"
RE = "crates/workflow-core/src/protocol_record.rs"
GPE = "crates/workflow-core/src/gate_policy_evidence.rs"


@dataclass(frozen=True)
class Mutant:
    name: str
    path: str
    where: str | None
    old: str
    new: str
    witnesses: tuple[str, ...]


MUTANTS = [
    # -- reconcile: the classifier -----------------------------------------------------------
    Mutant("rc-external-gate-dropped", RC, "classify", 'Some("human_gate" | "external_gate")',
           'Some("human_gate")', ("reconcile-gate-reached",)),
    Mutant("rc-human-gate-case", RC, "classify", 'Some("human_gate" | "external_gate")',
           'Some("HUMAN_GATE" | "external_gate")', ("reconcile-gate-reached",)),
    Mutant("rc-allowed-inverted", RC, "classify", "if !allowed.contains(&class) {",
           "if allowed.contains(&class) {", ("reconcile",)),
    Mutant("rc-no-progress-is-progress", RC, "classify", '        "no_progress"\n',
           '        "progress"\n', ("reconcile",)),
    Mutant("rc-phase-change-inverted", RC, "reconcile", "let phase_changed = !py_eq(target_phase, source_phase);",
           "let phase_changed = py_eq(target_phase, source_phase);", ("reconcile",)),
    Mutant("rc-recorded-stage-dropped", RC, "reconcile", "k::_RECORDED_STAGES.to_value()[action_id].clone()",
           "Value::Null", ("reconcile-progress",)),
    # -- reconcile: the same-phase proof and the checkpoint delta -----------------------------
    Mutant("rc-proof-checkpoint-case", RC, "same_phase_proof", 'Some("checkpoint_completed") =>',
           'Some("Checkpoint_completed") =>', ("r23-reconcile",)),
    Mutant("rc-proof-last-completed-ignored", RC, "same_phase_proof",
           '&& py_in(get(work_item, "last_completed_checkpoint_id")?, completed)?)', ")",
           ("proof-",)),
    Mutant("rc-proof-delta-ignored", RC, "same_phase_proof",
           'Some("checkpoint_completed") => Ok(py_truthy(completed)\n',
           'Some("checkpoint_completed") => Ok(true\n', ("proof-",)),
    Mutant("rc-complete-status-case", RC, "reconcile",
           'checkpoint_delta(checkpoints, before_checkpoints, "COMPLETE")?',
           'checkpoint_delta(checkpoints, before_checkpoints, "complete")?', ("r23-reconcile",)),
    Mutant("rc-delta-ignores-before", RC, "checkpoint_delta",
           "&& get(before, id)?.as_str() != Some(status)", "", ("r24-reconcile",)),
    # -- next-action: the identity check before a launch --------------------------------------
    Mutant("nx-identity-inverted", NX, "decide", "&& !py_eq(expect_state_identity, &Value::String(current.clone()))",
           "&& py_eq(expect_state_identity, &Value::String(current.clone()))", ("launch",)),
    Mutant("nx-identity-case", NX, "decide", "&& !py_eq(expect_state_identity, &Value::String(current.clone()))",
           "&& !py_eq(expect_state_identity, &Value::String(current.to_uppercase()))", ("launch",)),
    # -- record-external-result: applicability ------------------------------------------------
    Mutant("re-supported-inverted", RE, "record_external_result", "    if !supported {", "    if supported {",
           ("rer",)),
    Mutant("re-verdict-kinds-inverted", RE, "record_external_result",
           "if !k::VERDICT_RESULT_KINDS.contains(&kind) {", "if k::VERDICT_RESULT_KINDS.contains(&kind) {",
           ("rer",)),
    # -- the 38d trigger compare ---------------------------------------------------------------
    Mutant("tr-no-stored-fact-no-query", GPE, "pr_query_trigger", "    if stored.is_null() {\n        return Ok(true);",
           "    if stored.is_null() {\n        return Ok(false);", ("r38d",)),
    Mutant("tr-disabled-inverted", GPE, "pr_query_trigger",
           'if !py_truthy(py_subscript(py_subscript(policy, "pr_review")?, "enabled")?) {',
           'if py_truthy(py_subscript(py_subscript(policy, "pr_review")?, "enabled")?) {', ("r38d",)),
    Mutant("tr-order-swapped", GPE, "pr_query_trigger",
           'py_subscript(reported, "ingest_seq")?,\n        py_subscript(stored, "ingest_seq")?,',
           'py_subscript(stored, "ingest_seq")?,\n        py_subscript(reported, "ingest_seq")?,', ("r38d",)),
    Mutant("tr-signature-inverted", GPE, "pr_query_trigger",
           "Ok(newer && !py_eq(&fact_signature(reported)?, &fact_signature(stored)?))",
           "Ok(newer && py_eq(&fact_signature(reported)?, &fact_signature(stored)?))", ("r38d",)),
    Mutant("tr-signature-ignored", GPE, "pr_query_trigger",
           "Ok(newer && !py_eq(&fact_signature(reported)?, &fact_signature(stored)?))", "Ok(newer)", ("r38d",)),
]

#: No history state can kill these (docs/protocol/p9c.md, slice P9c, "Mutants").
EQUIVALENT = {"rc-proof-delta-ignored"}
ACCEPTED: set = set()


def mutate(source, mutant):
    """Apply the edit inside `fn <where>` (the whole file when `where` is None)."""
    if mutant.where is None:
        start, end = 0, len(source)
    else:
        start = re.search(rf"fn {mutant.where}[(<]", source).start()
        end = source.find("\n}", start)
    body = source[start:end]
    assert body.count(mutant.old) == 1, (mutant.name, body.count(mutant.old))
    return source[:start] + body.replace(mutant.old, mutant.new) + source[end:]
