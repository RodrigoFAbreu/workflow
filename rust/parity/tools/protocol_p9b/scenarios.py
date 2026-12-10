"""Slice P9b's single states, by family, built with the frozen tests' own builders
(`scripts/workflow_protocol_test.py` at Workflow 2.29.22; line numbers of that file).

Each scenario is `(name, family, contexts, build)`: `contexts` are the test's own context
managers (`no_policy_file`, `legacy_declarations`), and `build(repo, snap)` runs the builder and
calls `snap(label, ops)` at every state to record. `ops` lists what a state's cases run:
`("next", work_item)` (`op_next_action`), `("verify",)`, `("describe",)` and
`("rer", kind, text, run_ref)` (`op_record_external_result`, the write step a builder would take
through `ingest_manual_review_verdict`). `RISK3` names the scenarios whose decisions
`probe_scripts.py` also takes with `scripts/` committed, as the Python tests commit it.
"""
import json
import unittest

import recorder  # noqa: F401  (sys.path)
import workflow_fingerprint as fingerprint  # noqa: E402
import workflow_gate_policy_test as gpt  # noqa: E402
import workflow_protocol_test as t  # noqa: E402
import workflow_state as ws  # noqa: E402
import workflow_test_harness as h  # noqa: E402

WI = t.WI
NEXT, VERIFY = ("next", None), ("verify",)


def slug(name):
    out = name.lower().replace("@", "-at-")
    for ch in "._ ":
        out = out.replace(ch, "-")
    return out


def single(build, ops=(NEXT, VERIFY)):
    def run(repo, snap):
        build(repo)
        snap("", list(ops))
    return run


def matrix():
    """The 64 `equivalence_scenarios()` (4485) x {the harness's all-human file committed (`human`),
    no file (`nofile`, `no_policy_file`, 5788)} x {next-action, verify} (`TestAllHumanEquivalence`,
    4506; `test_under_the_default_only_the_gate_rows_differ`, 4659)."""
    out, seen = [], {}
    for name, build in t.equivalence_scenarios():
        base = slug(name)
        seen[base] = seen.get(base, 0) + 1
        label = base if seen[base] == 1 else f"{base}-v{seen[base]}"
        for policy, contexts in (("human", ()), ("nofile", (t.no_policy_file,))):
            out.append((f"{policy}-{label}", "matrix", contexts, single(build)))
    return out


def verify_file():
    """`test_verify_with_no_file_an_unadopted_file_and_an_invalid_file` (4542): a PLANNING item
    seeded with no file, then no file, the harness's all-human file unadopted, or a file that is
    not JSON."""
    def build_for(body):
        def build(repo):
            h.seed_bundle_item(repo, phase="PLANNING", gate_policy=None)
            if body is not None:
                t.write_policy_text(repo, body if isinstance(body, str) else json.dumps(body))
        return build
    out = [(label, "verifyfile", (), single(build_for(body)))
           for label, body in (("no-file", None), ("unadopted-file", h.ALL_HUMAN_GATE_POLICY),
                               ("invalid-file", "{not json"))]

    # P9b's additions at a gate row, where the policy's source shows: a file that is not JSON
    # (the source `invalid`), and the harness's committed all-human file deleted from the working
    # tree (the committed version is the floor: the gate stays human)
    def invalid_at_approval(repo):
        t.plan_item_at(repo, "AWAITING_PLAN_APPROVAL")
        t.write_policy_text(repo, "{not json")

    def deleted_at_approval(repo):
        t.plan_item_at(repo, "AWAITING_PLAN_APPROVAL")
        (repo.root / gpt.POLICY_REL).unlink()
        gpt.g.clear_caches()
    out.append(("invalid-file-at-approval", "verifyfile", (t.no_policy_file,), single(invalid_at_approval)))
    out.append(("human-file-deleted-at-approval", "verifyfile", (), single(deleted_at_approval)))
    return out


def adopted():
    """`test_an_adopted_all_human_file_changes_no_decision` (4636): the harness's all-human file
    committed and adopted (`adopt_gate_policy`); `no item` stops after the commit."""
    scenarios = t._scenarios()

    def build_for(name):
        def run(repo, snap):
            scenarios[name](repo)
            policy = h.ALL_HUMAN_GATE_POLICY
            if (repo.root / gpt.POLICY_REL).exists():
                policy = json.loads((repo.root / gpt.POLICY_REL).read_text())
            t.commit_policy_file(repo, policy)
            if name != "no item":
                ws.adopt_gate_policy(repo.root, confirmation=gpt.confirmation_for(policy), now="2026-10-03T12:00:00Z")
                gpt.g.clear_caches()
            snap("", [NEXT, VERIFY])
        return run

    return [(slug(name), "adopted", (), build_for(name)) for name in ("implementing", "functional", "no item")]


def v280_added():
    """`TestEquivalenceAgainstV280.added_scenarios` (5662): the active pointer is null, so
    `next-action` names the item with `--work-item`."""
    def minimal(phase, version, **extra):
        def build(repo):
            t.write_state(repo, h.base_state(wi=t.minimal_item(phase, version, base_commit=repo.base, **extra)))
        return build

    cases = [(f"legacy-ready@{v}", minimal("LEGACY_READY", v)) for v in t.wp.SUPPORTED_GOVERNING_VERSIONS]
    cases.append(("implementing@1 no registry", minimal("IMPLEMENTING", "1", registry_path=None)))
    cases.append(("implementing@1 registry",
                  lambda repo: h.seed_bundle_item(repo, governing_workflow_version="1", phase="IMPLEMENTING",
                                                  registry_checkpoints=t.CHECKPOINT_C1)))
    for phase in ("PLANNING", "AMENDING_PLAN"):
        cases.append((f"{phase}@1", minimal(phase, "1", registry_path=None)))
    return [(slug(name), "v280", (), single(build, (("next", WI), VERIFY))) for name, build in cases]


def update():
    """The 15 `SIMULATION_ITEMS` (5878) x {no file, human file} after `apply_update` (5869):
    `TestUpdateSimulation27To28` (5898), and the 38e item of
    `test_an_item_with_flows_to_report_waits_for_the_orchestrator_not_a_person` (5951)."""
    wanted = dict(t.equivalence_scenarios())
    out = []
    for name in t.SIMULATION_ITEMS:
        build = wanted[name]

        def run(repo, snap, build=build):
            build(repo)
            t.apply_update(repo)
            snap("", [NEXT, VERIFY])
        for policy, contexts in (("nofile", (t.no_policy_file,)), ("human", ())):
            out.append((f"{policy}-{slug(name)}", "update", contexts, run))

    def acceptance(repo, snap):
        ar = _acceptance(repo)
        t.commit_checklist_evidence(ar.repo, 1)
        t.apply_update(ar.repo)
        snap("", [("next", WI), VERIFY])
    out.append(("acceptance-38e", "update", (), acceptance))
    return out


def _acceptance(repo):
    """`gpt.AcceptanceRepo` (workflow_gate_policy_test.py) on `repo`, at AWAITING_FUNCTIONAL_REVIEW."""
    import contextlib
    from unittest import mock
    with mock.patch.object(h, "ScratchRepo", lambda: contextlib.nullcontext(repo)):
        ar = gpt.AcceptanceRepo().__enter__()
    ar.set_state(phase="AWAITING_FUNCTIONAL_REVIEW")
    return ar


def legacy():
    """`TestUpdateSimulationLegacyDeclaration` (6062): the toggle unclassified (6080), the prefix or
    the exact path declared (6098), the template's prefix (6110), the guide (6120), a generated
    bundle at AWAITING_PLAN_APPROVAL (6138) and at the external implementation review (6152), and
    the two withdrawal routes (6166, 6187)."""
    both = (t.no_policy_file, t.legacy_declarations)

    def toggled(repo, committed):
        h.seed_bundle_item(repo, governing_workflow_version="2.2", phase="PLANNING")
        t.plan_stage_content_id(repo)
        t.write_policy_file(repo, h.ALL_HUMAN_GATE_POLICY)
        if committed:
            t.commit_paths(repo, "commit the toggle", t.TOGGLE_PATH)

    out = []
    NEAR_MISS = {"prefix": "docs/ai-workflow.notes", "exact-path": t.TOGGLE_PATH + ".orig"}
    for committed in (False, True):
        word = "committed" if committed else "uncommitted"
        out.append((f"toggle-{word}", "legacy", both,
                    single(lambda repo, committed=committed: toggled(repo, committed))))
        for label, declare in (("prefix", t.declare_the_prefix), ("exact-path", t.declare_the_exact_path)):
            def run(repo, snap, committed=committed, declare=declare, label=label):
                toggled(repo, committed)
                declare(repo)
                snap("planning", [NEXT, VERIFY])
                h.publish_and_bind_plan_bundle(repo)
                snap("published", [NEXT, VERIFY])
                # a value-level near miss of the declaration (not in the Python tests): a path
                # that extends the exact path, or one that starts with the prefix's text but not
                # with the prefix (no `/`); both stay unclassified
                near = NEAR_MISS[label]
                (repo.root / near).write_text("near miss\n")
                snap("published-near-miss", [NEXT])
                # and a protected plan-stage path edited (P9b's addition): with the exact path
                # declared nothing but its protection classifies it
                (repo.root / near).unlink()
                plan = repo.root / t._PLAN_DOC
                plan.write_text(plan.read_text() + "\nedited after the publication\n")
                snap("published-plan-edited", [NEXT])
            out.append((f"declare-{label}-{word}", "legacy", both, run))

    def template(repo):
        h.seed_bundle_item(repo, governing_workflow_version="2.2", phase="PLANNING")
        t.write_policy_file(repo, h.ALL_HUMAN_GATE_POLICY)
        t.commit_paths(repo, "commit the toggle", t.TOGGLE_PATH)
    out.append(("template-prefix-committed", "legacy", (t.no_policy_file,), single(template)))

    def guide(repo, snap):
        h.seed_bundle_item(repo, governing_workflow_version="2.2", phase="PLANNING")
        t.plan_stage_content_id(repo)
        t.apply_update(repo)
        snap("unclassified", [NEXT, VERIFY])
        t.declare_the_prefix(repo)
        snap("prefix-declared", [NEXT, VERIFY])
    out.append(("guide", "legacy", both, guide))

    def approval(repo, snap):
        t.plan_item_at(repo, "AWAITING_PLAN_APPROVAL")
        snap("baseline", [NEXT, VERIFY])
    out.append(("approval", "legacy", both, approval))
    for label, prefix, committed in (("file-only", False, False), ("prefix-declared", True, False),
                                     ("file-committed", False, True), ("both-committed", True, True)):
        def run(repo, snap, prefix=prefix, committed=committed):
            t.plan_item_at(repo, "AWAITING_PLAN_APPROVAL")
            if prefix:
                t.declare_the_prefix(repo)
            t.write_policy_file(repo, gpt.PLAN_HUMAN)
            if committed:
                t.commit_paths(repo, "commit the toggle", t.TOGGLE_PATH, *([t.DECLARATIONS_PATH] if prefix else []))
            snap("", [NEXT, VERIFY])
        out.append((f"approval-{label}", "legacy", both, run))

    def external(repo, snap):
        t.implementation_at_external_2_2(repo)
        snap("baseline", [NEXT, VERIFY])
        # a path under an implementation-stage protected prefix (P9b's addition)
        (repo.root / ".claude" / "commands").mkdir(parents=True)
        (repo.root / ".claude" / "commands" / "x.md").write_text("a command\n")
        snap("protected-prefix-edited", [NEXT])
    out.append(("external", "legacy", both, external))
    for label, prefix, committed in (("prefix-declared", True, False), ("file-committed", False, True),
                                     ("both-committed", True, True), ("exact-path-declared", "exact", False),
                                     ("exact-path-committed", "exact", True)):
        def run(repo, snap, prefix=prefix, committed=committed):
            t.implementation_at_external_2_2(repo)
            if prefix == "exact":
                t.declare_the_exact_path(repo)  # P9b's addition: the exact path at this stage
            elif prefix:
                t.declare_the_prefix(repo)
            t.write_policy_file(repo, t.TECHNICAL_HUMAN)
            if committed:
                t.commit_paths(repo, "commit the toggle", t.TOGGLE_PATH, *([t.DECLARATIONS_PATH] if prefix else []))
            snap("", [NEXT, VERIFY])
            if prefix == "exact":
                (repo.root / (t.TOGGLE_PATH + ".orig")).write_text("near miss\n")
                snap("near-miss", [NEXT])
        out.append((f"external-{label}", "legacy", both, run))

    def withdraw_plan(repo, snap):
        t.plan_item_at(repo, "AWAITING_PLAN_APPROVAL")
        t.declare_the_prefix(repo)
        t.write_policy_file(repo, gpt.PLAN_HUMAN)
        t.mutate(repo, ws.withdraw_plan_review, "t-withdraw")
        snap("s1-withdrawn", [NEXT])
        plan = repo.root / t._PLAN_DOC
        plan.write_text(plan.read_text() + "\nrevised after the withdrawal\n")
        t.commit_paths(repo, "revise the plan, declare the prefix, add the toggle", t._PLAN_DOC,
                       t.DECLARATIONS_PATH, t.TOGGLE_PATH)
        snap("s2-revised", [NEXT])
        P, B = h.publish_and_bind_plan_bundle(repo)
        snap("s3-published", [NEXT])
        t.mutate(repo, ws.record_local_plan_review, verdict="APPROVE", bundle_id=B, review_content_id=P,
                 round=2, now="t-local-2")
        snap("s4-local", [NEXT])
        t.mutate(repo, ws.record_manual_plan_review, verdict="APPROVE", bundle_id=B, round=2, now="t-manual-2",
                 current_review_content_id=P, feedback_role="MANUAL_EXTERNAL_PLAN_REVIEW",
                 feedback_review_content_id=P)
        t.write_feedback(repo, t.verdict("APPROVE", rcid=P, bundle=B, base=repo.base,
                                         role="MANUAL_EXTERNAL_PLAN_REVIEW"))
        snap("s5-gate", [NEXT, VERIFY])
    out.append(("withdraw-plan", "legacy", both, withdraw_plan))

    def withdraw_implementation(repo, snap):
        t.implementation_at_external_2_2(repo)
        t.declare_the_prefix(repo)
        t.write_policy_file(repo, t.TECHNICAL_HUMAN)
        t.commit_paths(repo, "declare the prefix, add the toggle", t.DECLARATIONS_PATH, t.TOGGLE_PATH)
        snap("s1-committed", [NEXT])
        t.mutate(repo, ws.enter_applying_review_feedback, "t-withdraw")
        h.commit_state(repo, "enter APPLYING_REVIEW_FEEDBACK")
        snap("s2-applying", [NEXT])
        repo.commit("fix", filename=h.BUNDLE_ITEM_IMPLEMENTATION_PATH)
        snap("s3-fixed", [NEXT])
        I = h.generate_implementation_bundle(repo, stage="post-fix")
        B = t.current_bundle_id(repo)
        snap("s4-generated", [NEXT])
        t.mutate(repo, ws.record_local_implementation_review, verdict="APPROVE", bundle_id=B,
                 review_content_id=I, round=2, now="t-local-2")
        snap("s5-local", [NEXT])
        t.mutate(repo, ws.record_manual_implementation_review, verdict="APPROVE", bundle_id=B, round=2,
                 now="t-manual-2", current_review_content_id=I, feedback_role="MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
                 feedback_review_content_id=I)
        t.write_feedback(repo, t.verdict("APPROVE", rcid=I, bundle=B, base=repo.base,
                                         role="MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"))
        snap("s6-gate", [NEXT, VERIFY])
    out.append(("withdraw-implementation", "legacy", both, withdraw_implementation))
    return out


#: The legacy and prefix/exact-path declaration states `probe_scripts.py` rechecks (risk 3).
RISK3 = ("legacy",)


def inflight():
    """The write halves of `TestUpdateSimulationInFlightDefault` (6208): the user's approval after
    the toggle (6240) and both withdrawal routes through both stages (6253). Slice P5c mirrored the
    next-action halves (the two unmet requirements, the toggle, the adoption)."""
    test = unittest.TestCase()

    def approved(stage):
        def run(repo, snap):
            if stage == "plan":
                t.plan_item_at(repo, "AWAITING_PLAN_APPROVAL")
            else:
                t.implementation_at_external_2_2(repo)
            t.write_policy_file(repo, h.ALL_HUMAN_GATE_POLICY)
            result = t.next_action(repo)
            life = t._Lifecycle(test, repo, {})
            (life.user_approves_plan if stage == "plan" else life.user_approves_implementation)(result)
            snap("", [NEXT, VERIFY])
        return run

    def withdraw_plan(repo, snap):
        t.plan_item_at(repo, "AWAITING_PLAN_APPROVAL")
        t.mutate(repo, ws.withdraw_plan_review, "t-withdraw")
        snap("s1-withdrawn", [NEXT])
        plan = repo.root / t._PLAN_DOC
        plan.write_text(plan.read_text() + "\nrevised after the withdrawal\n")
        t.commit_paths(repo, "revise the plan", t._PLAN_DOC)
        snap("s2-revised", [NEXT])
        P, B = h.publish_and_bind_plan_bundle(repo)
        snap("s3-published", [NEXT])
        gpt.record_local(repo, "plan", P, B, model=gpt.CLAUDE)
        text = gpt.manual_text("plan", P, B, base=repo.base)
        snap("s4-local", [NEXT, ("rer", "plan_review_verdict", text, "run-7")])
        gpt.ingest(repo, "plan", text)
        snap("s5-ingested", [NEXT, VERIFY])

    def withdraw_implementation(repo, snap):
        t.implementation_at_external_2_2(repo)
        t.mutate(repo, ws.enter_applying_review_feedback, "t-withdraw")
        snap("s1-withdrawn", [NEXT])
        h.commit_state(repo, "enter APPLYING_REVIEW_FEEDBACK")
        repo.commit("fix", filename=h.BUNDLE_ITEM_IMPLEMENTATION_PATH)
        snap("s2-fixed", [NEXT])
        I = h.generate_implementation_bundle(repo, stage="post-fix")
        B = t.current_bundle_id(repo)
        snap("s3-generated", [NEXT])
        gpt.record_local(repo, "implementation", I, B, model=gpt.CLAUDE)
        text = gpt.manual_text("implementation", I, B, base=repo.base)
        snap("s4-local", [NEXT, ("rer", "implementation_review_verdict", text, "run-7")])
        gpt.ingest(repo, "implementation", text)
        snap("s5-ingested", [NEXT, VERIFY])

    nofile = (t.no_policy_file,)
    return [("plan-approved", "inflight", nofile, approved("plan")),
            ("implementation-approved", "inflight", nofile, approved("implementation")),
            ("withdraw-plan", "inflight", nofile, withdraw_plan),
            ("withdraw-implementation", "inflight", nofile, withdraw_implementation)]


def unaware():
    """`TestUnawareConsumer` (5347): the four protocol decisions the 1.0 consumer blocks on (row 14a
    at `at_approval`, then 38e, 38h and 38d on one `AcceptanceRepo`); `consumer_1_0` is test-side."""
    def plan(repo, snap):
        t.at_approval(repo, "plan")
        snap("", [NEXT])

    def chain(repo, snap):
        ar = _acceptance(repo)
        t.commit_checklist_evidence(ar.repo, 1)
        snap("38e", [NEXT])
        ar.flow()
        snap("38h", [NEXT])
        ar.query([gpt.pr_record(ar.anchor, checks="failure")])
        snap("38d-failure", [NEXT, VERIFY])
    def success(repo, snap):
        # P9b's addition: the chain's 38h with a green pull request queried (satisfiable now, no
        # query pending)
        ar = _acceptance(repo)
        t.commit_checklist_evidence(ar.repo, 1)
        ar.flow()
        ar.query([gpt.pr_record(ar.anchor, checks="success")])
        snap("38h-success", [NEXT])
    return [("14a", "unaware", (), plan), ("acceptance", "unaware", (), chain),
            ("acceptance-green", "unaware", (), success)]


def describe():
    """`describe` of `TestAllHumanEquivalence` (4572) and `TestEquivalenceAgainstV280` (5762): an
    empty state."""
    return [("empty-state", "describe", (), single(lambda repo: t.write_state(repo, t.empty_state()),
                                                   (("describe",),)))]


def all_scenarios():
    return [*matrix(), *verify_file(), *adopted(), *v280_added(), *update(), *legacy(), *inflight(), *unaware(), *describe()]


# Fingerprint module re-exported for build_fixtures' checks.
fp = fingerprint
