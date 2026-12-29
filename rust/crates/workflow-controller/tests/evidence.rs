//! Tests of `evidence` under the names of `tests/test_evidence.py`, for the functions that are
//! ported. `UncommittedImplementationStateGateTest` asks `evidence.decide`, which is not: here its
//! scenes ask for the facts that the gate shows. The `c9-*` parity cases compare the rest.

mod target_repo;

use serde_json::{json, Value as Json};
use workflow_controller::decision;
use workflow_controller::evidence::{
    bundle_generation_record_role, commit_trailers, committed_checkpoint_statuses,
    committed_work_item, uncommitted_implementation_state, RecordRole, Trailers,
    MILESTONE_IMPLEMENT_PHASES, STATE_REL_PATH,
};
use workflow_controller::gitrepo;
use workflow_controller::value::{loads, Value};

use target_repo::Target;

const WI: &str = "wi-1";
const IMPLEMENTING: &str = "IMPLEMENTING";
const SELF_REVIEWING: &str = "SELF_REVIEWING_IMPLEMENTATION";

fn write_state(target: &Target, work_items: &Json) {
    let state = json!({"schema_version": 1, "active_work_item_id": null, "work_items": work_items});
    target.write(STATE_REL_PATH, state.to_string());
}

fn commit_state(target: &Target, work_items: &Json) {
    write_state(target, work_items);
    target.commit("state");
}

fn entry(phase: &str, checkpoints: &Json) -> Json {
    json!({"work_item_id": WI, "phase": phase, "checkpoints": checkpoints})
}

/// The phase of the work item's committed entry; `None` when there is no entry.
fn phase_at(target: &Target, rev: &str) -> Option<String> {
    let entry = committed_work_item(&target.root, WI, rev).unwrap()?;
    match entry.get("phase") {
        Some(Value::Str(phase)) => Some(phase.clone()),
        other => panic!("{other:?}"),
    }
}

/// The committed statuses as `(work item, checkpoint, status)`.
fn statuses_at(target: &Target, rev: &str) -> Option<Vec<(String, String, String)>> {
    let found = committed_checkpoint_statuses(&target.root, rev).unwrap()?;
    let rows = found
        .into_iter()
        .map(|((item, checkpoint), status)| (item, checkpoint, status));
    Some(rows.collect())
}

fn rows(expected: &[(&str, &str, &str)]) -> Option<Vec<(String, String, String)>> {
    let row = |(a, b, c): &(&str, &str, &str)| (a.to_string(), b.to_string(), c.to_string());
    Some(expected.iter().map(row).collect())
}

fn facts(target: &Target, phase: &str, checkpoints: &Json) -> Vec<String> {
    write_state(target, &json!({ WI: entry(phase, checkpoints) }));
    let checkpoints = loads(&checkpoints.to_string()).unwrap();
    uncommitted_implementation_state(&target.root, WI, phase, &checkpoints).unwrap()
}

mod committed_state_read_test {
    use super::*;

    #[test]
    fn committed_values_win_over_uncommitted_working_tree_values() {
        let target = Target::new();
        let started = json!({"CP1": {"status": "COMPLETE"}, "CP2": {"status": "IN_PROGRESS"}});
        let complete = json!({"CP1": {"status": "COMPLETE"}, "CP2": {"status": "COMPLETE"}});
        commit_state(&target, &json!({ WI: entry(IMPLEMENTING, &started) }));
        write_state(&target, &json!({ WI: entry(SELF_REVIEWING, &complete) }));
        assert_eq!(phase_at(&target, "HEAD").as_deref(), Some(IMPLEMENTING));
        let first = rows(&[(WI, "CP1", "COMPLETE"), (WI, "CP2", "IN_PROGRESS")]);
        assert_eq!(statuses_at(&target, "HEAD"), first);

        target.commit("checkpoint CP2");
        assert_eq!(phase_at(&target, "HEAD").as_deref(), Some(SELF_REVIEWING));
        let second = rows(&[(WI, "CP1", "COMPLETE"), (WI, "CP2", "COMPLETE")]);
        assert_eq!(statuses_at(&target, "HEAD"), second);
        assert_eq!(phase_at(&target, "HEAD^").as_deref(), Some(IMPLEMENTING));
        assert_eq!(statuses_at(&target, "HEAD^"), first);
    }

    #[test]
    fn statuses_are_keyed_by_work_item_and_checkpoint() {
        let target = Target::new();
        let other = json!({"checkpoints": {"CP1": {"status": "IN_PROGRESS"}}});
        let mine = entry(IMPLEMENTING, &json!({"CP1": {"status": "COMPLETE"}}));
        commit_state(&target, &json!({ WI: mine, "wi-2": other }));
        let expected = rows(&[(WI, "CP1", "COMPLETE"), ("wi-2", "CP1", "IN_PROGRESS")]);
        assert_eq!(statuses_at(&target, "HEAD"), expected);
    }

    #[test]
    fn malformed_entries_are_skipped_never_read_as_complete() {
        let target = Target::new();
        let mixed = json!({"CP1": "COMPLETE", "CP2": {"status": 1}, "CP3": {"status": "COMPLETE"}});
        let items = json!({
            WI: entry(IMPLEMENTING, &mixed),
            "wi-2": {"work_item_id": "wi-2", "checkpoints": ["CP1"]},
            "wi-3": "not an object",
        });
        commit_state(&target, &items);
        let expected = rows(&[(WI, "CP3", "COMPLETE")]);
        assert_eq!(statuses_at(&target, "HEAD"), expected);
        let third = committed_work_item(&target.root, "wi-3", "HEAD").unwrap();
        assert_eq!(third, None);
    }

    #[test]
    fn unreadable_committed_state_is_none() {
        let target = Target::new();
        write_state(&target, &json!({ WI: entry(IMPLEMENTING, &json!({})) }));
        assert_eq!(phase_at(&target, "HEAD"), None);
        assert_eq!(statuses_at(&target, "HEAD"), None);
        for text in ["{not json", "[1, 2]", r#"{"work_items": []}"#] {
            target.write(STATE_REL_PATH, text);
            target.commit("unreadable state");
            assert_eq!(phase_at(&target, "HEAD"), None, "{text}");
            assert_eq!(statuses_at(&target, "HEAD"), None, "{text}");
        }
    }

    #[test]
    fn absent_work_item_and_unknown_revision_are_none() {
        let target = Target::new();
        commit_state(&target, &json!({ WI: entry(IMPLEMENTING, &json!({})) }));
        let absent = committed_work_item(&target.root, "wi-9", "HEAD").unwrap();
        assert_eq!(absent, None);
        assert_eq!(phase_at(&target, "no-such-rev"), None);
        assert_eq!(statuses_at(&target, "no-such-rev"), None);
    }

    #[test]
    fn repository_without_commits_is_none() {
        let target = Target::new();
        target.git(&["init", "-q", "../empty"]);
        let empty = target.dir.join("empty");
        assert_eq!(committed_work_item(&empty, WI, "HEAD").unwrap(), None);
        assert_eq!(committed_checkpoint_statuses(&empty, "HEAD").unwrap(), None);
    }

    /// Python reads a lone surrogate; the reader here refuses it (D-006). It must not become an
    /// unreadable state, nor one without the value.
    #[test]
    fn a_lone_surrogate_is_an_error() {
        let target = Target::new();
        target.write(
            STATE_REL_PATH,
            r#"{"work_items": {"wi-1": {"note": "\ud800"}}}"#,
        );
        target.commit("state");
        assert!(committed_work_item(&target.root, WI, "HEAD").is_err());
        let none = Value::Dict(Vec::new());
        assert!(uncommitted_implementation_state(&target.root, WI, IMPLEMENTING, &none).is_err());
    }
}

mod bundle_generation_record_role_test {
    use super::*;

    const RECORD: (&str, &str) = ("Workflow-Bundle-Generation-Record", "wi-1/2");
    const ITEM: (&str, &str) = ("Workflow-Work-Item", "wi-1");

    fn role(items: &[(&str, &str)]) -> Option<RecordRole> {
        let items = items.iter().map(|(k, v)| (k.to_string(), v.to_string()));
        let trailers: Trailers = items.collect();
        bundle_generation_record_role(Some(&trailers), WI)
    }

    #[test]
    fn ordinary_and_recovered_roles() {
        assert_eq!(role(&[RECORD, ITEM]), Some(RecordRole::Ordinary));
        let named = "a".repeat(40);
        let supersedes = ("Workflow-Supersedes", named.as_str());
        let recovered = role(&[RECORD, ITEM, supersedes]);
        assert_eq!(recovered, Some(RecordRole::Recovered));
    }

    #[test]
    fn any_other_trailer_set_has_no_role() {
        assert_eq!(bundle_generation_record_role(None, WI), None);
        for trailers in [
            &[][..],
            &[ITEM],
            &[RECORD],
            &[RECORD, ITEM, ("Co-Authored-By", "someone")],
            &[RECORD, ITEM, ("Workflow-Checkpoint", "CP1")],
        ] {
            assert_eq!(role(trailers), None, "{trailers:?}");
        }
    }

    #[test]
    fn a_record_naming_another_work_item_has_no_role_here() {
        for (record, item) in [
            ("wi-2/2", "wi-2"),
            ("wi-2/2", "wi-1"),
            ("wi-1/2", "wi-2"),
            ("wi-1", "wi-1"),
            ("wi-10/2", "wi-1"),
        ] {
            let found = role(&[(RECORD.0, record), (ITEM.0, item)]);
            assert_eq!(found, None, "{record} {item}");
        }
    }

    #[test]
    fn the_role_of_a_real_commit() {
        let target = Target::new();
        target.commit(&format!(
            "record\n\n{}: {}\n{}: {}",
            RECORD.0, RECORD.1, ITEM.0, ITEM.1
        ));
        let read = |rev| commit_trailers(&target.root, rev).unwrap();
        let found = read("HEAD");
        assert_eq!(
            bundle_generation_record_role(found.as_ref(), WI),
            Some(RecordRole::Ordinary)
        );
        assert_eq!(bundle_generation_record_role(found.as_ref(), "wi-2"), None);
        assert_eq!(read("HEAD^"), Some(Trailers::new()));
        assert_eq!(read("no-such-rev"), None);
    }

    /// Only a line feed ends a line of what Git writes.
    #[test]
    fn a_separator_in_a_trailer_is_a_part_of_its_value() {
        let target = Target::new();
        for separator in ["\u{2028}", "\u{85}", "\x0b", "\x0c", "\x1c", "\r"] {
            let value = format!("wi-1{separator}{}: wi-1/1", RECORD.0);
            let message = format!("Subject\n\n{}: {value}\n", ITEM.0);
            let commit = ["commit", "-q", "--allow-empty", "--cleanup=verbatim", "-m"];
            target.git(&[&commit[..], &[&message]].concat());
            let expected = Trailers::from([(ITEM.0.to_owned(), value.clone())]);
            let found = commit_trailers(&target.root, "HEAD").unwrap();
            assert_eq!(found, Some(expected), "{separator:?}");
            let found = gitrepo::commit_trailers(&target.root, "HEAD", None).unwrap();
            assert_eq!(found, [(ITEM.0.to_owned(), value)], "{separator:?}");
        }
        let message = format!(
            "Subject\r\n\r\n{}: {}\r\n{}: {}\r\n",
            RECORD.0, RECORD.1, ITEM.0, ITEM.1
        );
        target.git(&[
            "commit",
            "-q",
            "--allow-empty",
            "--cleanup=verbatim",
            "-m",
            &message,
        ]);
        let expected = [RECORD, ITEM].map(|(key, value)| (key.to_owned(), value.to_owned()));
        let found = commit_trailers(&target.root, "HEAD").unwrap();
        assert_eq!(found, Some(Trailers::from(expected)));
    }

    #[test]
    fn a_separator_in_the_name_of_a_tag_starts_no_other_name() {
        let target = Target::new();
        target.git(&["tag", "v1.0.0"]);
        for separator in ["\u{2028}", "\u{2029}", "\u{85}"] {
            target.git(&["tag", &format!("other{separator}v9.9.9")]);
        }
        let found = workflow_controller::version::tag_version(&target.root, "HEAD");
        assert_eq!(found.unwrap(), "1.0.0");
        let tags = gitrepo::ls_remote_tags(&target.root, ".", None).unwrap();
        assert_eq!(tags.len(), 4);
    }
}

mod uncommitted_implementation_state_gate_test {
    use super::*;

    const NONE: &[&str] = &[];

    #[test]
    fn a_committed_durable_state_has_no_facts() {
        let one = json!({"CP1": {"status": "COMPLETE"}});
        let started = json!({"CP1": {"status": "COMPLETE"}, "CP2": {"status": "IN_PROGRESS"}});
        let two = json!({"CP1": {"status": "COMPLETE"}, "CP2": {"status": "COMPLETE"}});
        for (phase, committed, working) in [
            (IMPLEMENTING, &one, &one),
            (IMPLEMENTING, &one, &started),
            (SELF_REVIEWING, &two, &two),
        ] {
            let target = Target::new();
            commit_state(&target, &json!({ WI: entry(phase, committed) }));
            assert_eq!(facts(&target, phase, working), NONE);
        }
    }

    #[test]
    fn an_uncommitted_checkpoint_completion() {
        let target = Target::new();
        let started = json!({"CP1": {"status": "IN_PROGRESS"}});
        commit_state(&target, &json!({ WI: entry(IMPLEMENTING, &started) }));
        assert_eq!(
            facts(&target, IMPLEMENTING, &json!({"CP1": {"status": "COMPLETE"}})),
            ["checkpoint 'CP1' is COMPLETE in the working tree's WORKFLOW_STATE.json, but its status \
              in the state committed at HEAD is 'IN_PROGRESS'"]
        );
    }

    #[test]
    fn an_uncommitted_self_review_transition() {
        let target = Target::new();
        let complete = json!({"CP1": {"status": "COMPLETE"}, "CP2": {"status": "COMPLETE"}});
        commit_state(&target, &json!({ WI: entry(IMPLEMENTING, &complete) }));
        assert_eq!(
            facts(&target, SELF_REVIEWING, &complete),
            ["the working tree's phase is 'SELF_REVIEWING_IMPLEMENTATION', but the committed phase \
              at HEAD is 'IMPLEMENTING'"]
        );
    }

    #[test]
    fn an_uncommitted_last_checkpoint_names_the_checkpoint_then_the_phase() {
        let target = Target::new();
        let one = json!({"CP1": {"status": "COMPLETE"}});
        commit_state(&target, &json!({ WI: entry(IMPLEMENTING, &one) }));
        let two = json!({"CP1": {"status": "COMPLETE"}, "CP2": {"status": "COMPLETE"}});
        assert_eq!(
            facts(&target, SELF_REVIEWING, &two),
            [
                "checkpoint 'CP2' is COMPLETE in the working tree's WORKFLOW_STATE.json, but its \
                 status in the state committed at HEAD is absent",
                "the working tree's phase is 'SELF_REVIEWING_IMPLEMENTATION', but the committed \
                 phase at HEAD is 'IMPLEMENTING'",
            ]
        );
    }

    #[test]
    fn another_work_items_committed_status_never_counts() {
        let target = Target::new();
        let other = json!({"checkpoints": {"CP1": {"status": "COMPLETE"}}});
        let mine = entry(IMPLEMENTING, &json!({}));
        commit_state(&target, &json!({ WI: mine, "wi-2": other }));
        assert_eq!(
            facts(&target, IMPLEMENTING, &json!({"CP1": {"status": "COMPLETE"}})),
            ["checkpoint 'CP1' is COMPLETE in the working tree's WORKFLOW_STATE.json, but its status \
              in the state committed at HEAD is absent"]
        );
    }

    #[test]
    fn an_unreadable_committed_state_fails_closed() {
        let target = Target::new();
        assert_eq!(
            facts(&target, SELF_REVIEWING, &json!({"CP1": {"status": "COMPLETE"}})),
            [
                "checkpoint 'CP1' is COMPLETE in the working tree's WORKFLOW_STATE.json, but its \
                 status in the state committed at HEAD is unreadable (WORKFLOW_STATE.json cannot be \
                 read at HEAD)",
                "the working tree's phase is 'SELF_REVIEWING_IMPLEMENTATION', but the committed \
                 phase at HEAD is None",
            ]
        );
    }

    #[test]
    fn the_gated_phases_are_the_milestone_implement_phases() {
        assert_eq!(MILESTONE_IMPLEMENT_PHASES, [IMPLEMENTING, SELF_REVIEWING]);
        let mut selected: Vec<String> = decision::AUTOMATIC_TRIPLES
            .iter()
            .filter(|(_, _, token)| *token == "/milestone-implement")
            .map(|(phase, _, _)| phase.to_string())
            .collect();
        selected.sort();
        selected.dedup();
        assert_eq!(selected, MILESTONE_IMPLEMENT_PHASES);
    }
}
