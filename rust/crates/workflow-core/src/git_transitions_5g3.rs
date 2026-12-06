//! Step 5g, part 3 (slice 5g-3b, decision D-023 (a)): the acceptance gate report and act, the
//! manual verdict ingest and the module command line of `workflow_state.py` (Workflow 2.29.19;
//! each function names its Python line).
//!
//! - `acceptance_gate_report` (`--acceptance-gate`), `apply_acceptance_satisfaction` and
//!   `satisfy_acceptance_gate` (`--satisfy-acceptance`) run GP-3's `evaluate_gate` with the
//!   native [`NativeReviewGateStatus`], `gh` through the forge slice's `query_forge_pr_facts`
//!   (the caller's [`PrForge`]) and 5g's `complete_work_item` (the caller's
//!   [`ObligationSeams`]).
//! - `ingest_manual_review_verdict` and `_ingest_two_stage_manual_verdict` compose slice 3c-3's
//!   row selection, guards and baseline and slice 5f's feedback-only ingest inside one
//!   `state_transaction`.
//! - `_acceptance_gate_cli`, `_satisfy_acceptance_cli` and `_plan_review_publication_status_cli`
//!   (the module's `__main__`, its `argparse` parser through [`crate::pyargparse`]) answer
//!   [`CliOutcome`]: the exit status and what the command prints. An exception the Python lets
//!   escape is [`CliOutcome::traceback`]: exit status 1 and a traceback whose last line is the
//!   exception's.
//!
//! Typed parameters are listed in `docs/GIT_INVOCATION.md`, "Step 5g, part 3".

use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::clock::Clock;
use crate::constants::{
    _ACCEPTANCE_REPORT_BLOCKING_REQUIREMENTS, _ACCEPTANCE_REPORT_NOT_CHECKED,
    _ACCEPTANCE_REPORT_PR_REQUIREMENTS, ACCEPTANCE_SATISFACTION_KEY, DEFAULT_STATE_PATH,
    MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW, MANUAL_EXTERNAL_PLAN_REVIEW,
};
use crate::errors::{is_a, Attr, WorkflowError};
use crate::feedback::{assert_feedback_not_owned_by_other_work_item, assert_verdict_well_formed};
use crate::fingerprint_io::{assert_bundle_not_rejected, resolve_feedback_dir};
use crate::fingerprint_staging::remove_stage_baseline;
use crate::forge::query_forge_pr_facts;
use crate::gate_policy_evidence_git::{
    anchor_of, assert_acceptance_evidence_current, evaluate_gate, store_workflow_pr_fact,
    NativeGatePolicy, ReviewGateStatusSeam,
};
use crate::gate_policy_history::Gp;
use crate::git::{run_text, GitEnv, GitRunner};
use crate::git_state::absent_stored_pr_head;
use crate::git_transitions_5c_claims::acceptance_cli_context;
use crate::git_transitions_5e_claims::Stash;
use crate::git_transitions_5e_lifecycle::{get_v, obj, sv};
use crate::git_transitions_5f::ingest_feedback_only_verdict;
use crate::git_transitions_5f_policy::{NativeReviewGateStatus, PrForge};
use crate::git_transitions_5g::{complete_work_item, ObligationSeams};
use crate::git_transitions_5g2::{set_item, setdefault, subscript_mut};
use crate::ids::IdSource;
use crate::pure_state::acceptance::{
    acceptance_satisfied_by_trailer, build_acceptance_satisfaction,
};
use crate::pure_state::dispositions::finding_dispositions_report;
use crate::pure_state::file_digests::state_file_digest;
use crate::pure_state::findings::{
    finding_dispositions_cli, finding_dispositions_skeleton, finding_label,
};
use crate::pure_state::gate_reach::acceptance_reachability_blocker;
use crate::pure_state::manual_verdict::{
    manual_verdict_row_is_two_stage, parse_manual_verdict, record_manual_stage_baseline,
    require_manual_verdict_fields, select_manual_verdict_row, two_stage_manual_verdict_guards,
    GuardEnv, StageBaselineRequest,
};
use crate::pure_state::reopen::reopen_for_stored_fact;
use crate::pure_state::review_audit::{
    assert_ingest_reviewer_model_admissible, review_stage_audit, ReviewGatePolicy,
};
use crate::pure_state::review_bundles::{plan_review_publication_status, ReviewIo};
use crate::pure_state::review_stages::{
    local_approval_round, record_manual_implementation_review, record_manual_plan_review,
    ManualReview,
};
use crate::pure_state::validate_ledgers::acceptance_satisfaction_errors;
use crate::pyargparse::{Arg, ArgumentParser, FormatEnv, ParseError};
use crate::pyfmt::conv::PyInt;
use crate::pyfmt::dumps::{dumps_compact_sorted, dumps_indent2_sorted};
use crate::pyfmt::ops::{py_iter, py_subscript};
use crate::pyfmt::os::{path_text, py_join};
use crate::pyfmt::{py_repr_list, py_repr_value, py_str_value, py_strip, py_truthy, py_type_name};
use crate::state_io::{state_transaction, TxOptions};
use crate::state_reader::load_json;
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn wf(class: &str, message: String) -> Error {
    Error::workflow(class, message)
}

/// `state["work_items"][work_item_id]` for a `str` id.
fn work_item_of(state: &Value, work_item_id: &str) -> R<Value> {
    Ok(py_subscript(py_subscript(state, "work_items")?, work_item_id)?.clone())
}

/// `x in tuple_of_str`: `==` against each member, so only an equal `str` is in it.
fn in_str_tuple(x: &Value, members: &[&str]) -> bool {
    matches!(x, Value::String(s) if members.contains(&s.as_str()))
}

/// `dict(r, detail=detail)` of a requirement `evaluate_gate` built (a dict): a copy with
/// `detail` set in place.
fn with_detail(r: &Value, detail: &str) -> R<Value> {
    let mut copy = r.clone();
    set_item(&mut copy, "detail", sv(detail))?;
    Ok(copy)
}

fn blocker(code: &str, detail: Value) -> Value {
    obj(vec![("code", sv(code)), ("detail", detail)])
}

// ---------------------------------------------------------------------------------------------
// the acceptance gate report
// ---------------------------------------------------------------------------------------------

/// `acceptance_gate_report(repo_root, state, work_item_id)` (workflow_state.py:20360): what
/// `/satisfy-gate acceptance` would find before it queries GitHub, from the stored state and the
/// tree alone; no lock, no write, no `gh`. A stored pull-request fact whose head the repository
/// lacks (`AmbiguousBaseError` from the evaluation) is reported, and the gate is evaluated again
/// on a copy without the fact. `work_item_id` is the command line's value.
pub fn acceptance_gate_report(
    cx: Gp<'_>,
    status: &dyn ReviewGateStatusSeam,
    repo_root: &Path,
    state: &Value,
    work_item_id: &str,
) -> R<Value> {
    let work_item = work_item_of(state, work_item_id)?;
    let phase = get_v(&work_item, "phase")?;
    let wid = sv(work_item_id);
    let gate_id = sv("acceptance");
    let mut unresolvable_head: Option<String> = None;
    let mut gate = match evaluate_gate(cx, status, repo_root, state, &wid, &gate_id) {
        Ok(gate) => gate,
        Err(e) if is_a(e.class_name(), "AmbiguousBaseError") => {
            unresolvable_head = absent_stored_pr_head(cx.git, repo_root, &work_item)?;
            if unresolvable_head.is_none() {
                return Err(e);
            }
            let mut hidden = state.clone();
            let item = subscript_mut(subscript_mut(&mut hidden, "work_items")?, work_item_id)?;
            let evidence = setdefault(item, "gate_evidence", Value::Object(Map::new()))?;
            set_item(evidence, "pr", Value::Null)?;
            evaluate_gate(cx, status, repo_root, &hidden, &wid, &gate_id)?
        }
        Err(e) => return Err(e),
    };
    let stored = get_v(&gate, "requirements")?;
    let mut requirements: Vec<Value> = if py_truthy(&stored) {
        py_iter(&stored)?
    } else {
        Vec::new()
    };
    let mut unresolvable_detail: Option<String> = None;
    if let Some(head) = &unresolvable_head {
        let detail = format!(
            "the stored pull-request fact is for head {head}, which this repository does not \
             have; fetch it (git fetch) and run this report again"
        );
        let mut replaced = Vec::with_capacity(requirements.len());
        for r in &requirements {
            if in_str_tuple(py_subscript(r, "id")?, _ACCEPTANCE_REPORT_PR_REQUIREMENTS) {
                replaced.push(with_detail(r, &detail)?);
            } else {
                replaced.push(r.clone());
            }
        }
        requirements = replaced;
        set_item(
            &mut gate,
            "requirements",
            Value::Array(requirements.clone()),
        )?;
        unresolvable_detail = Some(detail);
    }
    let mut blockers: Vec<Value> = Vec::new();
    if let Some(b) = acceptance_reachability_blocker(cx.git, repo_root, &wid, &work_item)? {
        blockers.push(b);
    }
    if get_v(&gate, "mode")?.as_str() == Some("human") {
        blockers.push(blocker(
            "human_gate",
            sv("acceptance is a human gate; a person decides it"),
        ));
    } else {
        for r in &requirements {
            if in_str_tuple(
                py_subscript(r, "id")?,
                _ACCEPTANCE_REPORT_BLOCKING_REQUIREMENTS,
            ) && !py_truthy(py_subscript(r, "met")?)
            {
                let detail = format!(
                    "{}: {}",
                    py_str_value(py_subscript(r, "id")?),
                    py_str_value(py_subscript(r, "detail")?)
                );
                blockers.push(blocker("requirement_unmet", sv(&detail)));
            }
        }
    }
    if let Some(detail) = &unresolvable_detail {
        blockers.push(blocker("stored_pr_fact_unresolvable", sv(detail)));
    }
    let mut invalid = Value::Null;
    let mut missing: Vec<Value> = Vec::new();
    let mut skeleton = Value::Null;
    match finding_dispositions_report(&path_text(repo_root), state, &wid) {
        Err(e) if e.is_a("InvalidFindingDispositionsError") => {
            invalid = sv(e.message());
            blockers.push(blocker("dispositions_invalid", invalid.clone()));
        }
        Err(e) => return Err(e.into()),
        Ok(report) => {
            let mut pending = Vec::new();
            for item in &report {
                if py_subscript(item, "disposition")?.is_null() {
                    pending.push(item.clone());
                }
            }
            for item in &pending {
                missing.push(obj(vec![
                    ("key", py_subscript(item, "key")?.clone()),
                    ("label", sv(&finding_label(item)?)),
                ]));
            }
            if !pending.is_empty() {
                skeleton = finding_dispositions_skeleton(&Value::Array(report.clone()), &wid)?;
            }
            for item in &pending {
                blockers.push(blocker(
                    "disposition_missing",
                    py_subscript(item, "key")?.clone(),
                ));
            }
        }
    }
    let stored_pr_fact =
        match &unresolvable_detail {
            None => {
                let mut unmet = Vec::new();
                for r in &requirements {
                    if in_str_tuple(py_subscript(r, "id")?, _ACCEPTANCE_REPORT_PR_REQUIREMENTS)
                        && !py_truthy(py_subscript(r, "met")?)
                    {
                        unmet.push(obj(vec![
                            ("id", py_subscript(r, "id")?.clone()),
                            ("detail", py_subscript(r, "detail")?.clone()),
                        ]));
                    }
                }
                obj(vec![
                ("unmet", Value::Array(unmet)),
                (
                    "note",
                    sv("information only: the stage's own query replaces the stored fact before \
                        it decides"),
                ),
            ])
            }
            Some(detail) => {
                obj(vec![
            (
                "unmet",
                Value::Array(vec![obj(vec![
                    ("id", sv("pr_fact_current")),
                    ("detail", sv(detail)),
                ])]),
            ),
            (
                "note",
                sv("the stored fact cannot be read here, so this report cannot say what the \
                    stage's query would decide"),
            ),
        ])
            }
        };
    let query_pending =
        py_truthy(&get_v(&gate, "pending_query")?) && !py_truthy(&get_v(&gate, "satisfiable")?);
    let ready = blockers.is_empty();
    Ok(obj(vec![
        ("work_item_id", wid),
        ("phase", phase),
        ("gate", gate),
        ("stored_pr_fact", stored_pr_fact),
        (
            "dispositions",
            obj(vec![
                ("missing", Value::Array(missing)),
                ("invalid", invalid),
                ("skeleton", skeleton),
            ]),
        ),
        ("blockers", Value::Array(blockers)),
        ("query_pending", Value::Bool(query_pending)),
        ("ready", Value::Bool(ready)),
        (
            "not_checked",
            Value::Array(
                _ACCEPTANCE_REPORT_NOT_CHECKED
                    .iter()
                    .map(|s| sv(s))
                    .collect(),
            ),
        ),
    ]))
}

// ---------------------------------------------------------------------------------------------
// the acceptance act
// ---------------------------------------------------------------------------------------------

/// The seams of the acceptance act: the gate-policy context, the temp root of the state
/// transaction, the forge (`run=`, `resolve=`) and the obligation seams of `complete_work_item`.
#[derive(Clone, Copy)]
pub struct AcceptanceSeams<'a> {
    pub cx: Gp<'a>,
    pub temp: &'a dyn TempRoot,
    pub pr: PrForge<'a>,
    pub obligations: ObligationSeams<'a>,
}

impl AcceptanceSeams<'_> {
    fn status(&self) -> NativeReviewGateStatus<'_> {
        NativeReviewGateStatus {
            git: self.cx.git,
            temp: self.temp,
        }
    }
}

/// `apply_acceptance_satisfaction(state, work_item_id, now, *, repo_root)`
/// (workflow_state.py:21701): re-evaluates the acceptance gate on `state`, completes the item
/// and sets its `acceptance_satisfaction` in the returned state. `GateNotSatisfiableError` for
/// a gate that is human or unmet (`AcceptanceEvidenceNotCurrentError`), else whatever
/// `complete_work_item` raises. `work_item_id` and `now` are `&str` as `complete_work_item`'s.
pub fn apply_acceptance_satisfaction(
    s: AcceptanceSeams<'_>,
    state: &Value,
    work_item_id: &str,
    now: &str,
    repo_root: &Path,
) -> R<Value> {
    let status = s.status();
    let evaluation = match assert_acceptance_evidence_current(
        s.cx,
        &status,
        repo_root,
        state,
        &sv(work_item_id),
    ) {
        Err(e) if is_a(e.class_name(), "AcceptanceEvidenceNotCurrentError") => {
            return Err(wf(
                "GateNotSatisfiableError",
                format!("{}. Nothing was written", e.message()),
            ))
        }
        other => other?,
    };
    let record = build_acceptance_satisfaction(
        &evaluation,
        &sv(now),
        crate::protocol_constants::WORKFLOW_RELEASE,
    )?;
    let problems = acceptance_satisfaction_errors(&record);
    if !problems.is_empty() {
        return Err(wf(
            "InvalidAcceptanceSatisfactionError",
            problems.join("; "),
        ));
    }
    let mut new_state = complete_work_item(s.obligations, state, work_item_id, now, repo_root)?;
    let item = subscript_mut(subscript_mut(&mut new_state, "work_items")?, work_item_id)?;
    set_item(item, ACCEPTANCE_SATISFACTION_KEY, record)?;
    Ok(new_state)
}

fn undecidable(work_item_id: &str) -> Error {
    wf(
        "ForgeUndecidableError",
        format!(
            "{work_item_id}: no anchor commit (no technical approval and no reviewed \
             implementation head)"
        ),
    )
}

/// `satisfy_acceptance_gate(repo_root, work_item_id, *, now, run_ref=None, run=None,
/// resolve=None)` (workflow_state.py:21721): the act of `/satisfy-gate acceptance` in one
/// `state_transaction`: step 2a's phase and registry check, the forge query at the anchor commit
/// stored as `gate_evidence.pr` (and the reopen it may cause), the evaluation on that state, then
/// either only the stored fact and `GateNotSatisfiableError` after the transaction, or
/// `apply_acceptance_satisfaction`. Returns `{record, trailer}`.
pub fn satisfy_acceptance_gate(
    s: AcceptanceSeams<'_>,
    repo_root: &Path,
    work_item_id: &str,
    now: &str,
    run_ref: &Value,
) -> R<Value> {
    let cx = s.cx;
    let status = s.status();
    let seam = NativeGatePolicy { cx };
    let wid = sv(work_item_id);
    let now_v = sv(now);
    let outcome: RefCell<Map<String, Value>> = RefCell::new(Map::new());
    let mutator = |state: &mut Value| -> R<Value> {
        let work_item = work_item_of(state, work_item_id)?;
        if let Some(b) = acceptance_reachability_blocker(cx.git, repo_root, &wid, &work_item)? {
            let code = py_subscript(&b, "code")?.clone();
            let detail = py_subscript(&b, "detail")?.clone();
            return Err(Error::Workflow(WorkflowError::acceptance_preflight(
                py_str_value(&code),
                py_str_value(&detail),
            )));
        }
        let Some(anchor) = anchor_of(cx, repo_root, &wid, &work_item)? else {
            return Err(undecidable(work_item_id));
        };
        let query = query_forge_pr_facts(
            s.pr.forge,
            repo_root,
            py_subscript(&anchor, "commit")?,
            s.pr.run,
            s.pr.resolve,
        )?;
        let (with_fact, _) =
            store_workflow_pr_fact(cx, repo_root, state, &wid, &query, &now_v, run_ref)?;
        let (with_fact, reopen) =
            reopen_for_stored_fact(cx, &seam, repo_root, &with_fact, &wid, &now_v)?;
        outcome.borrow_mut().insert("reopen".into(), reopen);
        let evaluation =
            evaluate_gate(cx, &status, repo_root, &with_fact, &wid, &sv("acceptance"))?;
        if py_subscript(&evaluation, "mode")?.as_str() != Some("automatic")
            || !py_truthy(py_subscript(&evaluation, "satisfiable")?)
        {
            outcome.borrow_mut().insert("refused".into(), evaluation);
            return Ok(with_fact);
        }
        let completed = apply_acceptance_satisfaction(s, &with_fact, work_item_id, now, repo_root)?;
        let record = py_subscript(
            &work_item_of(&completed, work_item_id)?,
            ACCEPTANCE_SATISFACTION_KEY,
        )?
        .clone();
        outcome.borrow_mut().insert("record".into(), record);
        Ok(completed)
    };
    let stash = Stash::default();
    state_transaction(
        repo_root,
        |state: &mut Value| mutator(state).map_err(|e| stash.lower(e)),
        TxOptions::default(),
        s.temp,
    )
    .map_err(|w| stash.raise(w))?;
    let outcome = outcome.into_inner();
    if let Some(evaluation) = outcome.get("refused") {
        let mut unmet = Vec::new();
        for r in py_iter(py_subscript(evaluation, "requirements")?)? {
            if !py_truthy(py_subscript(&r, "met")?) {
                unmet.push(format!(
                    "{}: {}",
                    py_str_value(py_subscript(&r, "id")?),
                    py_str_value(py_subscript(&r, "detail")?)
                ));
            }
        }
        let mut message = format!(
            "{work_item_id}/acceptance: the gate is not satisfiable by policy (mode {}); unmet: \
             {}. Only the pull-request fact the query read was stored",
            py_repr_value(py_subscript(evaluation, "mode")?),
            py_repr_list(&unmet)
        );
        let reopen = outcome
            .get("reopen")
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        if py_truthy(&get_v(&reopen, "reopened")?) {
            message.push_str(&format!(
                "; the item was reopened for remediation on {} (run /apply-pr-review \
                 {work_item_id})",
                py_str_value(py_subscript(&reopen, "key")?)
            ));
        }
        return Err(wf("GateNotSatisfiableError", message));
    }
    let record = outcome
        .get("record")
        .cloned()
        .expect("a transaction that did not refuse recorded the satisfaction");
    let trailer = acceptance_satisfied_by_trailer(&record)?;
    Ok(obj(vec![("record", record), ("trailer", sv(&trailer))]))
}

// ---------------------------------------------------------------------------------------------
// the manual verdict ingest
// ---------------------------------------------------------------------------------------------

/// The seams of the manual verdict ingest: git (the guards, the baseline), the temp root (the
/// state transaction, the feedback file), the ids of the baseline's staging names, the bundle
/// readers (the content ids) and the gate policy of the reviewer-model check and the audit.
#[derive(Clone, Copy)]
pub struct IngestSeams<'a> {
    pub git: &'a dyn GitRunner,
    pub temp: &'a dyn TempRoot,
    pub ids: &'a dyn IdSource,
    pub io: &'a ReviewIo<'a>,
    pub policy: &'a dyn ReviewGatePolicy,
}

/// The arguments of the ingest after the repository and the seams.
#[derive(Clone, Copy)]
pub struct IngestRequest<'a> {
    pub work_item_id: &'a str,
    pub stage: &'a str,
    pub verdict_text: &'a str,
    pub now: &'a str,
    pub two_stage_only: bool,
    pub run_ref: Option<&'a str>,
}

/// `_STAGE_BASELINE_ROLES[stage]`.
fn baseline_role(stage: &str) -> R<&'static str> {
    match stage {
        "plan" => Ok(MANUAL_EXTERNAL_PLAN_REVIEW),
        "implementation" => Ok(MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW),
        other => Err(Error::builtin("KeyError", crate::pyfmt::py_repr_str(other))),
    }
}

/// A field the parser or a guard answers as a `str`.
fn text<'a>(fields: &'a Value, key: &str) -> R<&'a str> {
    let value = py_subscript(fields, key)?;
    value.as_str().ok_or_else(|| {
        Error::builtin(
            "NotImplementedError",
            format!("{key} must be a str, not {}", py_type_name(value)),
        )
    })
}

/// `ingest_manual_review_verdict(repo_root, work_item_id, *, stage, verdict_text, now,
/// two_stage_only=False, run_ref=None)` (workflow_state.py:18541): the one ingest of a manual
/// external review verdict. The verdict is parsed, the row is peeked from the working state
/// (`(_load_json(...) or {})["work_items"][work_item_id]`), and a two-stage row goes to
/// `_ingest_two_stage_manual_verdict`, a feedback-only row to `_ingest_feedback_only_verdict`.
/// Returns `{stage, verdict, review_content_id, round, bundle_id, advisory, feedback_written}`.
/// The baseline's warning goes to `stderr`.
pub fn ingest_manual_review_verdict(
    s: IngestSeams<'_>,
    stderr: &mut dyn Write,
    repo_root: &Path,
    req: IngestRequest<'_>,
) -> R<Value> {
    let parsed = parse_manual_verdict(req.verdict_text);
    let loaded = load_json(&py_join(repo_root, Path::new(DEFAULT_STATE_PATH)))?;
    let state = match loaded {
        Some(v) if py_truthy(&v) => v,
        _ => Value::Object(Map::new()),
    };
    let peek = work_item_of(&state, req.work_item_id)?;
    if manual_verdict_row_is_two_stage(&peek, req.stage, req.two_stage_only)? {
        return ingest_two_stage_manual_verdict(s, stderr, repo_root, req, &parsed);
    }
    ingest_feedback_only_verdict(
        repo_root,
        s.temp,
        req.work_item_id,
        req.stage,
        req.verdict_text,
        &parsed,
    )
}

/// `_ingest_two_stage_manual_verdict(repo_root, work_item_id, *, stage, verdict_text, parsed,
/// now, two_stage_only, run_ref=None)` (workflow_state.py:18649): one `state_transaction` whose
/// mutator selects the row again, checks the fields and the verdict's shape, runs the guards,
/// the rejection marker and the reviewer-model check, builds the audit of an `APPROVE`, computes
/// the manual writer's state and records the stage baseline of a `REVISE` or `APPROVE`; its
/// `before_publish` stores the verdict as `REVIEW_FEEDBACK.md`, and its `on_failure` removes the
/// baseline this ingest wrote.
pub fn ingest_two_stage_manual_verdict(
    s: IngestSeams<'_>,
    stderr: &mut dyn Write,
    repo_root: &Path,
    req: IngestRequest<'_>,
    parsed: &Value,
) -> R<Value> {
    let work_item_id = req.work_item_id;
    let stage = req.stage;
    let verdict_text = req.verdict_text;
    let outcome: RefCell<Map<String, Value>> = RefCell::new(Map::new());
    let pre_state: RefCell<Option<Value>> = RefCell::new(None);
    let baseline: RefCell<Option<PyInt>> = RefCell::new(None);
    let stash = Stash::default();
    let guard_env = GuardEnv {
        git: s.git,
        io: s.io,
    };
    let mut mutator = |state: &Value| -> R<Value> {
        let work_item = work_item_of(state, work_item_id)?;
        let row = select_manual_verdict_row(&work_item, stage, req.two_stage_only)?;
        if !py_truthy(py_subscript(&row, "two_stage")?) {
            return Err(Error::builtin(
                "AssertionError",
                format!(
                    "{work_item_id}'s ingest row changed under the lock: {}",
                    py_repr_value(&row)
                ),
            ));
        }
        let fields = require_manual_verdict_fields(parsed, true)?;
        assert_verdict_well_formed(verdict_text)?;
        let guarded = two_stage_manual_verdict_guards(
            &guard_env,
            repo_root,
            state,
            work_item_id,
            stage,
            verdict_text,
            &fields,
        )?;
        assert_bundle_not_rejected(repo_root, work_item_id)?;
        let status = text(&fields, "status")?;
        assert_ingest_reviewer_model_admissible(
            s.policy,
            repo_root,
            state,
            work_item_id,
            stage,
            status,
            verdict_text,
        )?;
        let audit = if status == "APPROVE" {
            review_stage_audit(
                s.policy,
                repo_root,
                state,
                work_item_id,
                stage,
                verdict_text,
                req.run_ref,
            )?
        } else {
            None
        };
        let round = match py_subscript(&fields, "round")? {
            Value::Null => local_approval_round(&work_item, stage)?,
            r => r.clone(),
        };
        let review_content_id = text(&guarded, "review_content_id")?;
        let bundle_id = py_subscript(&fields, "reviewed_bundle_id")?;
        let review = ManualReview {
            verdict: status,
            bundle_id,
            round: &round,
            now: req.now,
            current_review_content_id: review_content_id,
            feedback_role: text(&fields, "reviewer_role")?,
            feedback_review_content_id: text(&fields, "review_content_id")?,
            audit: audit.as_ref(),
            verdict_text: Some(verdict_text),
        };
        let new_state = if stage == "plan" {
            record_manual_plan_review(state, work_item_id, &review)?
        } else {
            record_manual_implementation_review(state, work_item_id, &review)?
        };
        {
            let mut o = outcome.borrow_mut();
            o.insert("stage".into(), sv(stage));
            o.insert("verdict".into(), sv(status));
            o.insert("review_content_id".into(), sv(review_content_id));
            o.insert("round".into(), round.clone());
            o.insert("bundle_id".into(), bundle_id.clone());
            o.insert(
                "advisory".into(),
                py_subscript(&guarded, "advisory")?.clone(),
            );
        }
        *pre_state.borrow_mut() = Some(state.clone());
        if status == "REVISE" || status == "APPROVE" {
            let bundle = match bundle_id {
                Value::Null => None,
                other => Some(other.as_str().ok_or_else(|| {
                    Error::builtin(
                        "NotImplementedError",
                        format!(
                            "reviewed_bundle_id must be a str, not {}",
                            py_type_name(other)
                        ),
                    )
                })?),
            };
            *baseline.borrow_mut() = record_manual_stage_baseline(
                s.git,
                s.ids,
                &mut *stderr,
                repo_root,
                work_item_id,
                &new_state,
                &StageBaselineRequest {
                    stage,
                    status,
                    review_content_id,
                    bundle_id: bundle,
                    verdict_text,
                    now: req.now,
                },
            )?;
        }
        Ok(new_state)
    };
    let before_publish = |_new_state: &Value| -> Result<(), WorkflowError> {
        let attempt = (|| -> R<bool> {
            let state = pre_state.borrow_mut().take();
            let feedback_dir: PathBuf = resolve_feedback_dir(repo_root, work_item_id)?;
            Ok(crate::claims_io::store_manual_verdict(
                repo_root,
                &feedback_dir,
                verdict_text,
                |existing| {
                    assert_feedback_not_owned_by_other_work_item(
                        existing,
                        work_item_id,
                        state.as_ref(),
                    )
                },
                s.temp,
            )?)
        })();
        match attempt {
            Ok(w) => {
                outcome
                    .borrow_mut()
                    .insert("feedback_written".into(), Value::Bool(w));
                Ok(())
            }
            Err(e) => Err(stash.lower(e)),
        }
    };
    let undo_baseline = || -> Result<(), WorkflowError> {
        if let Some(revision) = baseline.borrow().as_ref() {
            if let Ok(role) = baseline_role(stage) {
                remove_stage_baseline(repo_root, work_item_id, role, Some(revision));
            }
        }
        Ok(())
    };
    state_transaction(
        repo_root,
        |state: &mut Value| mutator(state).map_err(|e| stash.lower(e)),
        TxOptions {
            path: Path::new(DEFAULT_STATE_PATH),
            before_publish: Some(Box::new(before_publish)),
            on_failure: Some(Box::new(undo_baseline)),
        },
        s.temp,
    )
    .map_err(|w| stash.raise(w))?;
    Ok(Value::Object(outcome.into_inner()))
}

// ---------------------------------------------------------------------------------------------
// the command line
// ---------------------------------------------------------------------------------------------

/// What a command prints and its exit status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOutcome {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

impl CliOutcome {
    fn out(status: i32, stdout: String) -> Self {
        CliOutcome {
            status,
            stdout,
            stderr: String::new(),
        }
    }

    /// An exception the Python lets escape `__main__`: exit status 1 and the traceback on
    /// stderr. The frames are not reproduced (the parity cases compare a traceback by its
    /// exception class, `py-runtime-exception`); the last line is the exception's own
    /// (`module.Class: message`, the class qualified as the interpreter prints it: bare for a
    /// builtin and for a class of `workflow_state.py` run as the script, since `traceback`
    /// omits the module for `__main__` and `builtins`).
    pub fn traceback(e: &Error) -> Self {
        let class = e.class_name();
        let module = crate::exception_table::EXCEPTION_CLASSES
            .iter()
            .chain(crate::exception_table::BUILTIN_EXCEPTION_CLASSES)
            .find(|(name, _, _)| *name == class)
            .map(|(_, _, module)| *module);
        let qualified = match module {
            Some("workflow_state") | Some("builtins") | None => class.to_string(),
            Some(m) => format!("{m}.{class}"),
        };
        let message = e.message();
        let last = if message.is_empty() {
            qualified
        } else {
            format!("{qualified}: {message}")
        };
        CliOutcome {
            status: 1,
            stdout: String::new(),
            stderr: format!("Traceback (most recent call last):\n{last}\n"),
        }
    }
}

/// `json.dumps(value, sort_keys=True)`: ASCII, keys sorted, the default separators `", "` and
/// `": "`, no indent.
pub fn dumps_sorted_default(value: &Value) -> Result<String, WorkflowError> {
    match value {
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            let mut parts = Vec::with_capacity(keys.len());
            for k in keys {
                parts.push(format!(
                    "{}: {}",
                    dumps_compact_sorted(&Value::String(k.clone()))?,
                    dumps_sorted_default(&o[k.as_str()])?
                ));
            }
            Ok(format!("{{{}}}", parts.join(", ")))
        }
        Value::Array(a) => {
            let mut parts = Vec::with_capacity(a.len());
            for v in a {
                parts.push(dumps_sorted_default(v)?);
            }
            Ok(format!("[{}]", parts.join(", ")))
        }
        other => dumps_compact_sorted(other),
    }
}

/// The `{"error", "message"[, ...]}` fields of a failure: `_AcceptanceCliRefusal`'s `name`, else
/// the class; the message; the `code` attribute when it is a `str`.
fn failure_fields(e: &Error) -> (String, String, Option<String>) {
    match e {
        Error::Workflow(w) if w.class() == "_AcceptanceCliRefusal" => {
            let name = match w.attr("name") {
                Some(Attr::Str(s)) => s.clone(),
                _ => w.class().to_owned(),
            };
            (name, w.message().to_owned(), None)
        }
        Error::Workflow(w) => {
            let code = match w.attr("code") {
                Some(Attr::Str(s)) => Some(s.clone()),
                Some(_) => None,
                None => class_code(w.class()).map(str::to_owned),
            };
            (w.class().to_owned(), w.message().to_owned(), code)
        }
        other => (other.class_name().to_owned(), other.message(), None),
    }
}

/// `getattr(exc, "code", None)` of an exception that sets no `code` of its own: the class
/// attribute `workflow_forge`'s `ForgeError` family declares (`code = "forge_..."`), found
/// through the class's ancestry as Python's attribute lookup finds it.
fn class_code(class: &str) -> Option<&'static str> {
    crate::errors::ancestry(class)
        .into_iter()
        .find_map(|c| match c {
            "ForgeError" => Some("forge_error"),
            "ForgeUnavailableError" => Some("forge_unavailable"),
            "ForgeUndecidableError" => Some("forge_undecidable"),
            "ForgeProvenanceRequiredError" => Some("forge_provenance_required"),
            "ForgeDigestMismatchError" => Some("forge_digest_mismatch"),
            "ForgeRepositoryMismatchError" => Some("forge_repository_mismatch"),
            "ForgeUnparseableError" => Some("forge_unparseable"),
            "BacklogScriptUnavailableError" => Some("declaration_invalid"),
            _ => None,
        })
}

/// `_acceptance_gate_cli(work_item_id)` (workflow_state.py:20473): `--acceptance-gate` run in
/// `cwd`. The report as one sorted, indented JSON document (exit 0), or one `{"error",
/// "message"}` object (exit 1).
pub fn acceptance_gate_cli(
    cx: Gp<'_>,
    temp: &dyn TempRoot,
    cwd: &Path,
    work_item_id: &str,
) -> R<CliOutcome> {
    let status = NativeReviewGateStatus { git: cx.git, temp };
    let attempt = (|| -> R<Value> {
        let (repo_root, state) = acceptance_cli_context(cx.git, cwd, &sv(work_item_id))?;
        acceptance_gate_report(cx, &status, &repo_root, &state, work_item_id)
    })();
    match attempt {
        Ok(report) => Ok(CliOutcome::out(
            0,
            format!("{}\n", dumps_indent2_sorted(&report)?),
        )),
        Err(e) => {
            let (name, message, _) = failure_fields(&e);
            let body = obj(vec![("error", sv(&name)), ("message", sv(&message))]);
            Ok(CliOutcome::out(
                1,
                format!("{}\n", dumps_sorted_default(&body)?),
            ))
        }
    }
}

/// `_satisfy_acceptance_cli(work_item_id, *, now=None, run=None, resolve=None)`
/// (workflow_state.py:20514): `--satisfy-acceptance` run in `cwd`. `{record, trailer}` (exit 0)
/// or one `{"error", "message", "state_changed"[, "code"]}` object (exit 1); `state_changed`
/// compares the state file's digest before the transaction with the one after the failure.
/// `now` is the Python's callable's answer, else the [`Clock`]'s stamp.
pub fn satisfy_acceptance_cli(
    s: AcceptanceSeams<'_>,
    clock: &dyn Clock,
    cwd: &Path,
    work_item_id: &str,
    now: Option<&str>,
) -> R<CliOutcome> {
    let mut repo_root: Option<PathBuf> = None;
    let mut before: Option<String> = None;
    let attempt = (|| -> R<Value> {
        let (root, _state) = acceptance_cli_context(s.cx.git, cwd, &sv(work_item_id))?;
        repo_root = Some(root.clone());
        before = state_file_digest(&root)?;
        let stamp = match now {
            Some(n) => n.to_owned(),
            None => clock.utc_now_stamp(),
        };
        satisfy_acceptance_gate(s, &root, work_item_id, &stamp, &Value::Null)
    })();
    match attempt {
        Ok(result) => Ok(CliOutcome::out(
            0,
            format!("{}\n", dumps_indent2_sorted(&result)?),
        )),
        Err(e) => {
            let (name, message, code) = failure_fields(&e);
            let changed = match &repo_root {
                Some(root) => state_file_digest(root)? != before,
                None => false,
            };
            let mut body = obj(vec![
                ("error", sv(&name)),
                ("message", sv(&message)),
                ("state_changed", Value::Bool(changed)),
            ]);
            if let (Some(code), Value::Object(m)) = (code, &mut body) {
                m.insert("code".into(), sv(&code));
            }
            Ok(CliOutcome::out(
                1,
                format!("{}\n", dumps_sorted_default(&body)?),
            ))
        }
    }
}

/// The parser `_plan_review_publication_status_cli` builds: its docstring as the description
/// and a required mutually exclusive group of six options.
pub fn publication_status_parser(prog: &str) -> ArgumentParser {
    let mut parser = ArgumentParser::new(prog).description(PUBLICATION_STATUS_CLI_DOC);
    let group = parser.add_mutually_exclusive_group(true);
    for option in [
        "--plan-review-publication-status",
        "--finding-dispositions",
        "--acceptance-gate",
        "--satisfy-acceptance",
        "--write-findings-record",
        "--commit-gate-policy-floor",
    ] {
        parser.add_group_argument(group, Arg::new([option]).metavar("WORK_ITEM_ID"));
    }
    parser
}

/// `_plan_review_publication_status_cli.__doc__` (the compiler strips its indentation).
pub const PUBLICATION_STATUS_CLI_DOC: &str = "CLI (`D-Plan-Review-Bundle-Binding`, workflow-2.6.0), read-only except the last two options: print
`plan_review_publication_status` for one work item as a single JSON
object -- the contract Controller consumes instead of re-deriving the
table. Rows 4d and 6 print `{\"error\": <name>, \"message\": ...}` and exit
1. That option writes nothing. `--finding-dispositions` (workflow-2.14.0) is the second,
equally read-only option, and `--acceptance-gate` (workflow-2.26.0) the third.
`--satisfy-acceptance` (workflow-2.27.0) is the fourth and the first that writes:
through `state_transaction`, as `satisfy_acceptance_gate` does. `--write-findings-record`
(workflow-2.28.0) is the fifth: it writes only the findings record file, no state.
`--commit-gate-policy-floor` (workflow-2.29.0) is the sixth: it commits the gate-policy floor after the completion commit.";

/// Everything the module's command line reaches: the acceptance seams (git, the temp root, the
/// forge and the obligation seams), the clock of the two commands that stamp, and the content-id
/// source of the publication status.
pub struct CliSeams<'a> {
    pub acceptance: AcceptanceSeams<'a>,
    pub clock: &'a dyn Clock,
    pub io: &'a ReviewIo<'a>,
}

/// `git rev-parse --show-toplevel` from `cwd`, stripped (`Path(_run([...]).strip())`).
fn toplevel(git: &dyn GitRunner, cwd: &Path) -> R<PathBuf> {
    let out = run_text(
        git,
        &["git", "rev-parse", "--show-toplevel"],
        cwd,
        GitEnv::Inherit,
    )?;
    Ok(PathBuf::from(py_strip(&out)))
}

/// `_plan_review_publication_status_cli(argv)` (workflow_state.py:20689), the module's
/// `__main__` (`sys.exit(...)` of its answer): the parse (usage and help through
/// [`crate::pyargparse`], `prog` given by the caller, coloured when `colorize`), then the first
/// option given in the order the Python tests them, run in `cwd`. An exception the Python lets
/// escape is [`CliOutcome::traceback`]. `cwd` is `None` when the working directory no longer
/// exists: each command then fails where its `Path.cwd()` raises `FileNotFoundError`.
pub fn plan_review_publication_status_cli(
    s: &CliSeams<'_>,
    cwd: Option<&Path>,
    prog: &str,
    argv: &[String],
    env: &FormatEnv,
    colorize: bool,
) -> CliOutcome {
    let parser = publication_status_parser(prog).colorize(colorize);
    let ns = match parser.parse_args(argv, env) {
        Ok(ns) => ns,
        Err(ParseError::Exit {
            status,
            stdout,
            stderr,
        }) => {
            return CliOutcome {
                status,
                stdout,
                stderr,
            }
        }
        Err(ParseError::Raised(message)) => unreachable!("an exiting parser raised {message}"),
    };
    let arg = |dest: &str| ns.get(dest).and_then(|v| v.as_str()).map(str::to_owned);
    match dispatch(s, cwd, &arg) {
        Ok(outcome) => outcome,
        Err(e) => CliOutcome::traceback(&e),
    }
}

/// The one-line failure body of a command whose `Path.cwd()` raised, before it knew its
/// repository (every `*_changed` is `false`, `commit` is `null`).
fn cwd_failure(extra: &[(&str, Value)]) -> R<CliOutcome> {
    let mut pairs = vec![
        ("error", sv("FileNotFoundError")),
        ("message", sv(CWD_GONE)),
    ];
    pairs.extend(extra.iter().cloned());
    Ok(CliOutcome::out(
        1,
        format!("{}\n", dumps_sorted_default(&obj(pairs))?),
    ))
}

/// `str()` of `Path.cwd()`'s `FileNotFoundError`.
const CWD_GONE: &str = "[Errno 2] No such file or directory";

fn dispatch(
    s: &CliSeams<'_>,
    cwd: Option<&Path>,
    arg: &dyn Fn(&str) -> Option<String>,
) -> R<CliOutcome> {
    let Some(cwd) = cwd else {
        let no = Value::Bool(false);
        return if arg("commit_gate_policy_floor").is_some() {
            cwd_failure(&[("commit", Value::Null), ("state_changed", no)])
        } else if arg("write_findings_record").is_some() {
            cwd_failure(&[("record_changed", no.clone()), ("state_changed", no)])
        } else if arg("satisfy_acceptance").is_some() {
            cwd_failure(&[("state_changed", no)])
        } else if arg("acceptance_gate").is_some() || arg("finding_dispositions").is_some() {
            cwd_failure(&[])
        } else {
            Err(Error::builtin("FileNotFoundError", CWD_GONE))
        };
    };
    let a = s.acceptance;
    if let Some(id) = arg("commit_gate_policy_floor") {
        let (status, stdout) = crate::git_transitions_5f_policy::commit_gate_policy_floor_cli(
            a.cx,
            a.temp,
            s.clock,
            cwd,
            &sv(&id),
            None,
        )?;
        return Ok(CliOutcome::out(status, stdout));
    }
    if let Some(id) = arg("write_findings_record") {
        let (status, stdout) =
            crate::git_transitions_5e::write_findings_record_cli(a.cx.git, cwd, &sv(&id))?;
        return Ok(CliOutcome::out(status, stdout));
    }
    if let Some(id) = arg("satisfy_acceptance") {
        return satisfy_acceptance_cli(a, s.clock, cwd, &id, None);
    }
    if let Some(id) = arg("acceptance_gate") {
        return acceptance_gate_cli(a.cx, a.temp, cwd, &id);
    }
    if let Some(id) = arg("finding_dispositions") {
        let root = match toplevel(a.cx.git, cwd) {
            Ok(root) => root,
            Err(e) => {
                let body = obj(vec![
                    ("error", sv(e.class_name())),
                    ("message", sv(&e.message())),
                ]);
                return Ok(CliOutcome::out(
                    1,
                    format!("{}\n", dumps_sorted_default(&body)?),
                ));
            }
        };
        let (status, stdout) = finding_dispositions_cli(&root, &sv(&id));
        return Ok(CliOutcome::out(status, stdout));
    }
    let repo_root = toplevel(a.cx.git, cwd)?;
    let work_item_id = arg("plan_review_publication_status").unwrap_or_default();
    let state =
        load_json(&py_join(&repo_root, Path::new(DEFAULT_STATE_PATH)))?.unwrap_or(Value::Null);
    match plan_review_publication_status(&repo_root, &state, &work_item_id, s.io) {
        Ok(status) => {
            let shown: Map<String, Value> = status
                .fields
                .into_iter()
                .filter(|(k, _)| !k.starts_with('_'))
                .collect();
            Ok(CliOutcome::out(
                0,
                format!("{}\n", dumps_sorted_default(&Value::Object(shown))?),
            ))
        }
        Err(e) if is_a(e.class_name(), "PlanReviewBindingInconsistentError") => {
            let body = obj(vec![
                ("error", sv(e.class_name())),
                ("message", sv(&e.message())),
            ]);
            Ok(CliOutcome::out(
                1,
                format!("{}\n", dumps_sorted_default(&body)?),
            ))
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_default_separators_and_sorted_keys_are_python_s() {
        let v = json!({"b": [1, {"y": null, "x": "é"}], "a": true, "c": {}, "d": []});
        assert_eq!(
            dumps_sorted_default(&v).unwrap(),
            r#"{"a": true, "b": [1, {"x": "\u00e9", "y": null}], "c": {}, "d": []}"#
        );
    }

    #[test]
    fn a_forge_class_code_is_found_through_the_ancestry() {
        assert_eq!(
            class_code("ForgeUndecidableError"),
            Some("forge_undecidable")
        );
        assert_eq!(class_code("ForgeError"), Some("forge_error"));
        assert_eq!(
            class_code("BacklogScriptUnavailableError"),
            Some("declaration_invalid")
        );
        assert_eq!(class_code("GateNotSatisfiableError"), None);
        let e = Error::workflow("ForgeUnavailableError", "m");
        assert_eq!(
            failure_fields(&e),
            (
                "ForgeUnavailableError".into(),
                "m".into(),
                Some("forge_unavailable".into())
            )
        );
    }

    #[test]
    fn a_traceback_ends_with_the_qualified_exception() {
        let e = Error::workflow("PlanReviewBundleUnverifiedError", "m");
        assert!(CliOutcome::traceback(&e)
            .stderr
            .ends_with("\nPlanReviewBundleUnverifiedError: m\n"));
        let e = Error::builtin("KeyError", "'wi'");
        let t = CliOutcome::traceback(&e);
        assert_eq!(t.status, 1);
        assert!(t.stderr.starts_with("Traceback (most recent call last):\n"));
        assert!(t.stderr.ends_with("\nKeyError: 'wi'\n"));
    }
}
