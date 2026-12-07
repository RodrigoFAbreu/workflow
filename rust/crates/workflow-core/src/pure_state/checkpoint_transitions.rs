//! The checkpoint transitions of slice 5k: the state halves of a checkpoint's start
//! (`transition_checkpoint_in_progress`), its completion (`complete_checkpoint`, with the `WFR-69`
//! pre-flight table) and the second writer of `SELF_REVIEWING_IMPLEMENTATION`
//! (`enter_self_reviewing_implementation`).
//!
//! The state and the registry are decoded JSON an agent may have hand-edited: a wrong type raises
//! the exception CPython raises, at the same point (D-011). The ids, the start commit and the time
//! come from the commands and are `str`. `_primitive_held` (line 1799), the other function of the
//! slice, is [`crate::state_io::PrimitiveHeld`], the one process-wide held-set of the lock-order
//! primitives every lock port already records into.

use std::borrow::Cow;
use std::path::Path;

use serde_json::{Map, Value};

use super::completion::registry_completion_status;
use super::review_stages::py_plus_one;
use super::validate_leaf::{in_frozenset, repr_sorted};
use crate::constants::CHECKPOINT_START_LEGAL_PHASES;
use crate::errors::WorkflowError;
use crate::git::GitRunner;
use crate::git_transitions_5g2::{set_item, setdefault, subscript_mut};
use crate::pyfmt::ops::{py_get, py_iter, py_key, py_subscript, Hashing, PyKey};
use crate::pyfmt::os::py_realpath;
use crate::pyfmt::{py_eq, py_repr_str, py_repr_value, py_truthy};
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

/// `_PRE_CHECKPOINT_COMPLETION_PRE_FLIGHT` (line 12303): the completion-obligation ids that have
/// a `WFR-69` pre-flight. Any other id fails closed inside [`complete_checkpoint`].
/// The key set is checked against the live table by `tests/python_tables.rs`.
pub const PRE_CHECKPOINT_COMPLETION_PRE_FLIGHT: &[&str] = &["WFO-LEDGER-COVERAGE"];

/// The outstanding entry of an obligation id with no pre-flight bound to it.
pub const NO_PRE_FLIGHT: &str = "<no WFR-69 pre-flight bound to this obligation id>";

/// The pre-flights of `_PRE_CHECKPOINT_COMPLETION_PRE_FLIGHT`: `run` is called only for an id the
/// table holds and answers the undischarged item numbers (empty when every item is satisfied).
pub trait CompletionPreFlight {
    fn run(&self, obligation_id: &str, repo_root: &Path, work_item_id: &str) -> R<Vec<Value>>;
}

/// The table's real pre-flight: `WFO-LEDGER-COVERAGE` is `_pre_flight_wfo_ledger_coverage`
/// (line 12267), which starts its evidence tests through `python` in `temp`.
pub struct SystemPreFlight<'a> {
    pub git: &'a dyn GitRunner,
    pub python: &'a dyn GitRunner,
    pub temp: &'a dyn TempRoot,
}

impl CompletionPreFlight for SystemPreFlight<'_> {
    fn run(&self, obligation_id: &str, repo_root: &Path, work_item_id: &str) -> R<Vec<Value>> {
        match obligation_id {
            "WFO-LEDGER-COVERAGE" => crate::git_transitions_5e::pre_flight_wfo_ledger_coverage(
                self.git,
                self.python,
                self.temp,
                repo_root,
                &Value::from(work_item_id),
            ),
            other => unreachable!("{other:?} is not in _PRE_CHECKPOINT_COMPLETION_PRE_FLIGHT"),
        }
    }
}

/// `x.get(key, default)` of a value that must be a dict.
fn get_or(x: &Value, key: &str, default: Value) -> Result<Value, WorkflowError> {
    Ok(py_get(x, key)?.cloned().unwrap_or(default))
}

/// `state["work_items"][work_item_id]`, mutable.
fn item_mut<'a>(state: &'a mut Value, work_item_id: &str) -> R<&'a mut Value> {
    let items = subscript_mut(state, "work_items")?;
    subscript_mut(items, work_item_id)
}

/// `work_item["state_revision"] = work_item.get("state_revision", 1) + 1` and
/// `work_item["last_transition"] = now` on a work item already known to be a dict.
fn bump(work_item: &mut Value, now: &str) -> R<()> {
    let revision = py_plus_one(&get_or(work_item, "state_revision", Value::from(1))?)?;
    set_item(work_item, "state_revision", revision)?;
    set_item(work_item, "last_transition", Value::from(now))
}

/// `transition_checkpoint_in_progress(state, work_item_id, checkpoint_id, start_commit, now)`
/// (line 5245): records `checkpoints[checkpoint_id] = {status: IN_PROGRESS, start_commit}` and
/// `current_checkpoint_id` on a copy of the state, from a phase in `CHECKPOINT_START_LEGAL_PHASES`
/// only (`IllegalCheckpointStartPhaseError`).
pub fn transition_checkpoint_in_progress(
    state: &Value,
    work_item_id: &str,
    checkpoint_id: &str,
    start_commit: &str,
    now: &str,
) -> R<Value> {
    let mut new_state = state.clone();
    let work_item = item_mut(&mut new_state, work_item_id)?;
    let phase = py_get(work_item, "phase")?.cloned().unwrap_or(Value::Null);
    if !in_frozenset(&phase, CHECKPOINT_START_LEGAL_PHASES)? {
        return Err(Error::workflow(
            "IllegalCheckpointStartPhaseError",
            format!(
                "{} is at phase {} -- a checkpoint can only start IN_PROGRESS from phase in {}",
                py_repr_str(work_item_id),
                py_repr_value(&phase),
                repr_sorted(CHECKPOINT_START_LEGAL_PHASES)
            ),
        ));
    }
    let mut record = Map::new();
    record.insert("status".into(), Value::from("IN_PROGRESS"));
    record.insert("start_commit".into(), Value::from(start_commit));
    let checkpoints = subscript_mut(work_item, "checkpoints")?;
    set_item(checkpoints, checkpoint_id, Value::Object(record))?;
    set_item(
        work_item,
        "current_checkpoint_id",
        Value::from(checkpoint_id),
    )?;
    bump(work_item, now)?;
    Ok(new_state)
}

/// The registry entry `next((c for c in registry.get("checkpoints", []) if c["id"] ==
/// checkpoint_id), None)`: the generator stops at the first match, so a malformed entry after it
/// is never read.
fn entry_spec(registry: &Value, checkpoint_id: &str) -> Result<Option<Value>, WorkflowError> {
    let checkpoints = get_or(registry, "checkpoints", Value::Array(Vec::new()))?;
    let wanted = Value::from(checkpoint_id);
    for c in py_iter(&checkpoints)? {
        if py_eq(py_subscript(&c, "id")?, &wanted) {
            return Ok(Some(c));
        }
    }
    Ok(None)
}

/// `repr(outstanding)` of the obligation dict, in insertion order.
fn repr_outstanding(outstanding: &[(PyKey, Value, Value)]) -> String {
    let parts: Vec<String> = outstanding
        .iter()
        .map(|(_, key, items)| format!("{}: {}", py_repr_value(key), py_repr_value(items)))
        .collect();
    format!("{{{}}}", parts.join(", "))
}

/// `outstanding[key] = items`: an equal key (`True` and `1`) keeps its first spelling and place.
fn put(outstanding: &mut Vec<(PyKey, Value, Value)>, hash: PyKey, key: &Value, items: Value) {
    match outstanding.iter_mut().find(|(k, _, _)| *k == hash) {
        Some(slot) => slot.2 = items,
        None => outstanding.push((hash, key.clone(), items)),
    }
}

/// `WFR-69`'s pre-flight (lines 5317 to 5336): every completion obligation the registry entry of
/// `checkpoint_id` declares must have a pre-flight that finds nothing undischarged, before any
/// write (`UnsatisfiedCompletionObligationError`, naming every outstanding obligation).
fn completion_pre_flight(
    registry: &Value,
    work_item_id: &str,
    checkpoint_id: &str,
    repo_root: &Path,
    pre_flight: &dyn CompletionPreFlight,
) -> R<()> {
    let spec = entry_spec(registry, checkpoint_id)?;
    let obligation_ids = match &spec {
        // `(entry_spec or {})`: a matched entry is a dict holding "id", so it is truthy
        Some(entry) => get_or(entry, "completion_obligations", Value::Array(Vec::new()))?,
        None => Value::Array(Vec::new()),
    };
    if !py_truthy(&obligation_ids) {
        return Ok(());
    }
    let root = if repo_root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        repo_root
    };
    let repo_root = py_realpath(root)?;
    let mut outstanding: Vec<(PyKey, Value, Value)> = Vec::new();
    for obligation_id in py_iter(&obligation_ids)? {
        let hash = py_key(&obligation_id, Hashing::DictKey)?;
        let bound = match &hash {
            PyKey::Str(s) => PRE_CHECKPOINT_COMPLETION_PRE_FLIGHT
                .iter()
                .find(|id| **id == s.as_str()),
            _ => None,
        };
        let Some(id) = bound else {
            put(
                &mut outstanding,
                hash,
                &obligation_id,
                Value::Array(vec![Value::from(NO_PRE_FLIGHT)]),
            );
            continue;
        };
        let unresolved = pre_flight.run(id, &repo_root, work_item_id)?;
        if !unresolved.is_empty() {
            put(
                &mut outstanding,
                hash,
                &obligation_id,
                Value::Array(unresolved),
            );
        }
    }
    if outstanding.is_empty() {
        return Ok(());
    }
    Err(Error::workflow(
        "UnsatisfiedCompletionObligationError",
        format!(
            "{} cannot reach checkpoint-COMPLETE -- WFR-69 pre-flight found undischarged \
             reconciliation-table item(s) per obligation: {}",
            py_repr_str(checkpoint_id),
            repr_outstanding(&outstanding)
        ),
    ))
}

/// `complete_checkpoint(state, work_item_id, checkpoint_id, registry, now, repo_root=...)` (line
/// 5276): after the `WFR-69` pre-flight, marks `checkpoint_id` `COMPLETE`, clears
/// `current_checkpoint_id`, records `last_completed_checkpoint_id` and moves the phase to
/// `SELF_REVIEWING_IMPLEMENTATION` only when every registry checkpoint is now `COMPLETE`.
pub fn complete_checkpoint(
    state: &Value,
    work_item_id: &str,
    checkpoint_id: &str,
    registry: &Value,
    now: &str,
    repo_root: &Path,
    pre_flight: &dyn CompletionPreFlight,
) -> R<Value> {
    completion_pre_flight(registry, work_item_id, checkpoint_id, repo_root, pre_flight)?;
    let mut new_state = state.clone();
    let work_item = item_mut(&mut new_state, work_item_id)?;
    let checkpoints = subscript_mut(work_item, "checkpoints")?;
    let entry = setdefault(checkpoints, checkpoint_id, Value::Object(Map::new()))?;
    set_item(entry, "status", Value::from("COMPLETE"))?;
    set_item(work_item, "current_checkpoint_id", Value::Null)?;
    set_item(
        work_item,
        "last_completed_checkpoint_id",
        Value::from(checkpoint_id),
    )?;
    bump(work_item, now)?;
    let mut all_ids = Vec::new();
    for entry in py_iter(py_subscript(registry, "checkpoints")?)? {
        all_ids.push(py_subscript(&entry, "id")?.clone());
    }
    let mut all_complete = true;
    for cid in &all_ids {
        // `work_item["checkpoints"].get(cid, {})`: a dict by now (`setdefault` succeeded)
        let checkpoints = py_subscript(work_item, "checkpoints")?;
        let found = match py_key(cid, Hashing::DictKey)? {
            PyKey::Str(s) => py_get(checkpoints, &s)?.cloned(),
            _ => None,
        };
        let status = get_or(
            &found.unwrap_or(Value::Object(Map::new())),
            "status",
            Value::Null,
        )?;
        if status.as_str() != Some("COMPLETE") {
            all_complete = false;
            break;
        }
    }
    if all_complete {
        set_item(
            work_item,
            "phase",
            Value::from("SELF_REVIEWING_IMPLEMENTATION"),
        )?;
    }
    Ok(new_state)
}

/// `enter_self_reviewing_implementation(state, work_item_id, registry, now)` (line 5352): a no-op
/// at `SELF_REVIEWING_IMPLEMENTATION` (the input itself, [`Cow::Borrowed`], no revision bump);
/// from `IMPLEMENTING` with a terminal registry, the transition on a copy; an outstanding
/// checkpoint is `IncompleteCheckpointsForSelfReviewError` (carrying its id), any other phase
/// `IllegalSelfReviewEntryPhaseError`.
pub fn enter_self_reviewing_implementation<'s>(
    state: &'s Value,
    work_item_id: &str,
    registry: &Value,
    now: &str,
) -> R<Cow<'s, Value>> {
    let work_item = py_subscript(py_subscript(state, "work_items")?, work_item_id)?;
    let phase = py_get(work_item, "phase")?.cloned().unwrap_or(Value::Null);
    if phase.as_str() == Some("SELF_REVIEWING_IMPLEMENTATION") {
        return Ok(Cow::Borrowed(state));
    }
    if phase.as_str() != Some("IMPLEMENTING") {
        return Err(Error::workflow(
            "IllegalSelfReviewEntryPhaseError",
            format!(
                "enter_self_reviewing_implementation invoked for {} from phase {}, but the only \
                 legal source phase is 'IMPLEMENTING' (a work item already at \
                 'SELF_REVIEWING_IMPLEMENTATION' is a no-op)",
                py_repr_str(work_item_id),
                py_repr_value(&phase)
            ),
        ));
    }
    let (is_terminal, outstanding) = registry_completion_status(work_item, registry)?;
    if !is_terminal {
        return Err(Error::Workflow(
            WorkflowError::incomplete_checkpoints_for_self_review_with_id(
                format!(
                    "{} cannot enter SELF_REVIEWING_IMPLEMENTATION -- checkpoint {} is not \
                     COMPLETE; that phase's entry condition is 'all checkpoints implemented', so \
                     the outstanding checkpoint must be implemented through /milestone-implement, \
                     never skipped",
                    py_repr_str(work_item_id),
                    py_repr_value(&outstanding)
                ),
                outstanding,
            ),
        ));
    }
    let mut new_state = state.clone();
    let new_work_item = item_mut(&mut new_state, work_item_id)?;
    set_item(
        new_work_item,
        "phase",
        Value::from("SELF_REVIEWING_IMPLEMENTATION"),
    )?;
    bump(new_work_item, now)?;
    Ok(Cow::Owned(new_state))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    /// A pre-flight that answers fixed items and records its calls.
    struct Fixed {
        items: Vec<Value>,
        calls: RefCell<Vec<(String, String)>>,
    }

    impl CompletionPreFlight for Fixed {
        fn run(&self, id: &str, _root: &Path, work_item_id: &str) -> R<Vec<Value>> {
            self.calls
                .borrow_mut()
                .push((id.to_owned(), work_item_id.to_owned()));
            Ok(self.items.clone())
        }
    }

    fn fixed(items: Vec<Value>) -> Fixed {
        Fixed {
            items,
            calls: RefCell::new(Vec::new()),
        }
    }

    fn text<T: std::fmt::Debug>(r: R<T>) -> String {
        let e = r.unwrap_err();
        format!("{}: {}", e.class_name(), e.message())
    }

    fn state(item: Value) -> Value {
        json!({"work_items": {"w": item}})
    }

    #[test]
    fn start_records_the_checkpoint_and_bumps_the_revision() {
        let s =
            state(json!({"phase": "IMPLEMENTING", "checkpoints": {"C1": 1}, "state_revision": 4}));
        let out = transition_checkpoint_in_progress(&s, "w", "C1", "abc", "t").unwrap();
        assert_eq!(
            out["work_items"]["w"],
            json!({"phase": "IMPLEMENTING", "checkpoints": {"C1": {"status": "IN_PROGRESS", "start_commit": "abc"}},
                   "state_revision": 5, "current_checkpoint_id": "C1", "last_transition": "t"})
        );
        assert_eq!(
            s["work_items"]["w"]["state_revision"], 4,
            "the input is untouched"
        );
        let keys: Vec<_> = out["work_items"]["w"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert_eq!(
            keys,
            [
                "phase",
                "checkpoints",
                "state_revision",
                "current_checkpoint_id",
                "last_transition"
            ]
        );
    }

    #[test]
    fn start_refuses_a_phase_outside_the_legal_set() {
        let s = state(json!({"phase": "AMENDING_PLAN", "checkpoints": {}}));
        assert_eq!(
            text(transition_checkpoint_in_progress(&s, "w", "C1", "abc", "t")),
            "IllegalCheckpointStartPhaseError: 'w' is at phase 'AMENDING_PLAN' -- a checkpoint can \
             only start IN_PROGRESS from phase in ['IMPLEMENTING']"
        );
        let s = state(json!({"phase": ["x"]}));
        assert_eq!(
            text(transition_checkpoint_in_progress(&s, "w", "C1", "abc", "t")),
            "TypeError: cannot use 'list' as a set element (unhashable type: 'list')"
        );
        let s = state(json!({"phase": "IMPLEMENTING", "checkpoints": "x"}));
        assert_eq!(
            text(transition_checkpoint_in_progress(&s, "w", "C1", "abc", "t")),
            "TypeError: 'str' object does not support item assignment"
        );
    }

    #[test]
    fn complete_moves_the_phase_only_when_every_checkpoint_is_complete() {
        let reg = json!({"checkpoints": [{"id": "C1"}, {"id": "C2"}]});
        let s = state(
            json!({"phase": "IMPLEMENTING", "checkpoints": {"C1": {"status": "IN_PROGRESS"}}}),
        );
        let none = fixed(vec![]);
        let out = complete_checkpoint(&s, "w", "C1", &reg, "t", Path::new("."), &none).unwrap();
        assert_eq!(out["work_items"]["w"]["phase"], "IMPLEMENTING");
        assert_eq!(out["work_items"]["w"]["state_revision"], 2);
        let out = complete_checkpoint(&out, "w", "C2", &reg, "u", Path::new("."), &none).unwrap();
        assert_eq!(
            out["work_items"]["w"]["phase"],
            "SELF_REVIEWING_IMPLEMENTATION"
        );
        assert_eq!(out["work_items"]["w"]["last_completed_checkpoint_id"], "C2");
        assert_eq!(out["work_items"]["w"]["current_checkpoint_id"], Value::Null);
        assert!(none.calls.borrow().is_empty());
    }

    #[test]
    fn complete_runs_the_bound_pre_flight_and_fails_closed_on_the_rest() {
        let reg = json!({"checkpoints": [{"id": "C1", "completion_obligations":
            ["WFO-LEDGER-COVERAGE", "X", 1, true, null]}]});
        let s = state(json!({"phase": "IMPLEMENTING", "checkpoints": {}}));
        let some = fixed(vec![json!(3)]);
        assert_eq!(
            text(complete_checkpoint(&s, "w", "C1", &reg, "t", Path::new("."), &some)),
            "UnsatisfiedCompletionObligationError: 'C1' cannot reach checkpoint-COMPLETE -- WFR-69 \
             pre-flight found undischarged reconciliation-table item(s) per obligation: \
             {'WFO-LEDGER-COVERAGE': [3], 'X': ['<no WFR-69 pre-flight bound to this obligation \
             id>'], 1: ['<no WFR-69 pre-flight bound to this obligation id>'], None: ['<no WFR-69 \
             pre-flight bound to this obligation id>']}"
        );
        assert_eq!(
            some.calls.borrow().as_slice(),
            [("WFO-LEDGER-COVERAGE".to_owned(), "w".to_owned())]
        );
        let reg = json!({"checkpoints": [{"id": "C1", "completion_obligations": ["WFO-LEDGER-COVERAGE"]}]});
        let out =
            complete_checkpoint(&s, "w", "C1", &reg, "t", Path::new(""), &fixed(vec![])).unwrap();
        assert_eq!(
            out["work_items"]["w"]["phase"],
            "SELF_REVIEWING_IMPLEMENTATION"
        );
        let reg = json!({"checkpoints": [{"id": "C1", "completion_obligations": [[1]]}]});
        assert_eq!(
            text(complete_checkpoint(
                &s,
                "w",
                "C1",
                &reg,
                "t",
                Path::new("."),
                &some
            )),
            "TypeError: cannot use 'list' as a dict key (unhashable type: 'list')"
        );
    }

    /// A pre-flight that answers `[n]` on its n-th call.
    struct Counting(RefCell<i64>);

    impl CompletionPreFlight for Counting {
        fn run(&self, _id: &str, _root: &Path, _work_item_id: &str) -> R<Vec<Value>> {
            *self.0.borrow_mut() += 1;
            Ok(vec![json!(*self.0.borrow())])
        }
    }

    #[test]
    fn an_equal_obligation_key_keeps_its_first_spelling_and_takes_the_last_value() {
        let s = state(json!({"phase": "IMPLEMENTING", "checkpoints": {}}));
        let reg = json!({"checkpoints": [{"id": "C1", "completion_obligations":
            ["WFO-LEDGER-COVERAGE", "X", "WFO-LEDGER-COVERAGE", 1, true]}]});
        assert_eq!(
            text(complete_checkpoint(&s, "w", "C1", &reg, "t", Path::new("."), &Counting(RefCell::new(0)))),
            "UnsatisfiedCompletionObligationError: 'C1' cannot reach checkpoint-COMPLETE -- WFR-69 \
             pre-flight found undischarged reconciliation-table item(s) per obligation: \
             {'WFO-LEDGER-COVERAGE': [2], 'X': ['<no WFR-69 pre-flight bound to this obligation \
             id>'], 1: ['<no WFR-69 pre-flight bound to this obligation id>']}"
        );
    }

    #[test]
    fn enter_is_a_no_op_at_the_target_and_refuses_outstanding_work() {
        let reg = json!({"checkpoints": [{"id": "C1"}]});
        let s = state(json!({"phase": "SELF_REVIEWING_IMPLEMENTATION", "state_revision": 3}));
        assert!(matches!(
            enter_self_reviewing_implementation(&s, "w", &reg, "t").unwrap(),
            Cow::Borrowed(_)
        ));
        let s = state(json!({"phase": "IMPLEMENTING", "checkpoints": {}}));
        let e = enter_self_reviewing_implementation(&s, "w", &reg, "t").unwrap_err();
        let Error::Workflow(w) = &e else { panic!() };
        assert!(matches!(w.attr("outstanding_checkpoint_id"),
            Some(crate::errors::Attr::Json(v)) if v == "C1"));
        let s =
            state(json!({"phase": "IMPLEMENTING", "checkpoints": {"C1": {"status": "COMPLETE"}}}));
        let out = enter_self_reviewing_implementation(&s, "w", &reg, "t").unwrap();
        assert_eq!(
            out["work_items"]["w"]["phase"],
            "SELF_REVIEWING_IMPLEMENTATION"
        );
        assert_eq!(out["work_items"]["w"]["state_revision"], 2);
        let s = state(json!({"phase": "PLANNING"}));
        assert_eq!(
            text(enter_self_reviewing_implementation(&s, "w", &reg, "t")),
            "IllegalSelfReviewEntryPhaseError: enter_self_reviewing_implementation invoked for 'w' \
             from phase 'PLANNING', but the only legal source phase is 'IMPLEMENTING' (a work item \
             already at 'SELF_REVIEWING_IMPLEMENTATION' is a no-op)"
        );
    }

    #[test]
    fn primitive_held_is_the_state_io_guard() {
        use crate::state_io::{held_primitives, PrimitiveHeld};
        let pair = ("5".to_owned(), "/x/5k-unit-test".to_owned());
        {
            let _outer = PrimitiveHeld::new("5", "/x/5k-unit-test");
            {
                let _inner = PrimitiveHeld::new("5", "/x/5k-unit-test");
                assert_eq!(held_primitives().iter().filter(|p| **p == pair).count(), 2);
            }
            assert_eq!(held_primitives().iter().filter(|p| **p == pair).count(), 1);
        }
        assert!(!held_primitives().contains(&pair));
    }
}
