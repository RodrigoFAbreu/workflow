//! Slice A2b-ii's step subcommands (`docs/protocol/a2bii.md`): the plan review steps `review
//! context`, `review record-local`, `review ingest-manual` and `review apply-check` (each `--stage
//! plan`; slice A2d adds the implementation stage of the first three), and the amendment steps
//! `amendment request`, `amendment clear-witness` and `amendment clear-resolution`. Each runs the
//! ported frozen functions in the order its command body calls them (`review-plan.md` steps 2 to
//! 8, `record-manual-plan-review.md`'s one call, `apply-plan-review.md` step 1,
//! `request-plan-amendment.md` steps 0 to 3), as the Python reference step
//! `rust/parity/tools/steps/steps_a2bii.py` does.
//!
//! `amendment request` is the one committing step: under [`with_locks`] it takes the lifecycle
//! lock (9) inside `request_plan_amendment_transaction`, as the frozen entry point does, writes
//! the state through [`Txn::publish_for_commit`] (OQ2's restore), commits the state file alone and
//! then runs the gate-policy content check (exit 4). A published, uncommitted amendment request of
//! its own is committed as it is (OQ2, A2-INV section 6 row 6).

use std::path::Path;

use serde_json::{Map, Value};

use crate::constants::{DEFAULT_STATE_PATH, LOCAL_RUN_REF_PREFIX, TWO_STAGE_PLAN_REVIEW_VERSIONS};
use crate::errors::Attr;
use crate::feedback::{
    assert_feedback_not_owned_by_other_work_item, assert_verdict_well_formed,
    parse_review_feedback_binding_fields,
};
use crate::fingerprint_constants::{CHANGES_SINCE_REVIEW_FILE, MANIFEST_FILENAME};
use crate::fingerprint_git::assert_local_generation_matches;
use crate::fingerprint_io::{
    assert_bundle_not_rejected, ensure_feedback_dir, resolve_bundle_dir, resolve_feedback_dir,
};
use crate::fingerprint_manifest::compute_bundle_id;
use crate::fingerprint_worktree::compute_review_content_id_plan_stage_for_work_item;
use crate::gate_policy::GatePolicy;
use crate::gate_policy_history::Gp;
use crate::git::{run_text, GitEnv};
use crate::git_state::read_json_at_commit_or_empty;
use crate::git_transitions_5b as b;
use crate::git_transitions_5c_claims::lifecycle_lock;
use crate::git_transitions_5d::{read_amendment_witness, withdraw_opened_witness};
use crate::git_transitions_5e_lifecycle::{
    clear_amendment_resolution, clear_amendment_witness, committed_view, seq_of, working_view,
};
use crate::git_transitions_5g2::{request_plan_amendment, request_plan_amendment_transaction_with};
use crate::git_transitions_5g3::{ingest_manual_review_verdict, IngestRequest, IngestSeams};
use crate::git_transitions_5h::plan_approval_takeover_evidence;
use crate::ids::SystemIds;
use crate::pure_state::adoption::assert_gate_policy_fields_unchanged_or_tightened;
use crate::pure_state::amendment::{amendment_request_projection_sha256, entry};
use crate::pure_state::apply_binding::{
    assert_apply_plan_review_feedback, assert_apply_review_feedback_binding,
};
use crate::pure_state::plan_review_binding::{
    record_local_plan_review, validate_local_plan_review_preconditions,
    validate_local_plan_review_preconditions_bound, LocalReview,
};
use crate::pure_state::policy_records::local_review_audit;
use crate::pure_state::review_audit::review_stage_gate_context;
use crate::pure_state::review_bundles::{
    plan_review_publication_status, read_review_feedback, ReviewIo, WorktreeContent,
};
use crate::pure_state::review_counts::review_round_counts_errors;
use crate::pyfmt::os::{path_text, py_is_file, py_join, py_parent, read_text, ReadTextFail};
use crate::pyfmt::{py_eq, py_repr_str};
use crate::state_io::{state_transaction, TxOptions};
use crate::state_reader::load_json;
use crate::step_cli::{refusal, refusal_with, Ctx, Done, Opt, StepDef, StepError};
use crate::step_txn::{commit_argv, pending_field_set, with_locks};
use crate::wferr::Error;

type S<T> = Result<T, StepError>;
type R<T> = Result<T, Error>;

const ITEM: &str = "--work-item";
const STAGE: &str = "--stage";
const VERDICT_FILE: &str = "--verdict-file";
const FEEDBACK_FILE: &str = "REVIEW_FEEDBACK.md";
/// `_REVIEW_ROUND_COUNTS_*`'s key.
const REVIEW_ROUND_COUNTS_KEY: &str = "review_round_counts";
/// The fields `request_plan_amendment` writes on the work item: the commit field set of the
/// pending-write recogniser (OQ2, row 6).
const AMENDMENT_FIELDS: [&str; 8] = [
    "amendment_base_commit",
    "amendment_history",
    "consumed_plan_review_content_ids",
    "last_transition",
    "phase",
    "plan_approval",
    "plan_review_binding",
    "state_revision",
];

fn s(text: &str) -> Value {
    Value::String(text.to_owned())
}

fn opt_s(text: Option<&str>) -> Value {
    text.map_or(Value::Null, s)
}

fn get(item: &Value, key: &str) -> Value {
    item.get(key).cloned().unwrap_or(Value::Null)
}

/// A frozen refusal that carries `.evidence` (the lifecycle refusals, the witness escapes): the
/// envelope's `evidence`, as the bodies report it.
pub(crate) fn with_evidence(e: Error) -> StepError {
    if let Some(Attr::Json(evidence)) = e.attr("evidence") {
        if evidence.is_object() {
            let code = match e.attr("code") {
                Some(Attr::Str(c)) => Some(c.clone()),
                _ => None,
            };
            return refusal_with(e.class_name(), e.message(), code, Some(evidence.clone()));
        }
    }
    StepError::Raised(e)
}

/// `<feedback_dir>/REVIEW_FEEDBACK.md`, repository-relative.
pub(crate) fn feedback_rel(ctx: &Ctx<'_>) -> S<String> {
    let dir = resolve_feedback_dir(&ctx.repo_root, &ctx.work_item_id)?;
    Ok(path_text(&py_join(&dir, Path::new(FEEDBACK_FILE))))
}

/// The text of an input file the step reads, relative to the repository root; absent is an
/// invalid request.
pub(crate) fn read_text_input(ctx: &Ctx<'_>, name: &str) -> S<String> {
    let given = ctx.opts.get(name).unwrap_or_default();
    let path = py_join(&ctx.repo_root, Path::new(given));
    if !py_is_file(&path) {
        return Err(StepError::Invalid(format!(
            "{name} {} names no file",
            py_repr_str(given)
        )));
    }
    read_file_text(&path)
}

fn read_file_text(path: &Path) -> S<String> {
    read_text(path).map_err(|f| {
        StepError::Raised(match f {
            ReadTextFail::Os(f) => Error::Workflow(f.exception(path)),
            ReadTextFail::Decode(e) => Error::builtin("UnicodeDecodeError", e.to_string()),
        })
    })
}

pub(crate) fn feedback_missing(ctx: &Ctx<'_>) -> S<StepError> {
    let path = feedback_rel(ctx)?;
    let mut evidence = Map::new();
    evidence.insert("feedback_path".into(), s(&path));
    Ok(refusal_with(
        "FeedbackMissing",
        format!(
            "{}: no review feedback at {path}; the reviewer's verdict must be placed there. \
             Nothing was written",
            ctx.work_item_id
        ),
        None,
        Some(Value::Object(evidence)),
    ))
}

/// OQ6: the round a local review of `stage` records, `review_round_counts` plus one (1 while the
/// counter is absent, malformed or not kept for the stage).
pub(crate) fn local_round(work_item: &Value, stage: &str) -> Value {
    let counts = get(work_item, REVIEW_ROUND_COUNTS_KEY);
    if !review_round_counts_errors(&counts).is_empty() {
        return Value::from(1);
    }
    match &counts[stage]["local"] {
        Value::Number(n) if !counts[stage].is_null() => {
            // Python's integers do not overflow: add one to the decimal digits.
            let mut digits: Vec<u8> = n.to_string().into_bytes();
            if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
                return Value::from(1);
            }
            let mut i = digits.len();
            loop {
                if i == 0 {
                    digits.insert(0, b'1');
                    break;
                }
                i -= 1;
                if digits[i] == b'9' {
                    digits[i] = b'0';
                } else {
                    digits[i] += 1;
                    break;
                }
            }
            let text = String::from_utf8(digits).unwrap_or_default();
            serde_json::from_str(&text).unwrap_or_else(|_| Value::from(1))
        }
        _ => Value::from(1),
    }
}

fn review_io<'a>(content: &'a WorktreeContent<'a>, ctx: &'a Ctx<'_>) -> ReviewIo<'a> {
    ReviewIo {
        content,
        temp: ctx.seams.temp,
    }
}

// --------------------------------------------------------------------------------- review

/// What review-plan steps 2, 3 and 5 answer.
struct Guarded {
    bundle_dir: String,
    bundle_id: String,
    review_content_id: String,
    advisory: Option<String>,
}

/// review-plan steps 2, 3 and 5: the version and phase guards, the recomputed bundle and content
/// ids, the generation match, the first REJECTED refusal, the bound check.
fn plan_review_guards(ctx: &Ctx<'_>) -> S<Guarded> {
    let (git, root, wi) = (ctx.seams.git, &ctx.repo_root, ctx.work_item_id.as_str());
    let item = ctx.work_item();
    validate_local_plan_review_preconditions(item)?;
    let bundle_dir = resolve_bundle_dir(root, wi, Some("plan"))?;
    let (bundle_id, _) = compute_bundle_id(&py_join(root, &bundle_dir), None)?;
    let (content_id, _) = compute_review_content_id_plan_stage_for_work_item(git, root, wi, None)?;
    let manifest = py_join(&py_join(root, &bundle_dir), Path::new(MANIFEST_FILENAME));
    assert_local_generation_matches(git, root, &path_text(&manifest), false)?;
    assert_bundle_not_rejected(root, wi)?;
    let content = WorktreeContent { git };
    let advisory =
        validate_local_plan_review_preconditions_bound(root, item, &review_io(&content, ctx))?;
    Ok(Guarded {
        bundle_dir: path_text(&bundle_dir),
        bundle_id,
        review_content_id: content_id,
        advisory,
    })
}

/// review-plan steps 1 to 5 and step 7's inputs, read-only.
fn review_context(ctx: &mut Ctx<'_>) -> S<Done> {
    if ctx.opts.get(STAGE) == Some("implementation") {
        return crate::step_a2d::review_context(ctx); // slice A2d
    }
    let guarded = plan_review_guards(ctx)?;
    let root = ctx.repo_root.clone();
    let gate = review_stage_gate_context(
        &GatePolicy::new(ctx.seams.git),
        &root,
        &ctx.state,
        &ctx.work_item_id,
        "plan",
    )?;
    let changes = py_join(
        &py_parent(Path::new(&guarded.bundle_dir)),
        Path::new(CHANGES_SINCE_REVIEW_FILE),
    );
    let changes = if py_is_file(&py_join(&root, &changes)) {
        s(&path_text(&changes))
    } else {
        Value::Null
    };
    let feedback = feedback_rel(ctx)?;
    let prior = py_is_file(&py_join(&root, Path::new(&feedback)));
    let item = ctx.work_item();
    Ok(Done {
        result: "context",
        fields: vec![
            ("stage", s("plan")),
            ("phase", get(item, "phase")),
            ("base_commit", get(item, "base_commit")),
            (
                "governing_workflow_version",
                get(item, "governing_workflow_version"),
            ),
            ("bundle_dir", s(&guarded.bundle_dir)),
            ("bundle_id", s(&guarded.bundle_id)),
            ("review_content_id", s(&guarded.review_content_id)),
            ("advisory", opt_s(guarded.advisory.as_deref())),
            ("requires_distinct", Value::Bool(gate.requires_distinct)),
            ("gate", gate.to_value()),
            ("round", local_round(item, "plan")),
            ("feedback_path", s(&feedback)),
            ("prior_feedback", Value::Bool(prior)),
            ("changes_since_review", changes),
        ],
        commit: None,
    })
}

/// review-plan steps 2 to 8: the guards again, the verdict's shape, the second REJECTED refusal,
/// the ownership guard, then one transaction recording the verdict whose `before_publish` stores
/// the verdict file (A2-INV default D7).
fn review_record_local(ctx: &mut Ctx<'_>) -> S<Done> {
    if ctx.opts.get(STAGE) == Some("implementation") {
        return crate::step_a2d::review_record_local(ctx); // slice A2d
    }
    let text = read_text_input(ctx, VERDICT_FILE)?;
    let guarded = plan_review_guards(ctx)?;
    let (git, temp) = (ctx.seams.git, ctx.seams.temp);
    let root = ctx.repo_root.clone();
    let wi = ctx.work_item_id.clone();
    let now = ctx.now.clone();
    assert_verdict_well_formed(&text)?;
    assert_bundle_not_rejected(&root, &wi)?;
    let existing = read_review_feedback(&root, &wi)?;
    assert_feedback_not_owned_by_other_work_item(existing.as_deref(), &wi, Some(&ctx.state))?;
    ensure_feedback_dir(&root, &wi)?;
    let path = feedback_rel(ctx)?;
    let verdict = parse_review_feedback_binding_fields(&text).status;
    let policy = GatePolicy::new(git);
    let mut audit_out = Value::Null;
    let mut round_out = Value::Null;
    let target = py_join(&root, Path::new(&path));
    let new_state = state_transaction(
        &root,
        |state: &mut Value| {
            let audit = if verdict.as_deref() == Some("APPROVE") {
                local_review_audit(&policy, &root, state, &wi, "plan", &text, &path)?
            } else {
                None
            };
            audit_out = audit.clone().unwrap_or(Value::Null);
            round_out = local_round(&state["work_items"][wi.as_str()], "plan");
            // `record_local_plan_review(verdict=None)`: its first check names `None`
            let Some(verdict_text) = verdict.as_deref() else {
                return Err(crate::errors::WorkflowError::new(
                    "UnknownPlanReviewVerdictError",
                    "unknown plan-review verdict: None",
                ));
            };
            let review = LocalReview {
                verdict: verdict_text,
                bundle_id: &s(&guarded.bundle_id),
                review_content_id: &guarded.review_content_id,
                round: &round_out,
                now: &now,
                audit: audit.as_ref(),
                verdict_text: Some(&text),
            };
            Ok(record_local_plan_review(state, &wi, &review)?.into_owned())
        },
        TxOptions {
            before_publish: Some(Box::new(|_new: &Value| {
                crate::claims_io::write_review_feedback_atomically(&target, &text, temp)
            })),
            ..TxOptions::default()
        },
        temp,
    )?;
    Ok(Done {
        result: "recorded",
        fields: vec![
            ("stage", s("plan")),
            ("verdict", opt_s(verdict.as_deref())),
            ("phase", get(&new_state["work_items"][wi.as_str()], "phase")),
            ("bundle_id", s(&guarded.bundle_id)),
            ("review_content_id", s(&guarded.review_content_id)),
            ("advisory", opt_s(guarded.advisory.as_deref())),
            ("round", round_out),
            ("audit", audit_out),
            ("feedback_path", s(&path)),
        ],
        commit: None,
    })
}

/// What one `ingest_manual_review_verdict` call answered, projected as the review steps report it.
pub(crate) struct Ingested {
    pub outcome: Value,
    pub fields: Vec<(&'static str, Value)>,
}

/// The one call of record-manual-plan-review and record-manual-implementation-review, shared by
/// both stages: `ingest_manual_review_verdict` with the pasted file's text (or `--verdict-file`'s),
/// the stage's `two_stage_only` and `run_ref` (`None`: the body's `session:local` and the resolved
/// paste path).
pub(crate) fn ingest_manual_call(
    ctx: &Ctx<'_>,
    stage: &'static str,
    two_stage_only: bool,
    run_ref: Option<&str>,
) -> S<Ingested> {
    let root = ctx.repo_root.clone();
    let wi = ctx.work_item_id.clone();
    let path = feedback_rel(ctx)?;
    let text = if ctx.opts.get(VERDICT_FILE).is_some() {
        read_text_input(ctx, VERDICT_FILE)?
    } else {
        match read_review_feedback(&root, &wi)? {
            Some(text) => text,
            None => return Err(feedback_missing(ctx)?),
        }
    };
    let run_ref = match run_ref {
        Some(r) if !r.is_empty() => r.to_owned(),
        _ => format!("{LOCAL_RUN_REF_PREFIX} {path}"),
    };
    let git = ctx.seams.git;
    let content = WorktreeContent { git };
    let io = review_io(&content, ctx);
    let policy = GatePolicy::new(git);
    let seams = IngestSeams {
        git,
        temp: ctx.seams.temp,
        ids: &SystemIds,
        io: &io,
        policy: &policy,
    };
    let request = IngestRequest {
        work_item_id: &wi,
        stage,
        verdict_text: &text,
        now: &ctx.now,
        two_stage_only,
        run_ref: Some(&run_ref),
    };
    let mut stderr = std::io::stderr();
    let outcome = ingest_manual_review_verdict(seams, &mut stderr, &root, request)?;
    let mut fields: Vec<(&'static str, Value)> = Vec::new();
    for key in [
        "stage",
        "verdict",
        "review_content_id",
        "round",
        "bundle_id",
        "advisory",
        "feedback_written",
    ] {
        fields.push((key, get(&outcome, key)));
    }
    fields.push(("feedback_path", s(&path)));
    fields.push(("run_ref", s(&run_ref)));
    Ok(Ingested { outcome, fields })
}

/// record-manual-plan-review's one call, with `--two-stage-only` and the body's `run_ref`.
fn review_ingest_manual(ctx: &mut Ctx<'_>) -> S<Done> {
    if ctx.opts.get(STAGE) == Some("implementation") {
        return crate::step_a2d::review_ingest_manual(ctx); // slice A2d
    }
    let two_stage_only = ctx.opts.get("--two-stage-only") == Some("true");
    let ingested = ingest_manual_call(ctx, "plan", two_stage_only, ctx.opts.get("--run-ref"))?;
    Ok(Done {
        result: "ingested",
        fields: ingested.fields,
        commit: None,
    })
}

/// apply-plan-review step 1, read-only: the feedback present, the acceptance rule first (two-stage
/// items), the binding when it answers `"bundle"` (always for a `"1"` item), then the first
/// REJECTED refusal.
fn review_apply_check(ctx: &mut Ctx<'_>) -> S<Done> {
    let root = ctx.repo_root.clone();
    let wi = ctx.work_item_id.clone();
    let Some(content) = read_review_feedback(&root, &wi)? else {
        return Err(feedback_missing(ctx)?);
    };
    let item = ctx.work_item().clone();
    let two_stage = matches!(&item.get("governing_workflow_version"),
        Some(Value::String(v)) if TWO_STAGE_PLAN_REVIEW_VERSIONS.contains(&v.as_str()));
    let mut status = Value::Null;
    let mut acceptance = "bundle";
    if two_stage {
        let git = ctx.seams.git;
        let reader = WorktreeContent { git };
        let found =
            plan_review_publication_status(&root, &ctx.state, &wi, &review_io(&reader, ctx))?;
        let shown: Map<String, Value> = found
            .fields
            .into_iter()
            .filter(|(k, _)| !k.starts_with('_'))
            .collect();
        let shown = Value::Object(shown);
        acceptance = assert_apply_plan_review_feedback(&item, &wi, &content, &shown["status"])?;
        status = shown;
    }
    let mut binding = Value::Null;
    if acceptance == "bundle" {
        binding = assert_apply_review_feedback_binding(&root, &item, &wi, &s("plan"), &content)
            .map_err(|e| match e.attr("binding") {
                Some(Attr::Str(kind)) => {
                    let bundle_id = match e.attr("bundle_id") {
                        Some(Attr::OptStr(Some(b))) | Some(Attr::Str(b)) => s(b),
                        _ => Value::Null,
                    };
                    let mut evidence = Map::new();
                    evidence.insert("binding".into(), s(kind));
                    evidence.insert("bundle_id".into(), bundle_id);
                    refusal_with(
                        e.class(),
                        e.message().to_owned(),
                        None,
                        Some(Value::Object(evidence)),
                    )
                }
                _ => StepError::Raised(Error::Workflow(e)),
            })?;
    }
    assert_bundle_not_rejected(&root, &wi)?;
    Ok(Done {
        result: "applicable",
        fields: vec![
            ("stage", s("plan")),
            ("acceptance", s(acceptance)),
            ("binding", binding),
            ("status", status),
            ("feedback_path", s(&feedback_rel(ctx)?)),
        ],
        commit: None,
    })
}

// ------------------------------------------------------------------------------ amendment

/// request-plan-amendment's user-only guard: the literal names the exact work item and the word
/// `amendment`, with `validate_user_confirmation`'s matching (the authority shape the body says it
/// shares with /approve-review), and the reason is not blank.
fn amendment_guard(ctx: &Ctx<'_>) -> S<String> {
    let wi = ctx.work_item_id.as_str();
    let text = ctx.opts.get("--confirmation").unwrap_or_default();
    let reason = ctx.opts.get("--reason").unwrap_or_default();
    let rejected = |message: String| Err(refusal("UserConfirmationRejectedError", message));
    if crate::pyfmt::py_strip(text).is_empty() {
        return rejected(format!(
            "user_confirmation is empty -- must name work_item_id {} and the word 'amendment' \
             explicitly",
            py_repr_str(wi)
        ));
    }
    if !text.contains(wi) {
        return rejected(format!(
            "user_confirmation does not name work_item_id {}: {}",
            py_repr_str(wi),
            py_repr_str(text)
        ));
    }
    if !text.contains("amendment") {
        return rejected(format!(
            "user_confirmation does not name 'amendment': {}",
            py_repr_str(text)
        ));
    }
    if crate::pyfmt::py_strip(reason).is_empty() {
        return Err(refusal(
            "AmendmentReasonRequired",
            format!(
                "{}: an amendment needs a non-empty reason, recorded verbatim in \
                 amendment_history. Nothing was written",
                py_repr_str(wi)
            ),
        ));
    }
    Ok(reason.to_owned())
}

/// OQ2, row 6 of A2-INV section 6: the working state holds this step's own amendment request,
/// published and not committed. Under the lifecycle lock: the working item differs from `HEAD`'s
/// only inside [`AMENDMENT_FIELDS`] (`amendment_history` and `phase` among the difference), the
/// witness is `OPEN` at the working history's length with that last entry's request digest, the
/// published revision stands above `HEAD`'s, and `request_plan_amendment` run on the state with
/// those fields back at `HEAD`'s values (the revision one below the published one), this reason
/// and the entry's `requested_at` as its clock reproduces the working item. Anything else
/// (including any error while checking) is not this step's write.
fn pending_own_request(ctx: &Ctx<'_>, reason: &str) -> Option<(Value, Vec<u8>)> {
    let (git, root, wi) = (ctx.seams.git, &ctx.repo_root, ctx.work_item_id.as_str());
    let check = || -> R<Option<(Value, Vec<u8>)>> {
        let state_path = py_join(root, Path::new(DEFAULT_STATE_PATH));
        let verified = std::fs::read(&state_path).ok();
        let state = load_json(&state_path)?.unwrap_or(Value::Null);
        let Some(verified) =
            verified.filter(|b| std::fs::read(&state_path).ok().as_ref() == Some(b))
        else {
            return Ok(None);
        };
        let item = &state["work_items"][wi];
        let head_state = read_json_at_commit_or_empty(git, root, "HEAD", DEFAULT_STATE_PATH)?;
        let head_item = head_state.get("work_items").and_then(|items| items.get(wi));
        if !pending_field_set(
            head_item,
            item,
            &AMENDMENT_FIELDS,
            &["amendment_history", "phase"],
        ) {
            return Ok(None);
        }
        let Some(Value::Object(head)) = head_item else {
            return Ok(None);
        };
        let Some(history) = item["amendment_history"].as_array() else {
            return Ok(None);
        };
        let Some(last) = history.last() else {
            return Ok(None);
        };
        let Some(requested_at) = last["requested_at"].as_str() else {
            return Ok(None);
        };
        let Some(witness) = read_amendment_witness(git, root, wi)? else {
            return Ok(None);
        };
        // This worktree is the witness's requester ("held by this worktree"): its root, git dir
        // and branch are the ones the witness names.
        let here = b::here_identity(git, root)?;
        if witness["requester_worktree_root"] != here["root"]
            || witness["requester_worktree_git_dir"] != here["git_dir"]
            || witness["requester_branch"] != here["branch"]
        {
            return Ok(None);
        }
        let projection = amendment_request_projection_sha256(last)?;
        if witness["status"] != s("OPEN")
            || witness["amendment_seq"].as_u64() != Some(history.len() as u64)
            || witness["request_projection_sha256"] != s(&projection)
        {
            return Ok(None);
        }
        let head_revision = head
            .get("state_revision")
            .and_then(Value::as_i64)
            .unwrap_or(1);
        let Some(revision) = item["state_revision"]
            .as_i64()
            .filter(|r| *r > head_revision)
        else {
            return Ok(None);
        };
        let mut reset = state.clone();
        let Some(Value::Object(work)) = reset
            .get_mut("work_items")
            .and_then(|items| items.get_mut(wi))
        else {
            return Ok(None);
        };
        for field in AMENDMENT_FIELDS {
            match head.get(field) {
                Some(v) => work.insert(field.to_owned(), v.clone()),
                None => work.remove(field),
            };
        }
        work.insert("state_revision".to_owned(), Value::from(revision - 1));
        let rebuilt = request_plan_amendment(git, &reset, wi, &s(reason), root, requested_at)?;
        Ok(py_eq(&rebuilt["work_items"][wi], item).then(|| (item.clone(), verified)))
    };
    lifecycle_lock(git, root, wi, check).ok().flatten()
}

/// The witness of a request whose commit was refused and whose state write was restored goes back
/// too, under the lifecycle lock: only while neither `HEAD` nor the working state holds an entry
/// at its sequence number.
fn withdraw_request_witness(ctx: &Ctx<'_>, opened: &[u8], before: Option<&[u8]>) -> R<()> {
    let (git, root, wi) = (ctx.seams.git, &ctx.repo_root, ctx.work_item_id.as_str());
    lifecycle_lock(git, root, wi, || {
        let Some(witness) = read_amendment_witness(git, root, wi)? else {
            return Ok(());
        };
        let seq = seq_of(&witness["amendment_seq"])?;
        let head = committed_view(git, root, "HEAD", wi)?;
        let working = working_view(&path_text(root), wi)?;
        if entry(head.as_ref(), seq).is_some() || entry(working.as_ref(), seq).is_some() {
            return Ok(());
        }
        withdraw_opened_witness(git, ctx.seams.temp, root, wi, opened, before)
    })
}

/// request-plan-amendment steps 0 to 3: the guard, the open-journal stop, the one entry point
/// (the lifecycle lock (9), then the state transaction publishing the witness first), the state
/// file staged whole and committed alone, then the gate-policy content check.
fn amendment_request(ctx: &mut Ctx<'_>) -> S<Done> {
    let reason = amendment_guard(ctx)?;
    let seams = ctx.seams;
    let root = ctx.repo_root.clone();
    let wi = ctx.work_item_id.clone();
    let now = ctx.now.clone();
    let attribution = ctx.opts.all("--attribution");
    let evidence = plan_approval_takeover_evidence(
        seams.git,
        &root,
        Path::new(crate::constants::PLAN_APPROVAL_JOURNAL_PATH),
        Path::new(crate::constants::PLAN_APPROVAL_GUARD_PATH),
    )?;
    if !evidence["journal"].is_null() {
        let owner = get(&evidence["journal"], "work_item_id");
        return Err(refusal(
            "PlanApprovalInProgressError",
            format!(
                "an open plan-approval journal names {} -- an amendment never races an \
                 in-flight approval commit; resume or take it over through /approve-review plan \
                 {} first. Nothing was written",
                crate::pyfmt::py_repr_value(&owner),
                crate::pyfmt::py_str_value(&owner)
            ),
        ));
    }
    let pending = pending_own_request(ctx, &reason);
    let witness_before = b::read_amendment_witness_bytes(seams.git, &root, &wi);
    let mut opened = None;
    let done = with_locks(seams.git, seams.temp, &root, None, |txn| {
        let recovered = pending.is_some();
        let mut adopted = None;
        let item = match pending.clone() {
            Some((item, verified)) => {
                // The commit is of the bytes that were verified: still the file's, and then the
                // staged blob.
                adopted = txn.adopt_for_commit(&verified).map_err(StepError::Raised)?;
                if adopted.is_none() {
                    return Err(refusal(
                        "PendingRequestChanged",
                        format!(
                            "{wi}: the working state changed after the pending amendment request \
                             was verified; nothing was committed"
                        ),
                    ));
                }
                item
            }
            None => {
                let new_state = request_plan_amendment_transaction_with(
                    seams.git,
                    seams.temp,
                    &root,
                    &wi,
                    &s(&reason),
                    &now,
                    |mutate| {
                        let state = txn.publish_for_commit(|state| mutate(state))?;
                        opened = b::read_amendment_witness_bytes(seams.git, &root, &wi)
                            .ok()
                            .flatten();
                        Ok(state)
                    },
                )
                .map_err(with_evidence)?;
                new_state["work_items"][wi.as_str()].clone()
            }
        };
        run_text(
            seams.git,
            &["git", "add", "--", DEFAULT_STATE_PATH],
            &root,
            GitEnv::Inherit,
        )?;
        if let Some(blob) = &adopted {
            if !txn.staged_blob_is(blob).map_err(StepError::Raised)? {
                txn.unstage();
                return Err(refusal(
                    "PendingRequestChanged",
                    format!(
                        "{wi}: the staged state is not the pending amendment request that was \
                         verified; nothing was committed"
                    ),
                ));
            }
        }
        let commit = txn.commit(&commit_argv(
            &format!("chore(workflow): amendment request {wi}"),
            &attribution,
            &[format!("Workflow-Work-Item: {wi}")],
        ))?;
        assert_gate_policy_fields_unchanged_or_tightened(
            Gp::new(seams.git, seams.cache),
            &root,
            &s(&commit),
        )?;
        let history = item["amendment_history"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let entry = history.last().cloned().unwrap_or(Value::Null);
        Ok(Done {
            result: "requested",
            fields: vec![
                ("phase", get(&item, "phase")),
                ("amendment_id", get(&entry, "amendment_id")),
                ("amendment_seq", Value::from(history.len())),
                ("amendment_base_commit", get(&item, "amendment_base_commit")),
                (
                    "pre_amendment_approval_commit",
                    get(&entry, "pre_amendment_approval_commit"),
                ),
                ("recovered", Value::Bool(recovered)),
            ],
            commit: Some(commit),
        })
    });
    if let (Err(_), Some(opened), Ok(before)) = (&done, &opened, &witness_before) {
        // Best effort, as the restore of the state file: the step's own refusal stands.
        let _ = withdraw_request_witness(ctx, opened, before.as_deref());
    }
    done
}

fn amendment_clear_witness(ctx: &mut Ctx<'_>) -> S<Done> {
    let auth = s(ctx.opts.get("--authorization").unwrap_or_default());
    let witness = clear_amendment_witness(
        ctx.seams.git,
        ctx.seams.temp,
        &ctx.repo_root,
        &ctx.work_item_id,
        &auth,
    )
    .map_err(with_evidence)?;
    Ok(Done {
        result: "cleared",
        fields: vec![("witness", witness)],
        commit: None,
    })
}

fn amendment_clear_resolution(ctx: &mut Ctx<'_>) -> S<Done> {
    let auth = s(ctx.opts.get("--authorization").unwrap_or_default());
    let witness = clear_amendment_resolution(
        ctx.seams.git,
        ctx.seams.temp,
        &ctx.repo_root,
        &ctx.work_item_id,
        &auth,
    )
    .map_err(with_evidence)?;
    Ok(Done {
        result: "cleared",
        fields: vec![("witness", witness)],
        commit: None,
    })
}

/// The stages a review step admits; slice A2d adds `implementation` to the first three.
const PLAN: &[&str] = &["plan"];
/// The stages `review context`, `record-local` and `ingest-manual` admit (slice A2d added the
/// implementation stage, `step_a2d`).
const REVIEW_STAGES: &[&str] = &["plan", "implementation"];

/// Slice A2b-ii's steps.
pub static STEPS: [StepDef; 7] = [
    StepDef {
        noun: "review",
        verb: "context",
        options: &[Opt::any(ITEM), Opt::required(STAGE, REVIEW_STAGES)],
        item: true,
        run: review_context,
    },
    StepDef {
        noun: "review",
        verb: "record-local",
        options: &[
            Opt::any(ITEM),
            Opt::required(STAGE, REVIEW_STAGES),
            Opt::required_any(VERDICT_FILE),
            Opt::repeated_for_stage("--attribution", "implementation"),
        ],
        item: true,
        run: review_record_local,
    },
    StepDef {
        noun: "review",
        verb: "ingest-manual",
        options: &[
            Opt::any(ITEM),
            Opt::required(STAGE, REVIEW_STAGES),
            Opt::any(VERDICT_FILE),
            Opt::choice("--two-stage-only", &["true", "false"]),
            Opt::any("--run-ref"),
            Opt::repeated_for_stage("--attribution", "implementation"),
        ],
        item: true,
        run: review_ingest_manual,
    },
    StepDef {
        noun: "review",
        verb: "apply-check",
        options: &[Opt::any(ITEM), Opt::required(STAGE, PLAN)],
        item: true,
        run: review_apply_check,
    },
    StepDef {
        noun: "amendment",
        verb: "request",
        options: &[
            Opt::required_any(ITEM),
            Opt::required_any("--confirmation"),
            Opt::required_any("--reason"),
            Opt::repeated("--attribution"),
        ],
        item: true,
        run: amendment_request,
    },
    StepDef {
        noun: "amendment",
        verb: "clear-witness",
        options: &[
            Opt::required_any(ITEM),
            Opt::required_any("--authorization"),
        ],
        item: true,
        run: amendment_clear_witness,
    },
    StepDef {
        noun: "amendment",
        verb: "clear-resolution",
        options: &[
            Opt::required_any(ITEM),
            Opt::required_any("--authorization"),
        ],
        item: true,
        run: amendment_clear_resolution,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_steps_are_named_once_across_slices() {
        let mut names: Vec<String> = crate::step_cli::steps().iter().map(|s| s.name()).collect();
        let total = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), total);
        assert!(STEPS.iter().all(|s| crate::step_cli::is_step_noun(s.noun)));
    }

    #[test]
    fn the_local_round_is_the_counter_plus_one_else_one() {
        let counts =
            |plan: Value| json!({"review_round_counts": {"plan": plan, "implementation": null}});
        assert_eq!(
            local_round(&counts(json!({"local": 2, "external": 1})), "plan"),
            json!(3)
        );
        assert_eq!(local_round(&counts(Value::Null), "plan"), json!(1));
        assert_eq!(
            local_round(&counts(json!({"local": -1, "external": 0})), "plan"),
            json!(1)
        );
        assert_eq!(local_round(&json!({}), "plan"), json!(1));
        // Python's integers do not overflow: the count plus one at and beyond i64::MAX
        let big = |n: &str| {
            let v: Value = serde_json::from_str(&format!(
                r#"{{"review_round_counts": {{"plan": {{"local": {n}, "external": 0}}, "implementation": null}}}}"#
            ))
            .unwrap();
            local_round(&v, "plan").to_string()
        };
        assert_eq!(big("9223372036854775807"), "9223372036854775808");
        assert_eq!(big("99999999999999999999999"), "100000000000000000000000");
    }
}
