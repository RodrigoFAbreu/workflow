//! Slice P5a of the protocol port: the `next-action` engine of `workflow_protocol.py`
//! (Workflow 2.29.22, lines 879-1103, 1137-1149, 1376-1378 and 2304-2421).
//!
//! `_fn` (the function-to-module table [`condition_function_module`]), `_ConditionRefused`
//! ([`Stop::Refused`]), `_CallResult` ([`CallResult`]), the core of `_Context` ([`Context`]: `call`
//! with its memo and the row's declared classes, `memo_value`, `base_commit`, `registry`,
//! `regenerate_implementation_command`), `_match`/`_alt`/`_withdraw_alt`/`_gate_blocked`
//! ([`Match`]), `_snapshot`, `_decision`, `_condition_refused`, `evaluate_catalogue`, `decide` and
//! `op_next_action`.
//!
//! The row predicates are not here: [`crate::protocol_rows`] maps a row id to its predicate, one
//! table per slice, and names the slice that ports each row not ported yet. A row that is not
//! ported stops the evaluation with `NotImplementedError` naming that slice, so `next-action` never
//! answers a decision Python would not. Later slices add their `_Context` accessors as their own
//! `impl Context` blocks in their own files and their rows as their own table.
//!
//! Python calls a condition function through `_fn(name)`, resolved on its module at call time so a
//! test can patch it. Every function behind the table is native in Rust, so a row's thunk calls the
//! native function directly; the table itself is [`condition_function_module`].

use std::path::Path;

use serde_json::{Map, Value};

use crate::errors::WorkflowError;
use crate::git::GitRunner;
use crate::protocol_catalogue::{RowMeta, CATALOGUE, CONDITION_CALLS};
use crate::protocol_constants as k;
use crate::protocol_helpers::{
    basis, is_workflow_error, native_of_error, review_round, state_identity, work_item_of,
    ProtocolError, Raised,
};
use crate::protocol_lookup::{render_action, row_covers};
use crate::protocol_rows::row_predicate;
use crate::protocol_verify::load_valid_state;
use crate::pyfmt::conv::py_getitem;
use crate::pyfmt::ops::{py_get, py_gt, py_iter, py_key, py_sorted, Hashing, PyKey};
use crate::pyfmt::os::py_join;
use crate::pyfmt::{py_eq, py_repr_list, py_repr_value, py_str_value, py_truthy};
use crate::state_reader::load_json;
use crate::temp::TempRoot;
use crate::wferr::Error;

/// The seams a `next-action` evaluation reaches: git (the rows' native functions and the basis's
/// `head_commit`) and the scratch root (archive extraction in the bundle verifiers). Built with
/// [`NextActionEnv::new`]; a later slice that needs another seam adds a field here and a default
/// in `new`, so no caller changes.
#[derive(Clone, Copy)]
pub struct NextActionEnv<'a> {
    pub git: &'a dyn GitRunner,
    pub temp: &'a dyn TempRoot,
}

impl<'a> NextActionEnv<'a> {
    /// The production seams.
    pub fn new(git: &'a dyn GitRunner, temp: &'a dyn TempRoot) -> Self {
        NextActionEnv { git, temp }
    }
}

/// `_CONDITION_FUNCTION_MODULES[name].__name__`: the module `_fn(name)` resolves a condition
/// function on; `None` for a name the table lacks (Python's `KeyError`).
pub fn condition_function_module(name: &str) -> Option<&'static str> {
    Some(match name {
        "load_config"
        | "plan_review_publication_status"
        | "assert_apply_plan_review_feedback"
        | "assert_apply_review_feedback_binding"
        | "plan_approval_gate_status"
        | "implementing_entry_status"
        | "registry_completion_status"
        | "select_next_checkpoint"
        | "approval_review_content_id"
        | "verify_implementation_review_bundle"
        | "technical_approval_gate_status"
        | "is_technical_review_block_pinned"
        | "discover_current_functional_checklist_evidence"
        | "resolve_own_registry_completion_status" => "workflow_state",
        "assert_bundle_not_rejected"
        | "parse_review_feedback_header"
        | "assert_local_generation_matches"
        | "compute_bundle_id"
        | "assert_feedback_matches_bundle"
        | "resolve_feedback_dir"
        | "assert_functional_review_not_already_consumed" => "workflow_fingerprint",
        "effective_policy"
        | "evaluate_gate"
        | "pr_query_trigger"
        | "actionable_pr_keys"
        | "pr_approved_requirements" => "workflow_gate_policy",
        _ => return None,
    })
}

/// `_CallResult`: one condition call's outcome, its value or a declared exception with the kind
/// its class was declared under.
#[derive(Debug, Clone, PartialEq)]
pub struct CallResult {
    pub value: Value,
    pub error: Option<Error>,
    pub kind: Option<&'static str>,
}

impl CallResult {
    /// `result.ok`.
    pub fn ok(&self) -> bool {
        self.error.is_none()
    }
}

/// What ends a row predicate other than its answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Stop {
    /// `_ConditionRefused(row_id, exc)`: a Workflow exception no declared class of the row covers.
    Refused { row_id: String, exc: Error },
    /// Any other exception: it leaves `evaluate_catalogue` (an `internal_error` in the CLI).
    Raised(Error),
}

impl From<WorkflowError> for Stop {
    fn from(e: WorkflowError) -> Self {
        Stop::Raised(Error::Workflow(e))
    }
}

impl From<Error> for Stop {
    fn from(e: Error) -> Self {
        Stop::Raised(e)
    }
}

/// A row predicate's answer when it matches (`_match(...)`).
#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    /// `reason.code`: a `str` for every row but `_gate_blocked`'s, which is the gate's `cause`.
    pub code: Value,
    pub text: String,
    pub remedy: Option<String>,
    /// `_alt(action_id, **extra)`: the alternative's id and the keys added to its rendering.
    pub alternatives: Vec<(&'static str, Map<String, Value>)>,
    pub arguments: Map<String, Value>,
    pub satisfied_by: Value,
    pub action_id: Option<&'static str>,
    pub policy: Option<Value>,
}

impl Match {
    /// `_match(code, text, remedy)` with no alternatives, arguments, `satisfied_by`, action or
    /// policy.
    pub fn new(code: &str, text: impl Into<String>, remedy: Option<String>) -> Self {
        Match {
            code: Value::String(code.to_owned()),
            text: text.into(),
            remedy,
            alternatives: Vec::new(),
            arguments: Map::new(),
            satisfied_by: Value::Null,
            action_id: None,
            policy: None,
        }
    }

    /// `alternatives=[...]`.
    pub fn with_alternatives(
        mut self,
        alternatives: Vec<(&'static str, Map<String, Value>)>,
    ) -> Self {
        self.alternatives = alternatives;
        self
    }
}

/// `_alt(action_id)` with no extra keys.
pub fn alt(action_id: &'static str) -> (&'static str, Map<String, Value>) {
    (action_id, Map::new())
}

/// `_withdraw_alt()`.
pub fn withdraw_alt() -> (&'static str, Map<String, Value>) {
    alt("plan.withdraw")
}

/// `_gate_blocked(ctx, gate, **kwargs)`: `_match(gate["cause"], f"the approval gate is
/// unreachable: {gate['cause']}", ...)`; the caller sets the keyword fields on the result.
pub fn gate_blocked(gate: &Value) -> Result<Match, WorkflowError> {
    let cause = py_getitem(gate, &Value::String("cause".to_owned()))?;
    let mut m = Match::new(
        "",
        format!("the approval gate is unreachable: {}", py_str_value(&cause)),
        None,
    );
    m.code = cause;
    Ok(m)
}

/// One memo entry: `(function, key)` and the call's value or Workflow exception.
type MemoEntry = ((String, Option<String>), Result<Value, Error>);

/// The core of `_Context`: one `next-action` evaluation. The state is read once; every condition
/// call goes through [`Context::call`], which enforces the row's declared calls and memoizes what
/// a later row reuses. Later slices add their accessors in their own `impl Context` blocks.
pub struct Context<'a> {
    pub env: NextActionEnv<'a>,
    pub repo_root: &'a Path,
    pub state: &'a Value,
    /// `None` for the no-item rows.
    pub work_item_id: Option<String>,
    /// `state["work_items"][work_item_id]`, or `None` (Python's) for the no-item rows.
    pub work_item: Value,
    pub phase: Value,
    pub gv: Value,
    pub row_id: Option<String>,
    pub in_call: Option<String>,
    pub reached: Vec<(String, String)>,
    memo: Vec<MemoEntry>,
}

impl<'a> Context<'a> {
    /// `_Context(repo_root, state, work_item_id)`.
    pub fn new(
        env: NextActionEnv<'a>,
        repo_root: &'a Path,
        state: &'a Value,
        work_item_id: Option<&str>,
    ) -> Result<Self, Error> {
        let work_item = match work_item_id {
            Some(id) => {
                let items = py_getitem(state, &Value::String("work_items".to_owned()))?;
                py_getitem(&items, &Value::String(id.to_owned()))?
            }
            None => Value::Null,
        };
        let (phase, gv) = if py_truthy(&work_item) {
            (
                py_get(&work_item, "phase")?.cloned().unwrap_or(Value::Null),
                py_get(&work_item, "governing_workflow_version")?
                    .cloned()
                    .unwrap_or(Value::Null),
            )
        } else {
            (Value::Null, Value::Null)
        };
        Ok(Context {
            env,
            repo_root,
            state,
            work_item_id: work_item_id.map(str::to_owned),
            work_item,
            phase,
            gv,
            row_id: None,
            in_call: None,
            reached: Vec::new(),
            memo: Vec::new(),
        })
    }

    /// `ctx.work_item_id` as a JSON value (`None` is `null`).
    pub fn work_item_id_value(&self) -> Value {
        self.work_item_id
            .as_ref()
            .map_or(Value::Null, |id| Value::String(id.clone()))
    }

    /// `ctx.call(function, thunk, key=key)`: the row's declared entries for `function` (an
    /// undeclared call is `AssertionError`, an unknown row `KeyError`), the call recorded in
    /// `reached`, the thunk run once per `(function, key)` (a Workflow exception is memoized, any
    /// other propagates unmemoized), then the outcome classified against THIS row's entries: a
    /// value, a declared exception with its kind, or `_ConditionRefused`.
    pub fn call(
        &mut self,
        function: &str,
        key: Option<&str>,
        thunk: impl FnOnce(&Self) -> Result<Value, Error>,
    ) -> Result<CallResult, Stop> {
        let row_value = self
            .row_id
            .as_ref()
            .map_or(Value::Null, |r| Value::String(r.clone()));
        let row_id = match &self.row_id {
            Some(r) => r.clone(),
            None => {
                return Err(Error::builtin("KeyError", py_repr_value(&row_value)).into());
            }
        };
        let calls = CONDITION_CALLS
            .iter()
            .find(|(id, _)| *id == row_id)
            .map(|(_, calls)| *calls)
            .ok_or_else(|| Error::builtin("KeyError", py_repr_value(&row_value)))?;
        let entries: Vec<_> = calls.iter().filter(|c| c.function == function).collect();
        if entries.is_empty() {
            return Err(Error::builtin(
                "AssertionError",
                format!(
                    "catalogue row {row_id} calls {function}, which its CONDITION_CALLS entry does not declare"
                ),
            )
            .into());
        }
        self.reached.push((row_id.clone(), function.to_owned()));
        let memo_key = (function.to_owned(), key.map(str::to_owned));
        if !self.memo.iter().any(|(k, _)| *k == memo_key) {
            self.in_call = Some(function.to_owned());
            let outcome = thunk(self);
            self.in_call = None;
            match outcome {
                Ok(value) => self.memo.push((memo_key.clone(), Ok(value))),
                Err(e) if is_workflow_error(&e) => self.memo.push((memo_key.clone(), Err(e))),
                Err(e) => return Err(Stop::Raised(e)),
            }
        }
        let (_, outcome) = self
            .memo
            .iter()
            .find(|(k, _)| *k == memo_key)
            .expect("memoized above");
        let error = match outcome {
            Ok(value) => {
                return Ok(CallResult {
                    value: value.clone(),
                    error: None,
                    kind: None,
                })
            }
            Err(e) => e.clone(),
        };
        for entry in entries {
            if entry.classes.contains(&error.class_name()) {
                return Ok(CallResult {
                    value: Value::Null,
                    error: Some(error),
                    kind: Some(entry.kind),
                });
            }
        }
        Err(Stop::Refused { row_id, exc: error })
    }

    /// `ctx.memo_value(function, key)`: the memoized value, `None` (`null`) when the call was never
    /// made or raised.
    pub fn memo_value(&self, function: &str, key: Option<&str>) -> Value {
        self.memo
            .iter()
            .find(|((f, k), _)| f == function && k.as_deref() == key)
            .and_then(|(_, outcome)| outcome.as_ref().ok().cloned())
            .unwrap_or(Value::Null)
    }

    /// `ctx.base_commit`: `self.work_item["base_commit"]`.
    pub fn base_commit(&self) -> Result<Value, WorkflowError> {
        py_getitem(&self.work_item, &Value::String("base_commit".to_owned()))
    }

    /// `ctx.registry()`: the item's own registry (`registry_path`), or `None` for a registry-less
    /// item; a missing or corrupt declared file is a Workflow refusal (`CorruptJsonError`).
    pub fn registry(&self) -> Result<Value, Error> {
        let registry_path = match py_get(&self.work_item, "registry_path")? {
            None | Some(Value::Null) => return Ok(Value::Null),
            Some(p) => p.clone(),
        };
        let Value::String(relative) = &registry_path else {
            // `Path / value` of anything but a `str` (`os.PathLike` is not JSON).
            return Err(Error::builtin(
                "TypeError",
                format!(
                    "unsupported operand type(s) for /: 'PosixPath' and '{}'",
                    crate::pyfmt::py_type_name(&registry_path)
                ),
            ));
        };
        let path = py_join(self.repo_root, Path::new(relative));
        match load_json(&path)? {
            Some(registry @ Value::Object(_)) => Ok(registry),
            _ => Err(Error::workflow(
                "CorruptJsonError",
                format!("{relative} is missing or not a JSON object"),
            )),
        }
    }

    /// `ctx.regenerate_implementation_command()`: `./scripts/prepare-ai-review.sh <base> <stage>
    /// <id>`, `post-fix` when `implementation_revision` is an `int` (a `bool` too) above 1, else
    /// `implementation`.
    pub fn regenerate_implementation_command(&self) -> Result<String, WorkflowError> {
        let revision = py_get(&self.work_item, "implementation_revision")?;
        // `isinstance(revision, int)`: a JSON number (no float is read, D-011) or a `bool`.
        let post_fix = match revision {
            Some(v @ (Value::Number(_) | Value::Bool(_))) => py_gt(v, &Value::from(1))?,
            _ => false,
        };
        let stage = if post_fix {
            "post-fix"
        } else {
            "implementation"
        };
        let base = self.base_commit()?;
        Ok(format!(
            "./scripts/prepare-ai-review.sh {} {stage} {}",
            py_str_value(&base),
            py_str_value(&self.work_item_id_value())
        ))
    }
}

/// `_snapshot(ctx)`: the item's fields, the three values a row memoized (`null` when no row
/// made the call) and the derived review rounds.
fn snapshot(ctx: &Context) -> Result<Value, WorkflowError> {
    let work_item = &ctx.work_item;
    let registry = ctx.memo_value("registry_completion_status", None);
    let publication = ctx.memo_value(k::_P, None);
    let field = |name: &str| -> Result<Value, WorkflowError> {
        Ok(py_get(work_item, name)?.cloned().unwrap_or(Value::Null))
    };
    let status = |name: &str| -> Result<Value, WorkflowError> {
        Ok(match py_get(work_item, name)? {
            Some(record @ Value::Object(_)) => {
                py_get(record, "status")?.cloned().unwrap_or(Value::Null)
            }
            _ => Value::Null,
        })
    };
    let mut out = Map::new();
    out.insert("phase".into(), ctx.phase.clone());
    out.insert("governing_workflow_version".into(), ctx.gv.clone());
    out.insert("work_item_type".into(), field("work_item_type")?);
    out.insert("plan_revision".into(), field("plan_revision")?);
    out.insert(
        "implementation_revision".into(),
        field("implementation_revision")?,
    );
    out.insert(
        "current_checkpoint_id".into(),
        field("current_checkpoint_id")?,
    );
    out.insert(
        "next_checkpoint_id".into(),
        ctx.memo_value("select_next_checkpoint", None),
    );
    let registry_complete = if registry.is_null() {
        Value::Null
    } else {
        py_getitem(&registry, &Value::from(0))?
    };
    out.insert("registry_complete".into(), registry_complete);
    out.insert("plan_approval".into(), status("plan_approval")?);
    out.insert("technical_approval".into(), status("technical_approval")?);
    let publication_status = if publication.is_null() {
        Value::Null
    } else {
        py_getitem(&publication, &Value::String("status".to_owned()))?
    };
    out.insert("plan_review_publication_status".into(), publication_status);
    out.insert(
        "review_round".into(),
        review_round(work_item, &ctx.phase, &ctx.gv)?,
    );
    Ok(Value::Object(out))
}

/// `_decision(ctx, row, match)`: the matched row's decision, without `basis`/`snapshot`.
pub fn decision(ctx: &Context, row: &RowMeta, m: &Match) -> Result<Value, WorkflowError> {
    let id = ctx.work_item_id_value();
    let action_id = m.action_id.or(row.action_id);
    let mut alternatives = Vec::new();
    for (alternative_id, extra) in &m.alternatives {
        let mut alternative = render_action(&Value::from(*alternative_id), &id, &Value::Null)?;
        let object = alternative
            .as_object_mut()
            .expect("render_action answers a dict");
        for (key, value) in extra {
            object.insert(key.clone(), value.clone());
        }
        alternatives.push(alternative);
    }
    let action = match action_id {
        Some(a) => render_action(&Value::from(a), &id, &Value::Object(m.arguments.clone()))?,
        None => Value::Null,
    };
    let mut reason = Map::new();
    reason.insert("code".into(), m.code.clone());
    reason.insert("text".into(), Value::String(m.text.clone()));
    reason.insert(
        "remedy".into(),
        m.remedy.clone().map_or(Value::Null, Value::String),
    );
    let mut out = Map::new();
    out.insert("row".into(), Value::from(row.row_id));
    out.insert("disposition".into(), Value::from(row.disposition));
    out.insert("action".into(), action);
    out.insert("satisfied_by".into(), m.satisfied_by.clone());
    out.insert("alternatives".into(), Value::Array(alternatives));
    out.insert("reason".into(), Value::Object(reason));
    if let Some(policy) = &m.policy {
        out.insert("policy".into(), policy.clone());
    }
    Ok(Value::Object(out))
}

/// `_condition_refused(row, refused)`: the row blocks, naming the exception.
fn condition_refused(row: &RowMeta, exc: &Error) -> Value {
    serde_json::json!({
        "row": row.row_id,
        "disposition": "blocked",
        "action": null,
        "satisfied_by": null,
        "alternatives": [],
        "reason": {
            "code": "condition_refused",
            "text": format!("{}: {}", exc.class_name(), exc.message()),
            "remedy": null,
            "native": native_of_error(Some(exc)),
        },
    })
}

/// `evaluate_catalogue(repo_root, state, work_item_id)`: the first row whose phase, `gv` and
/// condition match, as a decision (without `basis`/`snapshot`), and the evaluation's context. A
/// covering row that is not ported yet is `NotImplementedError` naming its slice.
pub fn evaluate_catalogue<'a>(
    env: NextActionEnv<'a>,
    repo_root: &'a Path,
    state: &'a Value,
    work_item_id: Option<&str>,
) -> Result<(Value, Context<'a>), Error> {
    let mut ctx = Context::new(env, repo_root, state, work_item_id)?;
    for row in CATALOGUE {
        if row.no_item != work_item_id.is_none() {
            continue;
        }
        if !row.no_item && !row_covers(row, &ctx.phase, &ctx.gv)? {
            continue;
        }
        ctx.row_id = Some(row.row_id.to_owned());
        let predicate = row_predicate(row.row_id)?;
        match predicate(&mut ctx) {
            Ok(Some(m)) => return Ok((decision(&ctx, row, &m)?, ctx)),
            Ok(None) => {}
            Err(Stop::Refused { exc, .. }) => return Ok((condition_refused(row, &exc), ctx)),
            Err(Stop::Raised(e)) => return Err(e),
        }
    }
    Err(Error::builtin(
        "AssertionError",
        format!(
            "no catalogue row matched {} at ({}, {})",
            py_repr_value(&ctx.work_item_id_value()),
            py_repr_value(&ctx.phase),
            py_repr_value(&ctx.gv)
        ),
    ))
}

/// `x not in frozenset_of_str`: the value is hashed first (a list or a dict is the set-element
/// `TypeError`); only a `str` is a member.
fn in_str_frozenset(value: &Value, set: &[&str]) -> Result<bool, WorkflowError> {
    Ok(match py_key(value, Hashing::SetElement)? {
        PyKey::Str(s) => set.contains(&s.as_str()),
        _ => false,
    })
}

/// `decide(repo_root, state, work_item_id, expect_state_identity=...)`: `next-action`'s result for
/// `work_item_id`, or the active item, or with neither the no-item rows. The order is Python's: the
/// no-item `--expect-state-identity` refusal, `unknown_work_item`, the state identity and
/// `stale_decision`, `not_applicable` for an unsupported `gv`, `state_invalid` for an unknown phase,
/// the catalogue, then `basis` (git) and the snapshot.
pub fn decide(
    env: NextActionEnv<'_>,
    repo_root: &Path,
    state: &Value,
    work_item_id: &Value,
    expect_state_identity: &Value,
) -> Result<Value, Raised> {
    let mut id = work_item_id.clone();
    if id.is_null() {
        id = py_get(state, "active_work_item_id")?
            .cloned()
            .unwrap_or(Value::Null);
    }
    if id.is_null() {
        if !expect_state_identity.is_null() {
            return Err(ProtocolError::new(
                "invalid_request",
                "--expect-state-identity names a work item's state, and no work item is named or active",
                None,
            )
            .into());
        }
        let (decision, _ctx) = evaluate_catalogue(env, repo_root, state, None)?;
        let empty = Value::Object(Map::new());
        let items = match py_get(state, "work_items")? {
            Some(v) if py_truthy(v) => v,
            _ => &empty,
        };
        let ids = py_sorted(&py_iter(items)?)?;
        let mut out = Map::new();
        let mut snap = Map::new();
        snap.insert("work_item_ids".into(), Value::Array(ids));
        out.insert("snapshot".into(), Value::Object(snap));
        if let Value::Object(d) = decision {
            out.extend(d);
        }
        return Ok(Value::Object(out));
    }
    let work_item = work_item_of(state, &id)?;
    let current = state_identity(&id, state)?;
    if !expect_state_identity.is_null()
        && !py_eq(expect_state_identity, &Value::String(current.clone()))
    {
        return Err(ProtocolError::new(
            "stale_decision",
            format!(
                "{}'s state identity is {current}, not the decision's {}: re-decide with next-action",
                py_str_value(&id),
                py_str_value(expect_state_identity)
            ),
            None,
        )
        .into());
    }
    let version = py_get(&work_item, "governing_workflow_version")?
        .cloned()
        .unwrap_or(Value::Null);
    if !k::SUPPORTED_GOVERNING_VERSIONS
        .iter()
        .any(|v| py_eq(&Value::from(*v), &version))
    {
        let mut supported: Vec<String> = k::SUPPORTED_GOVERNING_VERSIONS
            .iter()
            .map(|v| (*v).to_owned())
            .collect();
        supported.sort_unstable();
        return Err(ProtocolError::new(
            "not_applicable",
            format!(
                "{}'s governing_workflow_version {} is not one of {}",
                py_str_value(&id),
                py_repr_value(&version),
                py_repr_list(&supported)
            ),
            None,
        )
        .into());
    }
    let phase = py_get(&work_item, "phase")?.cloned().unwrap_or(Value::Null);
    if !in_str_frozenset(&phase, crate::constants::KNOWN_PHASES)? {
        return Err(ProtocolError::new(
            "state_invalid",
            format!(
                "{}'s phase {} is not a known phase",
                py_str_value(&id),
                py_repr_value(&phase)
            ),
            None,
        )
        .into());
    }
    // `work_item_of` found the id among the keys of `work_items`, which is a dict in every state
    // `validate_state` accepts: the id is a `str`. A hand-made `work_items` list holding an int
    // equal to the id (Python goes on with an int id) is outside the domain, refused by name.
    let Some(id_text) = id.as_str().map(str::to_owned) else {
        return Err(Error::builtin(
            "NotImplementedError",
            "a work item id that is not a str is outside the protocol port's domain (work_items must be a dict)",
        )
        .into());
    };
    let (decision, ctx) = evaluate_catalogue(env, repo_root, state, Some(&id_text))?;
    let basis = basis(env.git, repo_root, state, &id)?;
    let snapshot = snapshot(&ctx)?;
    let mut out = Map::new();
    out.insert("basis".into(), basis);
    out.insert("snapshot".into(), snapshot);
    if let Value::Object(d) = decision {
        out.extend(d);
    }
    Ok(Value::Object(out))
}

/// `op_next_action(repo_root, args)`: the validated state (`load_valid_state`), then [`decide`]
/// with `--work-item` and `--expect-state-identity` (each a `str` or `None`).
pub fn op_next_action(
    env: NextActionEnv<'_>,
    repo_root: &Path,
    work_item: &Value,
    expect_state_identity: &Value,
) -> Result<Value, Raised> {
    let state = load_valid_state(env.git, repo_root)?;
    decide(env, repo_root, &state, work_item, expect_state_identity)
}
