//! Tests of `protocol_decision` under the names of `tests/test_protocol_decision.py`, for what is
//! ported. The `c10-decision-*` parity cases compare every value, refusal and call with Python.

mod target_repo;

use std::path::Path;

use serde_json::{json, Value as Json};
use workflow_controller::decision::{Decision, Phase};
use workflow_controller::errors::ErrorKind;
use workflow_controller::evidence::STATE_REL_PATH;
use workflow_controller::functional_review::sandbox_limits_note;
use workflow_controller::protocol::{self, KNOWN_ACTION_IDS};
use workflow_controller::protocol_decision::{
    bare_invocation, from_answer, rendered_command, unknown_action_ids, Item, Repo,
    AUTOMATIC_WORKER_ROLES, INVOCATION_MISMATCH, PROTOCOL_ACTIONS, UNKNOWN_ACTION,
    UNKNOWN_DISPOSITION, UNKNOWN_WORKER_ROLE, UNLAUNCHED_AUTOMATIC_ACTION_IDS, USER_ONLY_ACTION,
};
use workflow_controller::routing;
use workflow_controller::value::{loads, Value};
use workflow_controller::workflow_contract::QueryError;

use target_repo::Target;

const WI: &str = "wi-1";

fn value(json: &Json) -> Value {
    loads(&json.to_string()).unwrap()
}

fn text(s: &str) -> Value {
    Value::Str(s.to_owned())
}

fn command(action_id: &str) -> Option<String> {
    let found = PROTOCOL_ACTIONS.iter().find(|(id, _)| *id == action_id);
    found.map(|(_, entry)| {
        let mut words = vec![format!("/{}", entry.command)];
        words.extend(entry.leading.iter().map(|w| (*w).to_owned()));
        words.join(" ")
    })
}

/// An action of an answer; its invocation is the Controller's own rendering.
fn action(id: &str, item: Option<&str>) -> Json {
    let arguments = item.map_or_else(|| json!({}), |item| json!({ "work_item_id": item }));
    let invocation = command(id).map(|command| match item {
        Some(item) if id != "plan.start" => format!("{command} {item}"),
        _ => command,
    });
    json!({"id": id, "arguments": arguments, "invocation": invocation,
           "worker": {"role": "planner", "fresh_session": false, "independent_of": [], "user_only": false},
           "allowed_results": ["progress", "no_progress"]})
}

fn with_role(mut action: Json, role: &str) -> Json {
    action["worker"]["role"] = json!(role);
    action
}

fn user_only(mut action: Json) -> Json {
    action["worker"]["user_only"] = json!(true);
    action
}

fn invoking(mut action: Json, invocation: Json) -> Json {
    action["invocation"] = invocation;
    action
}

/// A `next-action` result; `over` replaces its members.
fn result(over: Json) -> Json {
    let mut result = json!({
        "row": "7", "disposition": "automatic", "action": null, "alternatives": [],
        "reason": {"code": "some_reason", "remedy": null, "text": "the reason"}, "satisfied_by": null,
        "snapshot": {"governing_workflow_version": "2.2"},
        "basis": {"checkpoints": {}, "head": "1".repeat(40), "phase": "PLANNING",
                  "state_identity": "2".repeat(64), "state_revision": 1, "work_item_id": WI},
    });
    for (key, value) in over.as_object().unwrap() {
        result[key] = value.clone();
    }
    result
}

fn basis(phase: &str, work_item: &str) -> Json {
    let mut basis = result(json!({}))["basis"].clone();
    basis["phase"] = json!(phase);
    basis["work_item_id"] = json!(work_item);
    basis
}

fn answering(disposition: &str, action: Json) -> Json {
    result(json!({"disposition": disposition, "action": action}))
}

fn automatic(action: Json) -> Json {
    answering("automatic", action)
}

/// The decision for `answer`, for a repository at `root` and, when `item` is true, the item
/// `wi-1` with `checkpoints`.
fn decide_at(
    root: &Path,
    answer: &Json,
    item: Option<(&str, &Json)>,
    base: Option<&str>,
    advisories: &[String],
) -> Result<Decision, QueryError> {
    let repo = Repo {
        root,
        release: Some("2.7.0"),
        protocol_version: Some("1.0"),
        script_digests: None,
    };
    let checkpoints = item.map(|(_, checkpoints)| value(checkpoints));
    let item = item
        .zip(checkpoints.as_ref())
        .map(|((phase, _), checkpoints)| Item {
            work_item_id: WI,
            phase,
            checkpoints,
        });
    let answer = protocol::parse_decision(&value(answer)).unwrap();
    from_answer(&repo, item, &answer, base, advisories)
}

fn decide_item(answer: &Json) -> Result<Decision, QueryError> {
    let phase = answer["basis"]["phase"].as_str().unwrap_or("PLANNING");
    decide_at(
        Path::new("/nonexistent"),
        answer,
        Some((phase, &json!({}))),
        None,
        &[],
    )
}

fn decided(answer: &Json) -> Decision {
    decide_item(answer).unwrap()
}

fn decide_none(answer: &Json, base: Option<&str>) -> Decision {
    decide_at(Path::new("/nonexistent"), answer, None, base, &[]).unwrap()
}

fn what(found: &Decision) -> &str {
    &found.gate.as_ref().expect("a gate").what_is_required
}

/// Nothing is launched.
fn gated(found: &Decision) -> &str {
    assert!(!found.automatic && found.action.is_none() && !found.declined);
    what(found)
}

fn command_of(found: &Decision) -> &str {
    assert!(found.automatic, "{found:?}");
    &found.action.as_ref().unwrap().command
}

fn protocol_failure(outcome: Result<Decision, QueryError>) {
    let Err(QueryError::Refused(error)) = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(error.kind, ErrorKind::WorkflowProtocolFailedError);
    let reason = error.evidence.iter().find(|(key, _)| key == "reason");
    assert_eq!(reason.unwrap().1, text("protocol_decision_invalid"));
}

fn approve() -> Json {
    let action = user_only(with_role(action("plan.approve", Some(WI)), "user"));
    invoking(action, json!("/approve-review plan wi-1"))
}

fn external() -> Json {
    with_role(action("plan.review.external", Some(WI)), "external")
}

mod disposition_test {
    use super::*;

    #[test]
    fn test_an_automatic_known_action_launches_its_rendered_command() {
        let got = decided(&automatic(action("plan.author", Some(WI))));
        assert_eq!(command_of(&got), "/milestone-plan wi-1");
        assert_eq!((got.gate.as_ref(), got.declined), (None, false));
        assert_eq!(got.action.as_ref().unwrap().task_addendum, None);
        assert_eq!(got.observed_phase, Phase::named("PLANNING"));
        let info = got.protocol.unwrap();
        assert_eq!(info.route.as_deref(), Some("milestone-plan"));
        assert_eq!(
            (
                info.row.as_str(),
                info.disposition.as_str(),
                info.action_id.as_deref()
            ),
            ("7", "automatic", Some("plan.author"))
        );
        assert_eq!(info.release.as_deref(), Some("2.7.0"));
        assert_eq!(info.state_identity, Some("2".repeat(64)));
    }

    #[test]
    fn test_the_decision_document_is_the_result_as_received() {
        let answer = automatic(action("plan.author", Some(WI)));
        assert_eq!(decided(&answer).protocol.unwrap().document, value(&answer));
    }

    #[test]
    fn test_human_and_external_gates_are_gates_that_launch_nothing() {
        for (disposition, action) in [("human_gate", approve()), ("external_gate", external())] {
            let got = decided(&result(json!({
                "disposition": disposition, "action": action, "satisfied_by": "external_review",
                "reason": {"code": "c", "text": "a person is needed", "remedy": "do the thing"},
            })));
            let what = gated(&got);
            for part in ["a person is needed", "do the thing", "external_review"] {
                assert!(what.contains(part), "{what}");
            }
        }
        let got = decided(&answering("human_gate", approve()));
        assert_eq!(
            got.gate.unwrap().safe_resume_command,
            "/approve-review plan wi-1"
        );
    }

    #[test]
    fn test_an_external_gate_with_an_unknown_satisfied_by_is_a_gate() {
        let got = decided(&result(json!({
            "disposition": "external_gate", "action": external(),
            "satisfied_by": "a_future_evidence_kind",
        })));
        gated(&got);
    }

    #[test]
    fn test_a_gate_with_no_invocation_resumes_through_its_first_alternative_then_explain() {
        let external = invoking(external(), Json::Null);
        let alternative = invoking(
            action("functional.review.advisory", Some(WI)),
            json!("/review-functional wi-1"),
        );
        let got = decided(&result(json!({
            "disposition": "external_gate", "action": external, "alternatives": [alternative],
        })));
        assert!(what(&got)
            .contains("alternatives: functional.review.advisory (/review-functional wi-1)"));
        assert_eq!(
            got.gate.unwrap().safe_resume_command,
            "/review-functional wi-1"
        );
        let bare = decided(&answering("external_gate", external));
        let resume = bare.gate.unwrap().safe_resume_command;
        assert!(
            resume.contains("workflow-controller --work-item wi-1 explain"),
            "{resume}"
        );
    }

    #[test]
    fn test_blocked_is_a_gate_naming_the_reason_code_text_remedy_and_alternatives() {
        let got = decided(&result(json!({
            "row": "4", "disposition": "blocked",
            "reason": {"code": "phase_not_legal", "text": "not legal here", "remedy": "amend the plan"},
            "alternatives": [action("plan.author", Some(WI))],
        })));
        let what = gated(&got);
        for part in [
            "phase_not_legal",
            "not legal here",
            "amend the plan",
            "plan.author (/milestone-plan wi-1)",
        ] {
            assert!(what.contains(part), "{what}");
        }
        assert_eq!(got.protocol.unwrap().alternatives, ["/milestone-plan wi-1"]);
    }

    #[test]
    fn test_a_blocked_decision_never_launches_its_alternative() {
        let got = decided(&result(json!({
            "disposition": "blocked", "alternatives": [action("plan.author", Some(WI))],
        })));
        gated(&got);
    }

    #[test]
    fn test_complete_is_the_existing_no_action_outcome() {
        let got = decided(&result(json!({
            "row": "40", "disposition": "complete", "basis": basis("MILESTONE_COMPLETE", WI),
        })));
        assert_eq!(
            (got.action, got.automatic, got.gate, got.declined),
            (None, false, None, false)
        );
        assert_eq!(got.observed_phase, Phase::named("MILESTONE_COMPLETE"));
    }

    #[test]
    fn test_an_unknown_disposition_is_blocked() {
        let got = decided(&answering(
            "a_future_disposition",
            action("plan.author", Some(WI)),
        ));
        let what = gated(&got);
        assert!(what.contains(UNKNOWN_DISPOSITION) && what.contains("a_future_disposition"));
    }

    #[test]
    fn test_a_validation_answer_for_an_automatic_id_is_blocked() {
        let action = with_role(action("plan.author", Some(WI)), "validator");
        let got = decided(&answering("validation", action));
        let what = gated(&got);
        assert!(
            what.contains(UNKNOWN_ACTION) && what.contains("'validation'"),
            "{what}"
        );
    }

    #[test]
    fn test_an_answer_for_another_work_item_is_a_protocol_failure() {
        protocol_failure(decide_item(&result(json!({
            "action": action("plan.author", Some("other")), "basis": basis("PLANNING", "other"),
        }))));
        let mut start = automatic(action("plan.start", None));
        start.as_object_mut().unwrap().remove("basis");
        protocol_failure(decide_item(&start));
    }

    #[test]
    fn test_an_action_naming_another_work_item_is_a_protocol_failure() {
        let mut other = action("plan.author", Some(WI));
        other["arguments"] = json!({"work_item_id": "other"});
        protocol_failure(decide_item(&automatic(other)));
    }
}

/// The answer the Workflow gives for a table entry, with the role that the entry requires.
fn entry_answer(id: &str, item: Option<&str>, phase: &str) -> Json {
    let entry = PROTOCOL_ACTIONS
        .iter()
        .find(|(known, _)| *known == id)
        .unwrap()
        .1;
    let role = match (entry.disposition, id) {
        ("validation", _) => "validator",
        (_, "pr.apply_review") => "applier",
        _ => "planner",
    };
    let mut answer = answering(entry.disposition, with_role(action(id, item), role));
    match item {
        Some(_) => answer["basis"] = basis(phase, WI),
        None => {
            answer.as_object_mut().unwrap().remove("basis");
        }
    }
    answer
}

/// Not the whole class: the vendored catalogues, `cli` and the worker launch are not here.
mod action_table_test {
    use super::*;

    #[test]
    fn test_the_table_has_the_thirteen_automatic_ids_and_the_three_validations() {
        let of = |disposition: &str| {
            let entries = PROTOCOL_ACTIONS
                .iter()
                .filter(|(_, e)| e.disposition == disposition);
            entries.map(|(id, _)| *id).collect::<Vec<_>>()
        };
        assert_eq!(
            of("validation"),
            [
                "plan.satisfy",
                "implementation.satisfy",
                "acceptance.satisfy"
            ]
        );
        assert_eq!(of("automatic").len(), 13);
        assert_eq!(PROTOCOL_ACTIONS.len(), 16);
    }

    #[test]
    fn test_every_id_launches_its_command_with_its_route() {
        for (id, entry) in PROTOCOL_ACTIONS {
            let item = (id != "plan.start").then_some(WI);
            let answer = entry_answer(id, item, "PLANNING");
            let got = match item {
                Some(_) => decided(&answer),
                None => decide_none(&answer, None),
            };
            let tail = item.map_or_else(String::new, |item| format!(" {item}"));
            assert_eq!(command_of(&got), format!("{}{tail}", command(id).unwrap()));
            assert_eq!(got.protocol.unwrap().route.as_deref(), Some(entry.route));
            assert!(got.evidence[0].contains(&format!("({})", entry.disposition)));
        }
    }

    #[test]
    fn test_every_route_key_is_a_routing_role() {
        for (id, entry) in PROTOCOL_ACTIONS {
            assert!(routing::ROLES.contains(&entry.route), "{id}");
        }
    }

    #[test]
    fn test_a_listing_of_the_whole_catalogue_advises_of_no_id() {
        let mut listed: Vec<Value> = KNOWN_ACTION_IDS.iter().map(|id| text(id)).collect();
        assert!(unknown_action_ids(Some(&listed)).unwrap().is_empty());
        assert!(unknown_action_ids(None).unwrap().is_empty());
        listed.push(text("future.action"));
        assert_eq!(
            unknown_action_ids(Some(&listed)).unwrap(),
            ["future.action"]
        );
        assert!(UNLAUNCHED_AUTOMATIC_ACTION_IDS.is_empty());
    }

    #[test]
    fn test_the_row_38d_answers_launch_apply_pr_review_on_its_own_role() {
        for phase in ["AWAITING_FUNCTIONAL_REVIEW", "MILESTONE_COMPLETE"] {
            let got = decided(&entry_answer("pr.apply_review", Some(WI), phase));
            assert_eq!(command_of(&got), "/apply-pr-review wi-1");
            assert_eq!(
                got.protocol.unwrap().route.as_deref(),
                Some("apply-pr-review")
            );
        }
    }

    #[test]
    fn test_pr_apply_review_pairings_are_blocked_with_their_code_and_launch_nothing() {
        let applier = || with_role(action("pr.apply_review", Some(WI)), "applier");
        let mut cases = vec![
            (USER_ONLY_ACTION, user_only(applier())),
            (
                INVOCATION_MISMATCH,
                invoking(applier(), json!("/apply-pr-review wi-2")),
            ),
            (
                INVOCATION_MISMATCH,
                invoking(applier(), json!("/apply-functional-review wi-1")),
            ),
        ];
        let others = AUTOMATIC_WORKER_ROLES
            .iter()
            .filter(|role| **role != "applier");
        for role in others.chain(&["a_future_role", "validator"]) {
            cases.push((UNKNOWN_WORKER_ROLE, with_role(applier(), role)));
        }
        for (code, action) in cases {
            let got = decided(&automatic(action));
            assert!(gated(&got).contains(code), "{got:?}");
        }
    }

    #[test]
    fn test_pr_apply_review_without_a_work_item_is_a_protocol_failure() {
        let action = with_role(action("pr.apply_review", None), "applier");
        let action = invoking(action, json!("/apply-pr-review wi-1"));
        protocol_failure(decide_item(&automatic(action)));
    }

    #[test]
    fn test_an_automatic_id_the_table_lacks_is_blocked() {
        let action = invoking(
            action("plan.withdraw", Some(WI)),
            json!("/milestone-plan wi-1"),
        );
        let got = decided(&automatic(action));
        let what = gated(&got);
        assert!(
            what.contains(UNKNOWN_ACTION) && what.contains("plan.withdraw"),
            "{what}"
        );
    }

    #[test]
    fn test_an_unknown_worker_role_on_an_automatic_decision_is_blocked() {
        let got = decided(&automatic(with_role(
            action("plan.author", Some(WI)),
            "a_future_role",
        )));
        let what = gated(&got);
        assert!(
            what.contains(UNKNOWN_WORKER_ROLE) && what.contains("a_future_role"),
            "{what}"
        );
    }

    #[test]
    fn test_a_user_only_automatic_decision_is_blocked() {
        let got = decided(&automatic(user_only(action("plan.author", Some(WI)))));
        assert!(gated(&got).contains(USER_ONLY_ACTION));
    }

    #[test]
    fn test_an_automatic_decision_without_an_action_is_blocked() {
        let got = decided(&automatic(Json::Null));
        assert!(gated(&got).contains(UNKNOWN_ACTION));
    }
}

mod validation_test {
    use super::*;

    const STAGES: [(&str, &str, &str, &str); 3] = [
        (
            "plan.satisfy",
            "plan",
            "AWAITING_PLAN_APPROVAL",
            "satisfy-gate",
        ),
        (
            "implementation.satisfy",
            "implementation",
            "AWAITING_LOCAL_IMPLEMENTATION_REVIEW",
            "satisfy-gate",
        ),
        (
            "acceptance.satisfy",
            "acceptance",
            "AWAITING_FUNCTIONAL_REVIEW",
            "satisfy-gate-acceptance",
        ),
    ];

    #[test]
    fn test_each_stage_launches_the_satisfy_gate_command_on_its_route() {
        for (id, stage, phase, route) in STAGES {
            let got = decided(&entry_answer(id, Some(WI), phase));
            assert_eq!(command_of(&got), format!("/satisfy-gate {stage} wi-1"));
            let info = got.protocol.unwrap();
            assert_eq!(info.route.as_deref(), Some(route));
            assert_eq!(
                (info.disposition.as_str(), info.action_id.as_deref()),
                ("validation", Some(id))
            );
        }
    }

    #[test]
    fn test_a_user_only_validator_a_foreign_role_a_changed_invocation_and_an_unknown_id_are_blocked(
    ) {
        let validator = |id: &str| with_role(action(id, Some(WI)), "validator");
        let cases = [
            (USER_ONLY_ACTION, user_only(validator("plan.satisfy"))),
            (
                UNKNOWN_WORKER_ROLE,
                with_role(validator("plan.satisfy"), "applier"),
            ),
            (
                INVOCATION_MISMATCH,
                invoking(
                    validator("plan.satisfy"),
                    json!("/satisfy-gate acceptance wi-1"),
                ),
            ),
            (
                UNKNOWN_ACTION,
                invoking(
                    validator("future.satisfy"),
                    json!("/satisfy-gate future wi-1"),
                ),
            ),
        ];
        for (code, action) in cases {
            let got = decided(&answering("validation", action));
            assert!(gated(&got).contains(code), "{got:?}");
        }
    }

    #[test]
    fn test_the_validator_role_is_not_an_automatic_role() {
        let got = decided(&automatic(with_role(
            action("plan.author", Some(WI)),
            "validator",
        )));
        assert!(gated(&got).contains(UNKNOWN_WORKER_ROLE));
        assert!(!AUTOMATIC_WORKER_ROLES.contains(&"validator"));
    }

    #[test]
    fn test_each_stage_route_is_single_agent_with_the_subagent_tools_disallowed() {
        for (id, _stage, _phase, route) in STAGES {
            let entry = PROTOCOL_ACTIONS
                .iter()
                .find(|(known, _)| *known == id)
                .unwrap()
                .1;
            assert_eq!(entry.route, route);
            let resolved = routing::resolve_route(route, &Default::default()).unwrap();
            let expected = match route {
                "satisfy-gate" => ("claude-haiku-5-5", "high"),
                _ => ("claude-sonnet-5-5", "medium"),
            };
            assert_eq!(
                (resolved.model.as_deref(), resolved.effort.as_deref()),
                (Some(expected.0), Some(expected.1))
            );
            assert!(resolved.single_agent);
            assert_eq!(resolved.disallowed_tools(), routing::SUBAGENT_TOOLS);
            let bound = routing::worker_disallowed_tools(&resolved, true);
            let tools = [
                routing::SUBAGENT_TOOLS,
                routing::BRANCH_GUARD_TOOLS,
                routing::ASYNC_UNOWNABLE_TOOLS,
            ]
            .concat();
            assert_eq!(bound, tools);
            assert!(!bound.iter().any(|tool| tool.contains("commit")));
        }
    }
}

mod invocation_rendering_test {
    use super::*;

    #[test]
    fn test_a_matching_invocation_is_launched_and_a_differing_one_is_blocked_naming_both_texts() {
        let action = invoking(
            action("plan.author", Some(WI)),
            json!("/milestone-plan wi-1 --extra"),
        );
        let got = decided(&automatic(action));
        let what = gated(&got);
        for part in [
            INVOCATION_MISMATCH,
            "plan.author",
            "/milestone-plan wi-1 --extra",
            "'/milestone-plan wi-1'",
            "2.7.0",
        ] {
            assert!(what.contains(part), "{what}");
        }
    }

    #[test]
    fn test_a_missing_invocation_on_an_automatic_action_is_a_mismatch() {
        let got = decided(&automatic(invoking(
            action("plan.author", Some(WI)),
            Json::Null,
        )));
        assert!(gated(&got).contains(INVOCATION_MISMATCH));
    }

    #[test]
    fn test_the_command_is_rendered_from_the_table_not_from_the_invocation() {
        let got = decided(&automatic(action("plan.author", Some(WI))));
        let rendered = rendered_command("plan.author", Some(WI), None).unwrap();
        assert_eq!(command_of(&got), rendered);
    }

    #[test]
    fn test_only_the_checklist_writer_is_told_the_sandbox_limits() {
        let writer = decided(&automatic(action("functional.prepare", Some(WI))));
        assert_eq!(command_of(&writer), "/prepare-functional-review wi-1");
        let addendum = writer.action.unwrap().task_addendum.unwrap();
        assert_eq!(addendum, sandbox_limits_note());
        assert!(addendum.contains("no network access"));
        for id in ["plan.author", "functional.apply_findings"] {
            let got = decided(&automatic(action(id, Some(WI))));
            assert_eq!(got.action.unwrap().task_addendum, None);
        }
    }

    fn start(over: Json) -> Json {
        let mut start = result(over);
        start.as_object_mut().unwrap().remove("basis");
        start["row"] = json!("1");
        start
    }

    #[test]
    fn test_plan_start_has_no_work_item_and_the_controller_appends_its_base() {
        let start = start(json!({"action": action("plan.start", None)}));
        let bare = decide_none(&start, None);
        assert_eq!(command_of(&bare), "/milestone-plan");
        assert_eq!(bare.observed_phase, Phase::NoPhase);
        let base = "c".repeat(40);
        let based = decide_none(&start, Some(&base));
        assert_eq!(command_of(&based), format!("/milestone-plan {base}"));
        assert_eq!(based.protocol.unwrap().document, value(&start));
    }

    #[test]
    fn test_plan_start_blocked_is_a_gate_without_a_work_item() {
        let got = decide_none(&start(json!({"disposition": "blocked"})), None);
        assert!(!got.automatic);
        assert_eq!(got.gate.unwrap().work_item_id, text(""));
        assert_eq!(got.observed_phase, Phase::NoPhase);
    }

    #[test]
    fn test_the_base_is_never_appended_to_another_action() {
        let base = "c".repeat(40);
        let command = rendered_command("plan.author", Some(WI), Some(&base)).unwrap();
        assert_eq!(command, "/milestone-plan wi-1");
        assert_eq!(bare_invocation("plan.author", Some(WI)).unwrap(), command);
    }
}

mod committed_state_gate_test {
    use super::*;

    const IMPLEMENTING: &str = "IMPLEMENTING";
    const SELF_REVIEWING: &str = "SELF_REVIEWING_IMPLEMENTATION";

    fn write_state(target: &Target, phase: &str, checkpoints: &Json) {
        let entry = json!({"work_item_id": WI, "phase": phase, "checkpoints": checkpoints});
        let state =
            json!({"schema_version": 1, "active_work_item_id": WI, "work_items": {WI: entry}});
        target.write(STATE_REL_PATH, state.to_string());
    }

    fn committed(phase: &str, checkpoints: &Json) -> Target {
        let target = Target::new();
        write_state(&target, phase, checkpoints);
        target.commit("state");
        target
    }

    fn decide(root: &Path, answer: &Json, phase: &str, checkpoints: &Json) -> Decision {
        decide_at(root, answer, Some((phase, checkpoints)), None, &[]).unwrap()
    }

    fn launch(target: &Target, id: &str, phase: &str, checkpoints: &Json) -> Decision {
        write_state(target, phase, checkpoints);
        let mut answer = automatic(with_role(action(id, Some(WI)), "implementer"));
        answer["basis"] = basis(phase, WI);
        decide(&target.root, &answer, phase, checkpoints)
    }

    fn checkpoints(first: &str, second: &str) -> Json {
        json!({"CP1": {"status": first}, "CP2": {"status": second}})
    }

    #[test]
    fn test_a_committed_state_launches() {
        let state = checkpoints("COMPLETE", "PENDING");
        let target = committed(IMPLEMENTING, &state);
        assert!(launch(&target, "implementation.checkpoint", IMPLEMENTING, &state).automatic);
    }

    #[test]
    fn test_an_uncommitted_complete_checkpoint_gates_at_an_implementation_phase() {
        let target = committed(IMPLEMENTING, &checkpoints("COMPLETE", "IN_PROGRESS"));
        let now = checkpoints("COMPLETE", "COMPLETE");
        let got = launch(&target, "implementation.checkpoint", IMPLEMENTING, &now);
        let what = gated(&got);
        assert!(what.contains("CP2") && what.contains("HEAD"), "{what}");
        assert_eq!(got.protocol.unwrap().disposition, "automatic");
    }

    #[test]
    fn test_an_uncommitted_self_reviewing_phase_gates() {
        let target = committed(IMPLEMENTING, &json!({}));
        let got = launch(
            &target,
            "implementation.self_review",
            SELF_REVIEWING,
            &json!({}),
        );
        assert!(gated(&got).contains(SELF_REVIEWING));
    }

    #[test]
    fn test_an_uncommitted_in_progress_checkpoint_is_the_dirty_resume_state_and_launches() {
        let target = committed(IMPLEMENTING, &json!({"CP1": {"status": "PENDING"}}));
        let now = json!({"CP1": {"status": "IN_PROGRESS"}});
        assert!(launch(&target, "implementation.checkpoint", IMPLEMENTING, &now).automatic);
    }

    #[test]
    fn test_a_plan_stage_phase_with_uncommitted_state_launches() {
        let phase = "AWAITING_LOCAL_PLAN_REVIEW";
        let target = committed(phase, &json!({"CP1": {"status": "PENDING"}}));
        let now = json!({"CP1": {"status": "COMPLETE"}});
        write_state(&target, phase, &now);
        let action = with_role(
            action("plan.review.local", Some(WI)),
            "independent_reviewer",
        );
        let mut answer = automatic(action);
        answer["basis"] = basis(phase, WI);
        assert!(decide(&target.root, &answer, phase, &now).automatic);
    }

    #[test]
    fn test_a_gate_decision_is_not_flagged() {
        let target = committed(IMPLEMENTING, &json!({"CP1": {"status": "IN_PROGRESS"}}));
        let now = json!({"CP1": {"status": "COMPLETE"}});
        write_state(&target, IMPLEMENTING, &now);
        let answer = result(json!({
            "disposition": "blocked", "basis": basis(IMPLEMENTING, WI),
            "reason": {"code": "plan_not_approved", "text": "t", "remedy": null},
        }));
        let got = decide(&target.root, &answer, IMPLEMENTING, &now);
        assert!(what(&got).contains("plan_not_approved"));
        assert!(!what(&got).contains("durably record"));
    }
}

/// Not the whole class: the job's and `explain`'s wiring is not ported.
mod warn_advisory_test {
    use super::*;

    const WARN: (&str, &str, &str) = ("gate_policy", "warn", "policy not adopted");
    const LINE: &str = "verify gate_policy: warn: policy not adopted";

    /// A repository whose protocol script answers `verify` with `checks` and `next-action` with
    /// a launching answer.
    fn target(healthy: bool, checks: &[(&str, &str, &str)]) -> Target {
        let envelope = |operation: &str, result: Json| {
            json!({"protocol": {"name": "workflow-orchestration", "version": "1.0"},
                   "workflow_release": "2.12.0", "operation": operation, "ok": true, "result": result})
        };
        let checks: Vec<Json> = checks
            .iter()
            .map(|(id, status, detail)| json!({"id": id, "status": status, "detail": detail}))
            .collect();
        let verify = envelope("verify", json!({"healthy": healthy, "checks": checks}));
        let next = envelope("next-action", automatic(action("plan.author", Some(WI))));
        let script = format!(
            "import sys\nanswers = {{'verify': {:?}, 'next-action': {:?}}}\n\
             sys.stdout.write(answers[sys.argv[5]])\n",
            verify.to_string(),
            next.to_string()
        );
        let target = Target::new();
        target.install(&[(target_repo::PROTOCOL, &script)]);
        target
    }

    fn call(target: &Target, name: &str) -> Json {
        let repo = json!({"root": target.text(), "release": "2.12.0", "version": "1.0"});
        let item = json!({"work_item_id": WI, "phase": "PLANNING", "checkpoints": {}});
        let args = json!([name, repo, item]);
        target.call("pdecision.call", args, json!({})).json()
    }

    #[test]
    fn test_warn_on_a_healthy_repository_is_no_gate_and_one_advisory() {
        let target = target(true, &[("state_valid", "pass", "ok"), WARN]);
        assert_eq!(call(&target, "preflight"), json!([null, [LINE]]));
    }

    #[test]
    fn test_an_unknown_status_is_an_advisory_not_a_gate() {
        let target = target(
            true,
            &[("state_valid", "pass", "ok"), ("new_check", "notice", "x")],
        );
        assert_eq!(
            call(&target, "preflight"),
            json!([null, ["verify new_check: notice: x"]])
        );
    }

    #[test]
    fn test_decide_after_preflight_carries_the_advisory_in_the_decision_evidence() {
        let got = call(&target(true, &[WARN]), "decide_after_preflight");
        assert_eq!(got[0]["automatic"], true);
        assert!(got[0]["evidence"]
            .as_array()
            .unwrap()
            .contains(&json!(LINE)));
        assert_eq!(got[1], json!([LINE]));
    }

    #[test]
    fn test_without_a_warn_the_evidence_is_unchanged() {
        let target = target(true, &[("state_valid", "pass", "ok")]);
        let got = call(&target, "decide_after_preflight");
        assert_eq!(got[0]["evidence"].as_array().unwrap().len(), 2);
        assert_eq!(got[1], json!([]));
    }

    fn unhealthy(checks: &[(&str, &str, &str)]) -> (Json, String) {
        let got = call(&target(false, checks), "preflight");
        let what = got[0]["gate"]["what_is_required"]
            .as_str()
            .unwrap()
            .to_owned();
        (got, what)
    }

    #[test]
    fn test_the_unhealthy_gate_lists_the_failing_then_the_warn_checks() {
        let (got, what) = unhealthy(&[
            ("state_valid", "fail", "bad state"),
            WARN,
            ("other", "warn", "second"),
        ]);
        assert!(what.contains(
            "(state_valid: bad state; gate_policy: warn: policy not adopted; other: warn: second)"
        ));
        let evidence = got[0]["evidence"].as_array().unwrap();
        assert_eq!(got[1].as_array().unwrap().len(), 2);
        assert_eq!(
            evidence[evidence.len() - 2..],
            got[1].as_array().unwrap()[..]
        );
        assert!(unhealthy(&[("state_valid", "fail", "bad state")])
            .1
            .contains("(state_valid: bad state)"));
    }

    #[test]
    fn test_unhealthy_with_only_warn_checks_reads_without_empty_parentheses() {
        let (_, what) = unhealthy(&[("state_valid", "pass", "ok"), WARN]);
        assert!(
            what.contains("unhealthy (gate_policy: warn: policy not adopted)"),
            "{what}"
        );
        assert!(what.contains("the `warn` checks are advisory") && !what.contains("()"));
    }

    #[test]
    fn test_unhealthy_with_nothing_to_name_has_a_readable_gate() {
        let (got, what) = unhealthy(&[("state_valid", "pass", "ok")]);
        assert_eq!(got[1], json!([]));
        assert!(what.contains("no check names a cause") && !what.contains("()"));
    }

    #[test]
    fn test_health_gate_is_the_preflight_gate_alone() {
        assert_eq!(call(&target(true, &[WARN]), "health_gate"), Json::Null);
    }
}
