//! Slice A2d's step subcommands (`docs/protocol/a2d.md`): implementation review and technical
//! approval. `bundle verify --stage implementation`, `review write-advisory`, `review apply-begin
//! --stage implementation` and `review pin-block` are this slice's own; the implementation stage of
//! slice A2b-ii's `review context`, `review record-local` and `review ingest-manual`, and of slice
//! A2b2's `gate approve`, dispatch here. Each runs the ported frozen functions in the order its
//! command body calls them (`review-implementation.md`, `record-manual-implementation-review.md`,
//! `apply-implementation-review.md`'s entry write and step 1, `approve-review.md`'s implementation
//! half), as the Python reference step `rust/parity/tools/steps/steps_a2d.py` does.
//!
//! The committing steps run in [`with_locks`]: the state lock is held for each write only. Owner
//! decision OQ2 (A2-INV section 6): `gate approve --stage implementation` restores its approval when
//! its commit fails (row 8) and commits its own published, uncommitted approval as it was verified
//! (row 8); the apply-implementation-review BLOCK pin likewise (row 27), written only inside `review
//! apply-begin`. A recovered write is committed as verified: the state file's bytes are checked when
//! the restore is armed, and the index must hold the verified blob before the commit. The
//! approve-review pin stays uncommitted, as frozen; a REVISE write and the entry into
//! `APPLYING_REVIEW_FEEDBACK` are committed by `commit_pending_applying_review_feedback_entry`, as
//! frozen (rows 25 and 26).

use std::path::Path;

use serde_json::{Map, Value};

use crate::claims_io::write_review_feedback_atomically;
use crate::constants::{DEFAULT_STATE_PATH, TECHNICAL_APPROVAL_COMMIT_FIELDS, TERMINAL_PHASES};
use crate::errors::{is_workflow_class, Attr};
use crate::feedback::{
    assert_feedback_matches_bundle_value, assert_feedback_not_owned_by_other_work_item,
    assert_verdict_well_formed, parse_review_feedback_binding_fields,
};
use crate::fingerprint::{artifacts_path_for_work_item, validate_work_item_type};
use crate::fingerprint_constants::{CHANGES_SINCE_REVIEW_FILE, MANIFEST_FILENAME};
use crate::fingerprint_git::{
    assert_local_generation_matches, compute_review_content_id_implementation_stage_at_commit,
    load_implementation_stage_classification,
};
use crate::fingerprint_io::{assert_bundle_not_rejected, ensure_feedback_dir, resolve_bundle_dir};
use crate::fingerprint_manifest::compute_bundle_id;
use crate::gate_policy::GatePolicy;
use crate::git::{run_text, GitEnv, GitRunner};
use crate::git_state::read_json_at_commit_or_empty;
use crate::git_state::{scoped_stage_blob, Scope};
use crate::git_transitions as t;
use crate::git_transitions_5b::validate_technical_approval_commit;
use crate::git_transitions_5c::commit_pending_applying_review_feedback_entry;
use crate::git_transitions_5e_claims::Stash;
use crate::git_transitions_5f_policy::technical_approval_gate_status;
use crate::pure_state::apply_binding::assert_apply_review_feedback_binding;
use crate::pure_state::approval::verify_post_approval_manifest_match;
use crate::pure_state::approval_basis::{
    apply_technical_approval, record_technical_review_block_pin, resolve_approval_basis,
    ApprovalBasisInputs,
};
use crate::pure_state::impl_review_recording::{
    enter_applying_review_feedback, record_local_implementation_review,
    validate_local_implementation_review_preconditions, LocalReview,
};
use crate::pure_state::legacy_items::{build_approval_record, ApprovalArgs};
use crate::pure_state::policy_records::local_review_audit;
use crate::pure_state::review_audit::review_stage_gate_context;
use crate::pure_state::review_bundles::{
    read_review_feedback, verify_implementation_review_bundle, ReviewIo, WorktreeContent,
};
use crate::pyfmt::ops::py_subscript;
use crate::pyfmt::os::{path_text, py_is_file, py_join, py_parent};
use crate::pyfmt::{py_eq, py_repr_str, py_repr_value, py_str_value, py_truthy};
use crate::state_io::{state_transaction, TxOptions};
use crate::state_reader::load_json;
use crate::step_a2a::{
    check_governing_version, feedback_fields, implementation_content_id, unreachable_refusal,
};
use crate::step_a2bii::{
    feedback_missing, feedback_rel, ingest_manual_call, local_round, read_text_input,
};
use crate::step_cli::{refusal, refusal_with, Ctx, Done, Opt, StepDef, StepError};
use crate::step_txn::{commit_argv, pending_field_set, reset_pending_write, with_locks, Txn};
use crate::wferr::Error;

type S<T> = Result<T, StepError>;
type R<T> = Result<T, Error>;

const ITEM: &str = "--work-item";
const STAGE: &str = "--stage";
const ATTR: &str = "--attribution";
const VERDICT_FILE: &str = "--verdict-file";
const COMMAND: &str = "--command";
const IMPLEMENTATION: &[&str] = &["implementation"];
/// The one phase the advisory branch runs at (review-implementation step 2).
const ADVISORY_PHASE: &str = "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW";
/// The body whose BLOCK pin `review pin-block` records on its own (approve-review step 1);
/// apply-implementation-review's pin is `review apply-begin`'s.
const PIN_COMMANDS: &[&str] = &["approve-review"];
/// The fields `record_technical_review_block_pin` sets on the work item: the commit field set of
/// the pending-pin recogniser (OQ2, row 27).
const PIN_WRITE_FIELDS: [&str; 3] = [
    "last_transition",
    "state_revision",
    "technical_review_block_pins",
];
/// The fields `apply_technical_approval` sets on the work item.
const APPROVAL_WRITE_FIELDS: [&str; 4] = [
    "technical_approval",
    "phase",
    "state_revision",
    "last_transition",
];

fn s(text: &str) -> Value {
    Value::String(text.to_owned())
}

fn get(item: &Value, key: &str) -> Value {
    item.get(key).cloned().unwrap_or(Value::Null)
}

fn state_path(root: &Path) -> std::path::PathBuf {
    py_join(root, Path::new(DEFAULT_STATE_PATH))
}

/// review-implementation step 0: the "2.2" authoritative branch, else the advisory one.
fn authoritative(item: &Value) -> bool {
    item.get("governing_workflow_version") == Some(&s("2.2"))
        && item.get("phase") == Some(&s("AWAITING_LOCAL_IMPLEMENTATION_REVIEW"))
}

/// review-implementation step 2: the advisory branch runs only at
/// AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW, for every governing version.
fn advisory_phase_guard(ctx: &Ctx<'_>) -> S<()> {
    let phase = get(ctx.work_item(), "phase");
    if phase != s(ADVISORY_PHASE) {
        return Err(refusal(
            "WrongPhaseForAdvisoryReview",
            format!(
                "{}: phase is {}, not {} -- the advisory /review-implementation runs only there. \
                 Nothing was written",
                ctx.work_item_id,
                py_repr_value(&phase),
                py_repr_str(ADVISORY_PHASE)
            ),
        ));
    }
    Ok(())
}

/// apply-implementation-review step 0: a terminal item is refused, naming it.
fn terminal_guard(ctx: &Ctx<'_>) -> S<()> {
    let phase = get(ctx.work_item(), "phase");
    if matches!(&phase, Value::String(p) if TERMINAL_PHASES.contains(&p.as_str())) {
        return Err(refusal(
            "TerminalWorkItem",
            format!(
                "{} is at terminal phase {}; /apply-implementation-review never applies feedback \
                 to a completed work item. Nothing was written",
                py_repr_str(&ctx.work_item_id),
                py_repr_value(&phase)
            ),
        ));
    }
    Ok(())
}

/// What the implementation bundle check answers.
struct Verified {
    bundle_dir: String,
    bundle_id: String,
    review_content_id: String,
}

/// review-implementation step 4 (A3): the bundle verifier, the generation match over its manifest,
/// then the first REJECTED-bundle refusal.
fn verified_bundle(ctx: &Ctx<'_>) -> S<Verified> {
    let (git, root, wi) = (ctx.seams.git, &ctx.repo_root, ctx.work_item_id.as_str());
    let content = WorktreeContent { git };
    let io = ReviewIo {
        content: &content,
        temp: ctx.seams.temp,
    };
    let verified = verify_implementation_review_bundle(root, wi, None, &io)?;
    let bundle_dir = resolve_bundle_dir(root, wi, None)?;
    let manifest = py_join(&py_join(root, &bundle_dir), Path::new(MANIFEST_FILENAME));
    assert_local_generation_matches(git, root, &path_text(&manifest), false)?;
    assert_bundle_not_rejected(root, wi)?;
    Ok(Verified {
        bundle_dir: path_text(&bundle_dir),
        bundle_id: py_str_value(&verified["bundle_id"]),
        review_content_id: py_str_value(&verified["review_content_id"]),
    })
}

/// A binding refusal raised inside its `try` carries `binding` and `bundle_id`: the evidence. Only a
/// Workflow class is named (with its string `code`); a builtin raised there (a `KeyError` for an
/// absent `base_commit`) stays a raised error, as the central classifier makes it.
fn binding_refusal(e: crate::errors::WorkflowError) -> StepError {
    match e.attr("binding") {
        Some(Attr::Str(kind)) if is_workflow_class(e.class()) => {
            let bundle_id = match e.attr("bundle_id") {
                Some(Attr::OptStr(Some(b))) | Some(Attr::Str(b)) => s(b),
                _ => Value::Null,
            };
            let code = match e.attr("code") {
                Some(Attr::Str(c)) => Some(c.clone()),
                _ => None,
            };
            let mut evidence = Map::new();
            evidence.insert("binding".into(), s(kind));
            evidence.insert("bundle_id".into(), bundle_id);
            refusal_with(
                e.class(),
                e.message().to_owned(),
                code,
                Some(Value::Object(evidence)),
            )
        }
        _ => StepError::Raised(Error::Workflow(e)),
    }
}

// ------------------------------------------------------------------------------- bundle

/// review-implementation step 4 and A3, record-manual-implementation-review's bundle check:
/// read-only.
fn bundle_verify(ctx: &mut Ctx<'_>) -> S<Done> {
    let verified = verified_bundle(ctx)?;
    Ok(Done {
        result: "verified",
        fields: vec![
            ("stage", s("implementation")),
            ("bundle_dir", s(&verified.bundle_dir)),
            ("bundle_id", s(&verified.bundle_id)),
            ("review_content_id", s(&verified.review_content_id)),
            ("base_commit", get(ctx.work_item(), "base_commit")),
        ],
        commit: None,
    })
}

// ------------------------------------------------------------------------------- review

/// `review context --stage implementation`: review-implementation steps 0 to 4 (advisory) or A1 to
/// A3 (authoritative), read-only.
pub(crate) fn review_context(ctx: &mut Ctx<'_>) -> S<Done> {
    let item = ctx.work_item().clone();
    let mode = if authoritative(&item) {
        validate_local_implementation_review_preconditions(&item)?;
        "authoritative"
    } else {
        advisory_phase_guard(ctx)?;
        "advisory"
    };
    let verified = verified_bundle(ctx)?;
    let root = ctx.repo_root.clone();
    let gate = review_stage_gate_context(
        &GatePolicy::new(ctx.seams.git),
        &root,
        &ctx.state,
        &ctx.work_item_id,
        "implementation",
    )?;
    let changes = py_join(
        &py_parent(Path::new(&verified.bundle_dir)),
        Path::new(CHANGES_SINCE_REVIEW_FILE),
    );
    let changes = if py_is_file(&py_join(&root, &changes)) {
        s(&path_text(&changes))
    } else {
        Value::Null
    };
    let feedback = feedback_rel(ctx)?;
    let prior = py_is_file(&py_join(&root, Path::new(&feedback)));
    let round = if mode == "authoritative" {
        local_round(&item, "implementation")
    } else {
        Value::Null
    };
    Ok(Done {
        result: "context",
        fields: vec![
            ("stage", s("implementation")),
            ("mode", s(mode)),
            ("phase", get(&item, "phase")),
            ("base_commit", get(&item, "base_commit")),
            (
                "governing_workflow_version",
                get(&item, "governing_workflow_version"),
            ),
            ("plan_path", get(&item, "plan_path")),
            ("bundle_dir", s(&verified.bundle_dir)),
            ("bundle_id", s(&verified.bundle_id)),
            ("review_content_id", s(&verified.review_content_id)),
            ("requires_distinct", Value::Bool(gate.requires_distinct)),
            ("gate", gate.to_value()),
            ("round", round),
            ("feedback_path", s(&feedback)),
            ("prior_feedback", Value::Bool(prior)),
            ("changes_since_review", changes),
        ],
        commit: None,
    })
}

/// review-implementation steps 1, 2, 4 and 7 (the advisory branch): the phase guard, the bundle
/// check, the second REJECTED refusal, the ownership guard, the self-check of the composed text,
/// then the write of `REVIEW_FEEDBACK.md` as the body writes it (A2-INV default D6).
fn review_write_advisory(ctx: &mut Ctx<'_>) -> S<Done> {
    advisory_phase_guard(ctx)?;
    let verified = verified_bundle(ctx)?;
    let text = read_text_input(ctx, VERDICT_FILE)?;
    let root = ctx.repo_root.clone();
    let wi = ctx.work_item_id.clone();
    assert_bundle_not_rejected(&root, &wi)?;
    let existing = read_review_feedback(&root, &wi)?;
    assert_feedback_not_owned_by_other_work_item(existing.as_deref(), &wi, Some(&ctx.state))?;
    let fields = parse_review_feedback_binding_fields(&text);
    let base_commit = py_subscript(ctx.work_item(), "base_commit")?.clone();
    assert_feedback_matches_bundle_value(
        &fields.to_value(),
        &verified.bundle_id,
        &base_commit,
        &wi,
    )?;
    ensure_feedback_dir(&root, &wi)?;
    let path = feedback_rel(ctx)?;
    write_review_feedback_atomically(&py_join(&root, Path::new(&path)), &text, ctx.seams.temp)?;
    Ok(Done {
        result: "written",
        fields: vec![
            ("verdict", fields.status.as_deref().map_or(Value::Null, s)),
            ("bundle_id", s(&verified.bundle_id)),
            ("review_content_id", s(&verified.review_content_id)),
            ("feedback_path", s(&path)),
        ],
        commit: None,
    })
}

/// `review record-local --stage implementation`: review-implementation A1 to A6 ("2.2"): the
/// guards, the verdict's shape, the second REJECTED refusal, the ownership guard, one transaction
/// recording the verdict whose `before_publish` stores the verdict file (A2-INV default D7), then a
/// REVISE's commit alone (`commit_pending_applying_review_feedback_entry`).
pub(crate) fn review_record_local(ctx: &mut Ctx<'_>) -> S<Done> {
    validate_local_implementation_review_preconditions(ctx.work_item())?;
    let verified = verified_bundle(ctx)?;
    let text = read_text_input(ctx, VERDICT_FILE)?;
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
    let verdict_v = verdict.as_deref().map_or(Value::Null, s);
    let policy = GatePolicy::new(git);
    let mut audit_out = Value::Null;
    let mut round_out = Value::Null;
    let target = py_join(&root, Path::new(&path));
    let bundle_id = s(&verified.bundle_id);
    let stash = Stash::default();
    let new_state = state_transaction(
        &root,
        |state: &mut Value| {
            let audit = if verdict.as_deref() == Some("APPROVE") {
                local_review_audit(&policy, &root, state, &wi, "implementation", &text, &path)?
            } else {
                None
            };
            audit_out = audit.clone().unwrap_or(Value::Null);
            round_out = local_round(&state["work_items"][wi.as_str()], "implementation");
            let review = LocalReview {
                verdict: &verdict_v,
                bundle_id: &bundle_id,
                review_content_id: &verified.review_content_id,
                round: &round_out,
                now: &now,
                audit: audit.as_ref(),
                verdict_text: Some(&text),
            };
            record_local_implementation_review(state, &wi, &review)
                .map(std::borrow::Cow::into_owned)
                .map_err(|e| stash.lower(e))
        },
        TxOptions {
            before_publish: Some(Box::new(|_new: &Value| {
                write_review_feedback_atomically(&target, &text, temp)
            })),
            ..TxOptions::default()
        },
        temp,
    )
    .map_err(|w| stash.raise(w))?;
    let commit = if verdict.as_deref() == Some("REVISE") {
        commit_pending_applying_review_feedback_entry(git, &root, &wi, &ctx.opts.all(ATTR))?
    } else {
        None
    };
    Ok(Done {
        result: "recorded",
        fields: vec![
            ("stage", s("implementation")),
            ("verdict", verdict_v.clone()),
            ("phase", get(&new_state["work_items"][wi.as_str()], "phase")),
            ("bundle_id", bundle_id.clone()),
            ("review_content_id", s(&verified.review_content_id)),
            ("round", round_out),
            ("audit", audit_out),
            ("feedback_path", s(&path)),
        ],
        commit,
    })
}

/// `review ingest-manual --stage implementation`: record-manual-implementation-review's one call,
/// `ingest_manual_review_verdict(stage="implementation", two_stage_only=True, run_ref=<session:local
/// and the resolved paste path>)`, then a REVISE's commit alone. The body passes both values, so
/// neither is the caller's to change: `--two-stage-only false` and `--run-ref` (the orchestration
/// protocol's reporter reference) are refused as invalid requests.
pub(crate) fn review_ingest_manual(ctx: &mut Ctx<'_>) -> S<Done> {
    if ctx.opts.get("--two-stage-only") == Some("false") {
        return Err(StepError::Invalid(
            "--two-stage-only 'false' is not admitted by review ingest-manual at the implementation \
             stage"
                .to_owned(),
        ));
    }
    if ctx.opts.get("--run-ref").is_some() {
        return Err(StepError::Invalid(
            "--run-ref is not admitted by review ingest-manual at the implementation stage"
                .to_owned(),
        ));
    }
    let ingested = ingest_manual_call(ctx, "implementation", true, None)?;
    let (root, wi) = (ctx.repo_root.clone(), ctx.work_item_id.clone());
    let commit = if ingested.outcome.get("verdict") == Some(&s("REVISE")) {
        commit_pending_applying_review_feedback_entry(
            ctx.seams.git,
            &root,
            &wi,
            &ctx.opts.all(ATTR),
        )?
    } else {
        None
    };
    Ok(Done {
        result: "ingested",
        fields: ingested.fields,
        commit,
    })
}

// ------------------------------------------------------------------------------- the pin

/// What the BLOCK pin did.
struct Pinned {
    recorded: bool,
    commit: Option<String>,
    recovered: bool,
}

/// The working state file as it stands: its bytes and what they parse to, read twice so the bytes
/// are the ones the parse saw (OQ2: a recovered write is committed on the strength of exactly
/// this).
struct Working {
    bytes: Vec<u8>,
    state: Value,
}

fn read_working(root: &Path) -> R<Option<Working>> {
    let path = state_path(root);
    let Ok(bytes) = std::fs::read(&path) else {
        return Ok(None);
    };
    let state = load_json(&path)?.unwrap_or(Value::Null);
    if std::fs::read(&path).ok().as_ref() != Some(&bytes) {
        return Ok(None);
    }
    Ok(Some(Working { bytes, state }))
}

/// Whether the index holds nothing but (at most) the state file: a recovered commit takes the whole
/// index, so it is verified only when that is the state file alone. Any doubt is "no".
fn only_state_staged(git: &dyn GitRunner, root: &Path) -> bool {
    run_text(
        git,
        &["git", "diff", "--cached", "--name-only"],
        root,
        GitEnv::Inherit,
    )
    .map(|out| out.lines().all(|l| l == DEFAULT_STATE_PATH))
    .unwrap_or(false)
}

/// OQ2, a recovered write: arm the restore on the state file as verified (still exactly `verified`,
/// else refused), run `stage`, and check the index now holds `accepted` (one blob) for it. A staged
/// blob that is not the verified one is unstaged and refused: the commit is of what was verified.
fn stage_verified(
    txn: &mut Txn<'_>,
    wi: &str,
    verified: &[u8],
    accepted: impl FnOnce(&str) -> R<String>,
    stage: impl FnOnce() -> R<()>,
) -> S<()> {
    let Some(blob) = txn.adopt_for_commit(verified)? else {
        return Err(refusal(
            "PendingWriteChanged",
            format!(
                "{wi}: the working state changed after the pending write was verified; nothing \
                 was committed"
            ),
        ));
    };
    let expected = accepted(&blob)?;
    stage()?;
    if !txn.staged_blob_is(&expected)? {
        txn.unstage();
        return Err(refusal(
            "PendingWriteChanged",
            format!(
                "{wi}: the staged state is not the pending write that was verified; nothing was \
                 committed"
            ),
        ));
    }
    Ok(())
}

/// OQ2, row 27 of A2-INV section 6: the working state holds this pin, published by an earlier run
/// whose commit was never made. The working item differs from `HEAD`'s only inside the fields the
/// pin writes (the pin list among them); Rust rebuilds the write like Python does: the state with
/// those fields back at `HEAD`'s values (the revision one step below the published one, which
/// stands above `HEAD`'s) through `record_technical_review_block_pin` with this call's bundle and
/// content ids and the working list's last pin's `recorded_at` as the clock, and the working item
/// must equal the result. Anything else is not this step's write.
fn pending_own_pin(
    state: &Value,
    head_item: Option<&Value>,
    work_item_id: &str,
    bundle_id: &str,
    content_id: &str,
) -> bool {
    let item = &state["work_items"][work_item_id];
    if !pending_field_set(
        head_item,
        item,
        &PIN_WRITE_FIELDS,
        &["technical_review_block_pins"],
    ) {
        return false;
    }
    let Some(Value::Object(head)) = head_item else {
        return false;
    };
    let Some(recorded_at) = item["technical_review_block_pins"]
        .as_array()
        .and_then(|pins| pins.last())
        .and_then(|pin| pin["recorded_at"].as_str())
    else {
        return false;
    };
    let Some(reset) = reset_pending_write(state, head, work_item_id, &PIN_WRITE_FIELDS) else {
        return false;
    };
    matches!(
        record_technical_review_block_pin(&reset, work_item_id, bundle_id, content_id, recorded_at),
        Ok(std::borrow::Cow::Owned(rebuilt)) if py_eq(&rebuilt["work_items"][work_item_id], item)
    )
}

/// Whether the working item's pin list already holds this pin (the only state a recovery can be
/// about); a fresh pin goes the frozen way without reading `HEAD`.
fn holds_pin(item: &Value, bundle_id: &str, content_id: &str) -> bool {
    item["technical_review_block_pins"]
        .as_array()
        .is_some_and(|pins| {
            pins.iter().any(|pin| {
                pin["bundle_id"].as_str() == Some(bundle_id)
                    && pin["review_content_id"].as_str() == Some(content_id)
            })
        })
}

/// The verified pending pin of row 27, when there is one: the working state holds this pin, `HEAD`
/// is readable and lacks it, the working state differs from `HEAD`'s only by that write (nothing
/// outside the item, no other staged path), so the whole-file commit is of exactly the verified
/// change. Anything unreadable is insufficient evidence: the frozen pin transaction runs instead.
fn verified_pending_pin(
    git: &dyn GitRunner,
    root: &Path,
    wi: &str,
    working: &Working,
    bundle_id: &str,
    content_id: &str,
) -> bool {
    if !holds_pin(&working.state["work_items"][wi], bundle_id, content_id) {
        return false;
    }
    let Ok(head_state) = read_json_at_commit_or_empty(git, root, "HEAD", DEFAULT_STATE_PATH) else {
        return false;
    };
    let head_item = head_state.get("work_items").and_then(|items| items.get(wi));
    pending_own_pin(&working.state, head_item, wi, bundle_id, content_id)
        && matches!(
            scoped_stage_blob(
                git,
                root,
                &head_state,
                &working.state,
                &Scope::WorkItem(wi.to_owned())
            ),
            Ok(None)
        )
        && only_state_staged(git, root)
}

/// The durable BLOCK pin: one transaction `record_technical_review_block_pin`, compared with the
/// state read immediately before. For apply-implementation-review (`commit`, only from
/// `review apply-begin`, after its binding, REJECTED and pending-entry steps) a new pin is
/// committed alone (the state file whole, `Workflow-Work-Item`), with OQ2's restore and pending
/// pin; for approve-review it stays uncommitted, as frozen.
fn pin(
    ctx: &Ctx<'_>,
    txn: &mut Txn<'_>,
    bundle_id: &str,
    content_id: &str,
    commit: bool,
) -> S<Pinned> {
    let (git, root, wi, now) = (
        ctx.seams.git,
        &ctx.repo_root,
        ctx.work_item_id.as_str(),
        ctx.now.as_str(),
    );
    let before = load_json(&state_path(root))?.unwrap_or(Value::Null);
    let mut recovered = false;
    let mut recorded = false;
    if commit {
        if let Some(working) = read_working(root)? {
            if verified_pending_pin(git, root, wi, &working, bundle_id, content_id) {
                stage_verified(
                    txn,
                    wi,
                    &working.bytes,
                    |blob| Ok(blob.to_owned()),
                    || {
                        run_text(
                            git,
                            &["git", "add", "--", DEFAULT_STATE_PATH],
                            root,
                            GitEnv::Inherit,
                        )
                        .map(|_| ())
                        .map_err(Error::from)
                    },
                )?;
                recovered = true;
            }
        }
    }
    if !recovered {
        let mutator = |state: &mut Value| -> R<Value> {
            Ok(
                record_technical_review_block_pin(state, wi, bundle_id, content_id, now)?
                    .into_owned(),
            )
        };
        let new_state = if commit {
            txn.publish_for_commit(mutator)?
        } else {
            txn.publish(mutator)?
        };
        recorded = !py_eq(&new_state, &before);
        if commit && recorded {
            run_text(
                git,
                &["git", "add", "--", DEFAULT_STATE_PATH],
                root,
                GitEnv::Inherit,
            )?;
        }
    }
    let mut sha = None;
    if commit && (recorded || recovered) {
        sha = Some(txn.commit(&commit_argv(
            &format!("chore(workflow): review pin-block {wi}"),
            &ctx.opts.all(ATTR),
            &[format!("Workflow-Work-Item: {wi}")],
        ))?);
    }
    Ok(Pinned {
        recorded: recorded || recovered,
        commit: sha,
        recovered,
    })
}

/// approve-review step 1's durable BLOCK pin, on its own: left uncommitted (the residue), as the
/// body leaves it. The apply-implementation-review pin is written only by `review apply-begin`,
/// after the entry's binding, REJECTED and pending-entry steps, as the frozen flow does.
fn review_pin_block(ctx: &mut Ctx<'_>) -> S<Done> {
    let command = ctx.opts.get(COMMAND).unwrap_or_default().to_owned();
    check_governing_version(ctx)?;
    let root = ctx.repo_root.clone();
    let wi = ctx.work_item_id.clone();
    let Some(content) = read_review_feedback(&root, &wi)? else {
        return Err(feedback_missing(ctx)?);
    };
    let status = parse_review_feedback_binding_fields(&content).status;
    let mut fields = vec![
        ("command", s(&command)),
        ("status", status.as_deref().map_or(Value::Null, s)),
    ];
    if status.as_deref() != Some("BLOCK") {
        fields.extend([
            ("pin_recorded", Value::Bool(false)),
            ("committed", Value::Bool(false)),
            ("recovered", Value::Bool(false)),
        ]);
        return Ok(Done {
            result: "not_block",
            fields,
            commit: None,
        });
    }
    let dir = resolve_bundle_dir(&root, &wi, None)?;
    let (bundle_id, _) = compute_bundle_id(&py_join(&root, &dir), None)?;
    let item = ctx.work_item().clone();
    let content_id = implementation_content_id(ctx, &item)?;
    let seams = ctx.seams;
    let ctx: &Ctx<'_> = ctx;
    let pinned = with_locks(seams.git, seams.temp, &root, None, |txn| {
        pin(ctx, txn, &bundle_id, &content_id, false)
    })?;
    fields.extend([
        ("pin_recorded", Value::Bool(pinned.recorded)),
        ("committed", Value::Bool(pinned.commit.is_some())),
        ("recovered", Value::Bool(pinned.recovered)),
        ("bundle_id", s(&bundle_id)),
        ("review_content_id", s(&content_id)),
    ]);
    Ok(Done {
        result: if pinned.recorded {
            "pinned"
        } else {
            "already_pinned"
        },
        fields,
        commit: pinned.commit,
    })
}

/// apply-implementation-review's entry write and step 1: step 0's refusals, the entry into
/// `APPLYING_REVIEW_FEEDBACK` (skipped at that phase), the feedback, the binding (on the state the
/// entry published: its mode depends on the phase), the first REJECTED refusal, the pending entry
/// or REVISE write committed alone, then a BLOCK's pin, committed alone.
fn review_apply_begin(ctx: &mut Ctx<'_>) -> S<Done> {
    terminal_guard(ctx)?;
    check_governing_version(ctx)?;
    let seams = ctx.seams;
    let root = ctx.repo_root.clone();
    let wi = ctx.work_item_id.clone();
    let now = ctx.now.clone();
    let attribution = ctx.opts.all(ATTR);
    with_locks(seams.git, seams.temp, &root, None, |txn| {
        let mut entered = false;
        if get(ctx.work_item(), "phase") != s("APPLYING_REVIEW_FEEDBACK") {
            ctx.state = txn.publish(|state| enter_applying_review_feedback(state, &wi, &now))?;
            entered = true;
        }
        let path = feedback_rel(ctx)?;
        let Some(content) = read_review_feedback(&root, &wi)? else {
            let mut evidence = Map::new();
            evidence.insert("feedback_path".into(), s(&path));
            return Err(refusal_with(
                "FeedbackMissing",
                format!(
                    "{wi}: no review feedback at {path}; the reviewer's verdict must be placed \
                     there"
                ),
                None,
                Some(Value::Object(evidence)),
            ));
        };
        let binding = assert_apply_review_feedback_binding(
            &root,
            ctx.work_item(),
            &wi,
            &s("implementation"),
            &content,
        )
        .map_err(binding_refusal)?;
        assert_bundle_not_rejected(&root, &wi)?;
        let entry_commit =
            commit_pending_applying_review_feedback_entry(seams.git, &root, &wi, &attribution)?;
        let status = parse_review_feedback_binding_fields(&content).status;
        let mut pinned = Pinned {
            recorded: false,
            commit: None,
            recovered: false,
        };
        if status.as_deref() == Some("BLOCK") {
            let item = ctx.work_item().clone();
            let content_id = implementation_content_id(ctx, &item)?;
            let bundle_id = py_str_value(py_subscript(&binding, "bundle_id")?);
            pinned = pin(ctx, txn, &bundle_id, &content_id, true)?;
        }
        let commit = pinned.commit.clone().or_else(|| entry_commit.clone());
        Ok(Done {
            result: "begun",
            fields: vec![
                ("stage", s("implementation")),
                ("entered", Value::Bool(entered)),
                ("binding", binding),
                ("status", status.as_deref().map_or(Value::Null, s)),
                (
                    "entry_commit",
                    entry_commit.as_deref().map_or(Value::Null, s),
                ),
                ("pin_recorded", Value::Bool(pinned.recorded)),
                (
                    "pin_commit",
                    pinned.commit.as_deref().map_or(Value::Null, s),
                ),
                ("recovered", Value::Bool(pinned.recovered)),
                ("feedback_path", s(&path)),
            ],
            commit,
        })
    })
}

// --------------------------------------------------------------------------------- gate

/// OQ2, row 8 of A2-INV section 6, for the user's approval: the working state holds this step's
/// own approval, published and uncommitted. Rust rebuilds it like Python does: the state with the
/// four fields `apply_technical_approval` sets back at `HEAD`'s values (the revision one step below
/// the published one, which stands above `HEAD`'s) goes through `apply_technical_approval` with
/// the record `build` makes at the published record's `recorded_at`, and the working item must
/// equal the result.
fn pending_own_approval(
    state: &Value,
    head_item: Option<&Value>,
    work_item_id: &str,
    build: impl Fn(&str) -> R<Value>,
) -> bool {
    let item = &state["work_items"][work_item_id];
    if !pending_field_set(
        head_item,
        item,
        TECHNICAL_APPROVAL_COMMIT_FIELDS,
        &["technical_approval", "phase"],
    ) {
        return false;
    }
    let (Some(Value::Object(head)), Some(recorded_at)) = (
        head_item,
        item["technical_approval"]["recorded_at"].as_str(),
    ) else {
        return false;
    };
    let Some(reset) = reset_pending_write(state, head, work_item_id, &APPROVAL_WRITE_FIELDS) else {
        return false;
    };
    let rebuilt = build(recorded_at)
        .and_then(|record| apply_technical_approval(&reset, work_item_id, &record, recorded_at));
    matches!(rebuilt, Ok(new_state) if py_eq(&new_state["work_items"][work_item_id], item))
}

/// `gate approve --stage implementation`: approve-review steps 0 to 4 (the BLOCK pin first, then
/// the one gate call on the state re-read after it), then one transaction
/// `apply_technical_approval`, the item-scoped staging, one commit and the two post-commit
/// validators (exit 4).
pub(crate) fn gate_approve(ctx: &mut Ctx<'_>) -> S<Done> {
    check_governing_version(ctx)?;
    let seams = ctx.seams;
    let root = ctx.repo_root.clone();
    let wi = ctx.work_item_id.clone();
    let now = ctx.now.clone();
    let text = ctx
        .opts
        .get("--confirmation")
        .unwrap_or_default()
        .to_owned();
    let attribution = ctx.opts.all(ATTR);
    with_locks(seams.git, seams.temp, &root, None, |txn| {
        let git = seams.git;
        // step 1: the durable BLOCK pin, then the one gate call on the state re-read after it
        let fields = feedback_fields(ctx)?.unwrap_or(Value::Null);
        let mut pinned = false;
        if fields["status"] == s("BLOCK") {
            let dir = resolve_bundle_dir(&root, &wi, None)?;
            let (bundle_id, _) = compute_bundle_id(&py_join(&root, &dir), None)?;
            let item = ctx.work_item().clone();
            let content_id = implementation_content_id(ctx, &item)?;
            txn.publish(|state| {
                Ok(
                    record_technical_review_block_pin(state, &wi, &bundle_id, &content_id, &now)?
                        .into_owned(),
                )
            })?;
            pinned = true;
        }
        let state = load_json(&state_path(&root))?.unwrap_or(Value::Null);
        let status = technical_approval_gate_status(git, &root, &state, &s(&wi))?;
        if !py_truthy(&status["reachable"]) {
            ctx.state = state;
            let item = ctx.work_item().clone();
            return Err(unreachable_refusal(ctx, &item, &status)?);
        }
        // step 2: the first REJECTED-bundle refusal and the fresh content id with its projection
        assert_bundle_not_rejected(&root, &wi)?;
        let item = state["work_items"][wi.as_str()].clone();
        let class = load_implementation_stage_classification(
            git,
            &root,
            &artifacts_path_for_work_item(&wi)?,
            None,
        )?;
        let work_item_type = py_subscript(&item, "work_item_type")?;
        validate_work_item_type(work_item_type)?;
        let (content_id, projection) = compute_review_content_id_implementation_stage_at_commit(
            git,
            &root,
            py_subscript(&item, "base_commit")?,
            &s("HEAD"),
            work_item_type.as_str().unwrap_or_default(),
            &wi,
            &class,
        )?;
        let bundle_id = status["inputs"]["bundle_id"].clone();
        // step 3: the basis (the user-only guard is inside it), step 4: the record
        let basis = resolve_approval_basis(&ApprovalBasisInputs {
            latest_round_status: &fields["status"],
            feedback_bundle_id: &fields["reviewed_bundle_id"],
            current_bundle_id: &bundle_id,
            user_confirmation: &s(&text),
            work_item_id: &s(&wi),
            stage: &s("implementation"),
            pinned_block: &status["inputs"]["pinned_block"],
        })?;
        let manifest = py_subscript(&projection, "review_content_manifest")?.clone();
        let reviewed_head = get(&item, "reviewed_implementation_head");
        let build = |at: &str| -> R<Value> {
            Ok(build_approval_record(&ApprovalArgs {
                basis: &s(basis),
                stage: &s("implementation"),
                user_confirmation: &s(&text),
                now: &s(at),
                reviewed_bundle_id: &bundle_id,
                approved_review_content_id: &s(&content_id),
                review_content_manifest: &manifest,
                reviewed_content_commit: &reviewed_head,
                legacy_evidence: &Value::Null,
                waived_guarantees: &[],
                policy_evidence: &Value::Null,
            })?)
        };
        let record = build(&now)?;
        // OQ2 (row 8): the working state may hold this step's own approval, published and not
        // committed. It is committed only as verified: the bytes checked, scoped as the frozen
        // staging scopes them. Anything unreadable is insufficient evidence (the frozen write).
        let head_state = read_json_at_commit_or_empty(git, &root, "HEAD", DEFAULT_STATE_PATH).ok();
        let pending = match (read_working(&root)?, &head_state) {
            (Some(working), Some(head)) => {
                let head_item = head
                    .get("work_items")
                    .and_then(|items| items.get(wi.as_str()));
                (pending_own_approval(&working.state, head_item, &wi, build)
                    && only_state_staged(git, &root))
                .then_some(working)
            }
            _ => None,
        };
        let recovered = pending.is_some();
        let scope = Scope::WorkItem(wi.clone());
        let item = if let Some(working) = pending {
            let head = head_state.unwrap_or(Value::Null);
            stage_verified(
                txn,
                &wi,
                &working.bytes,
                |blob| {
                    Ok(
                        scoped_stage_blob(git, &root, &head, &working.state, &scope)?
                            .unwrap_or_else(|| blob.to_owned()),
                    )
                },
                || t::stage_state_for_commit(git, &root, &scope),
            )?;
            working.state["work_items"][wi.as_str()].clone()
        } else {
            let new_state = txn
                .publish_for_commit(|state| apply_technical_approval(state, &wi, &record, &now))?;
            t::stage_state_for_commit(git, &root, &scope)?;
            new_state["work_items"][wi.as_str()].clone()
        };
        let record = item["technical_approval"].clone();
        let trailers = vec![
            format!(
                "Workflow-Technical-Approval: {}",
                py_str_value(py_subscript(&record, "approved_review_content_id")?)
            ),
            format!("Workflow-Work-Item: {wi}"),
        ];
        let commit = txn.commit(&commit_argv(
            &format!("chore(workflow): gate approve {wi}"),
            &attribution,
            &trailers,
        ))?;
        validate_technical_approval_commit(git, &root, &commit, &wi)?;
        verify_post_approval_manifest_match(
            git,
            &root,
            &item,
            &s("implementation"),
            py_subscript(&item, "base_commit")?,
            &commit,
            None,
        )?;
        Ok(Done {
            result: "approved",
            fields: vec![
                ("stage", s("implementation")),
                ("phase", item["phase"].clone()),
                ("basis", s(basis)),
                ("record", record),
                ("bundle_id", bundle_id.clone()),
                ("review_content_id", s(&content_id)),
                ("pin_recorded", Value::Bool(pinned)),
                ("recovered", Value::Bool(recovered)),
            ],
            commit: Some(commit),
        })
    })
}

/// Slice A2d's own steps (the implementation stages of A2b-ii's and A2b2's steps dispatch here).
pub static STEPS: [StepDef; 4] = [
    StepDef {
        noun: "bundle",
        verb: "verify",
        options: &[Opt::any(ITEM), Opt::required(STAGE, IMPLEMENTATION)],
        item: true,
        run: bundle_verify,
    },
    StepDef {
        noun: "review",
        verb: "write-advisory",
        options: &[Opt::any(ITEM), Opt::required_any(VERDICT_FILE)],
        item: true,
        run: review_write_advisory,
    },
    StepDef {
        noun: "review",
        verb: "apply-begin",
        options: &[
            Opt::any(ITEM),
            Opt::required(STAGE, IMPLEMENTATION),
            Opt::repeated(ATTR),
        ],
        item: true,
        run: review_apply_begin,
    },
    StepDef {
        noun: "review",
        verb: "pin-block",
        options: &[
            Opt::any(ITEM),
            Opt::required(COMMAND, PIN_COMMANDS),
            Opt::repeated(ATTR),
        ],
        item: true,
        run: review_pin_block,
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
    fn the_authoritative_branch_is_2_2_at_the_local_review_phase_only() {
        let item =
            |gv: &str, phase: &str| json!({"governing_workflow_version": gv, "phase": phase});
        assert!(authoritative(&item(
            "2.2",
            "AWAITING_LOCAL_IMPLEMENTATION_REVIEW"
        )));
        assert!(!authoritative(&item(
            "2.1",
            "AWAITING_LOCAL_IMPLEMENTATION_REVIEW"
        )));
        assert!(!authoritative(&item("2.2", ADVISORY_PHASE)));
        assert!(!authoritative(&json!({})));
    }

    fn pin_state(pins: Value, revision: i64) -> Value {
        json!({"work_items": {"wi": {"phase": "APPLYING_REVIEW_FEEDBACK", "state_revision": revision,
            "last_transition": "t-head", "technical_review_block_pins": pins}}})
    }

    #[test]
    fn a_pending_pin_is_recognised_only_when_the_rebuild_reproduces_it() {
        let head = pin_state(json!([]), 4);
        let head_item = head["work_items"]["wi"].clone();
        let pinned = json!([{"bundle_id": "b", "review_content_id": "c", "recorded_at": "t-pin"}]);
        let mut working = pin_state(pinned, 5);
        working["work_items"]["wi"]["last_transition"] = json!("t-pin");
        assert!(pending_own_pin(&working, Some(&head_item), "wi", "b", "c"));
        // another content id, another bundle, no revision step, or another field: not this write
        assert!(!pending_own_pin(
            &working,
            Some(&head_item),
            "wi",
            "b",
            "other"
        ));
        assert!(!pending_own_pin(&working, Some(&head_item), "wi", "x", "c"));
        let mut same_revision = working.clone();
        same_revision["work_items"]["wi"]["state_revision"] = json!(4);
        assert!(!pending_own_pin(
            &same_revision,
            Some(&head_item),
            "wi",
            "b",
            "c"
        ));
        let mut other = working.clone();
        other["work_items"]["wi"]["phase"] = json!("IMPLEMENTING");
        assert!(!pending_own_pin(&other, Some(&head_item), "wi", "b", "c"));
        assert!(!pending_own_pin(&working, None, "wi", "b", "c"));
    }

    fn sh(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A repository whose committed state file holds `committed` (text).
    fn repo_with_head_state(tag: &str, committed: &str) -> crate::testdir::TestDir {
        let dir = crate::testdir::TestDir::new(tag);
        sh(&dir, &["init", "-q"]);
        let state = dir.join(DEFAULT_STATE_PATH);
        std::fs::create_dir_all(state.parent().unwrap()).unwrap();
        std::fs::write(&state, committed).unwrap();
        sh(&dir, &["add", "-A"]);
        sh(&dir, &["commit", "-q", "-m", "base"]);
        dir
    }

    #[test]
    fn a_fresh_pin_is_never_refused_by_an_unreadable_head_snapshot() {
        // the working state already holds the pin; HEAD's state is not JSON: insufficient evidence
        // to adopt it, so the frozen pin transaction runs (no error from the probe)
        let dir = repo_with_head_state("a2d-pin-head-malformed", "{not json");
        let working = Working {
            bytes: b"{}".to_vec(),
            state: pin_state(
                json!([{"bundle_id": "b", "review_content_id": "c", "recorded_at": "t-pin"}]),
                5,
            ),
        };
        assert!(!verified_pending_pin(
            &crate::git::SystemGit::default(),
            &dir,
            "wi",
            &working,
            "b",
            "c"
        ));
    }

    #[test]
    fn a_pin_is_a_recovery_only_when_the_working_state_holds_it() {
        let dir = repo_with_head_state("a2d-pin-not-held", "{\"work_items\": {}}\n");
        let working = Working {
            bytes: b"{}".to_vec(),
            state: pin_state(json!([]), 4),
        };
        assert!(!verified_pending_pin(
            &crate::git::SystemGit::default(),
            &dir,
            "wi",
            &working,
            "b",
            "c"
        ));
        assert!(holds_pin(
            &pin_state(json!([{"bundle_id": "b", "review_content_id": "c"}]), 5)["work_items"]
                ["wi"],
            "b",
            "c"
        ));
        assert!(!holds_pin(
            &pin_state(json!([{"bundle_id": "b", "review_content_id": "x"}]), 5)["work_items"]
                ["wi"],
            "b",
            "c"
        ));
    }

    #[test]
    fn only_the_state_file_staged_admits_a_recovered_commit() {
        let dir = repo_with_head_state("a2d-only-state-staged", "{}\n");
        assert!(only_state_staged(&crate::git::SystemGit::default(), &dir));
        std::fs::write(dir.join(DEFAULT_STATE_PATH), "{\"a\": 1}\n").unwrap();
        sh(&dir, &["add", "--", DEFAULT_STATE_PATH]);
        assert!(only_state_staged(&crate::git::SystemGit::default(), &dir));
        std::fs::write(dir.join("other.txt"), "x\n").unwrap();
        sh(&dir, &["add", "--", "other.txt"]);
        assert!(!only_state_staged(&crate::git::SystemGit::default(), &dir));
    }
}
