//! Slice A2b-i's step subcommands (`docs/protocol/a2b.md`): the plan authoring chain `plan entry`,
//! `plan route`, `plan authorize-identity-gap`, `plan sync-registry`, `plan publish` and `plan
//! bind`. Each runs the ported frozen functions in the order its command body calls them
//! (`milestone-plan.md` steps 0, 1, 3, its publication point and step 6's bind;
//! `apply-plan-review.md` steps 0, 5 and 7'), as the Python reference step
//! `rust/parity/tools/steps/steps_a2b.py` does. Every state write is one
//! `state_transaction`-equivalent ([`crate::step_txn::Txn::publish`]) inside
//! [`crate::step_txn::with_locks`]; none of these steps commits (the plan stage writes no commit of
//! its own), so no OQ2 window opens here.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::constants::{
    DEFAULT_CONFIG_PATH, PLAN_REVIEW_READY_PHASES, TERMINAL_PHASES, TWO_STAGE_PLAN_REVIEW_VERSIONS,
};
use crate::errors::Attr;
use crate::fingerprint::artifacts_path_for_work_item;
use crate::fingerprint_worktree::compute_review_content_id_plan_stage_for_work_item;
use crate::git::{run_text, GitEnv};
use crate::git_transitions_5c_claims::{authorize_identity_reference_gap, load_config};
use crate::git_transitions_5d::write_registry_and_mapping;
use crate::git_transitions_5g2::{route_work_item, RouteArgs};
use crate::pure_state::declarations::generate_artifacts_declarations;
use crate::pure_state::generators::{
    generate_mapping, generate_registry, render_registry_markdown,
};
use crate::pure_state::plan_checks::{
    assert_plan_artifact_declaration_coverage, assert_plan_checkpoint_anchors,
    assert_plan_governing_version_sweep, plan_files_advisory, plan_size_advisory,
};
use crate::pure_state::plan_publication::publish_plan_revision;
use crate::pure_state::plan_review_binding::{
    assert_plan_review_entry_phase, assert_plan_review_withdrawal_allowed, bind_plan_review_bundle,
    ensure_plan_review_binding_marker, withdraw_plan_review,
};
use crate::pure_state::review_bundles::{
    plan_review_publication_status, verify_plan_review_bundle, ReviewIo, WorktreeContent,
};
use crate::pyfmt::dumps::dumps_indent2;
use crate::pyfmt::ops::{py_iter, py_subscript};
use crate::pyfmt::os::{
    mkdir_parents_exist_ok, py_join, py_parent, read_text, write_text, ReadTextFail,
};
use crate::pyfmt::{py_repr_str, py_type_name};
use crate::state_reader::load_json;
use crate::step_a2a::check_governing_version;
use crate::step_cli::{refusal, refusal_with, Ctx, Done, Opt, StepDef, StepError};
use crate::step_txn::with_locks;
use crate::wferr::Error;

type S<T> = Result<T, StepError>;

const ITEM: &str = "--work-item";
const REVISION: &str = "--plan-revision";
/// `workflow_backlog._conflict_error`'s next step: the one `BacklogError` the declaration
/// generator raises (`declaration_conflict`).
const DECLARATION_CONFLICT_NEXT_STEP: &str = "move the path out of the protected area in the \
     `backlog` key (`docs/backlog.yaml` and `docs/ROADMAP.md` are never protected), then retry";

fn s(text: &str) -> Value {
    Value::String(text.to_owned())
}

fn get(item: &Value, key: &str) -> Value {
    item.get(key).cloned().unwrap_or(Value::Null)
}

fn is_two_stage(gv: &Value) -> bool {
    matches!(gv, Value::String(v) if TWO_STAGE_PLAN_REVIEW_VERSIONS.contains(&v.as_str()))
}

fn phase_in(phase: &Value, set: &[&str]) -> bool {
    matches!(phase, Value::String(p) if set.contains(&p.as_str()))
}

/// A `--plan-revision` value: decimal digits only (at most 18, so it is an `int` on both sides).
fn whole(ctx: &Ctx<'_>, name: &str) -> S<Value> {
    whole_text(name, ctx.opts.get(name).unwrap_or_default())
}

fn whole_text(name: &str, text: &str) -> S<Value> {
    if text.is_empty() || text.len() > 18 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(StepError::Invalid(format!(
            "{name} {} is not a whole number",
            py_repr_str(text)
        )));
    }
    Ok(Value::from(text.parse::<i64>().expect("at most 18 digits")))
}

fn revision_or_mirror(ctx: &Ctx<'_>) -> S<Value> {
    if ctx.opts.get(REVISION).is_some() {
        whole(ctx, REVISION)
    } else {
        Ok(get(ctx.work_item(), "plan_revision"))
    }
}

/// The JSON value of an input file the step reads (`_load_json`): a path relative to the
/// repository root; absent, JSON null or not of the kind asked for is an invalid request.
fn read_input(ctx: &Ctx<'_>, name: &str, object: bool) -> S<Value> {
    let given = ctx.opts.get(name).unwrap_or_default();
    let value = load_json(&py_join(&ctx.repo_root, Path::new(given)))?;
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Err(StepError::Invalid(format!(
            "{name} {} names no file, or a file holding JSON null",
            py_repr_str(given)
        )));
    };
    let fits = if object {
        value.is_object()
    } else {
        value.is_array()
    };
    if !fits {
        return Err(StepError::Invalid(format!(
            "{name} {} does not hold {}",
            py_repr_str(given),
            if object { "an object" } else { "a list" }
        )));
    }
    Ok(value)
}

/// A frozen refusal that carries `.evidence` (`IdentityReferenceUndecidableError`): the
/// envelope's `evidence`, which the agent shows the user before `plan authorize-identity-gap`.
fn with_evidence(e: Error) -> StepError {
    if e.class_name() == "IdentityReferenceUndecidableError" {
        if let Some(Attr::Json(evidence)) = e.attr("evidence") {
            return refusal_with(e.class_name(), e.message(), None, Some(evidence.clone()));
        }
    }
    StepError::Raised(e)
}

/// `workflow_backlog.BacklogError` (the declared-backlog collision): a named refusal with its code
/// and its next step, as the body reports it.
fn backlog(e: Error) -> StepError {
    if e.class_name() != "BacklogError" {
        return StepError::Raised(e);
    }
    let code = match e.attr("code") {
        Some(Attr::Str(c)) => Some(c.clone()),
        _ => None,
    };
    let next = match code.as_deref() {
        Some("declaration_conflict") => s(DECLARATION_CONFLICT_NEXT_STEP),
        _ => Value::Null,
    };
    let mut evidence = Map::new();
    evidence.insert("next_step".into(), next);
    refusal_with(
        "BacklogError",
        e.message(),
        code,
        Some(Value::Object(evidence)),
    )
}

/// `Path(value)`: a str, else Python's `TypeError`.
fn as_path(value: &Value) -> S<PathBuf> {
    match value {
        Value::String(p) => Ok(PathBuf::from(p)),
        other => Err(Error::builtin(
            "TypeError",
            format!(
                "argument should be a str or an os.PathLike object where __fspath__ returns a \
                 str, not {}",
                py_repr_str(py_type_name(other))
            ),
        )
        .into()),
    }
}

/// `repo_root / value`: a str, else Python's `TypeError` of the `/` operator.
fn under_root(root: &Path, value: &Value) -> S<PathBuf> {
    match value {
        Value::String(p) => Ok(py_join(root, Path::new(p))),
        other => Err(Error::builtin(
            "TypeError",
            format!(
                "unsupported operand type(s) for /: 'PosixPath' and {}",
                py_repr_str(py_type_name(other))
            ),
        )
        .into()),
    }
}

/// A step that names a work item that need not exist yet: the envelope's id is the argument.
fn argument_item(ctx: &mut Ctx<'_>) -> String {
    ctx.work_item_id = ctx.opts.get(ITEM).unwrap_or_default().to_owned();
    ctx.work_item_source = "argument";
    ctx.work_item_id.clone()
}

fn review_io<'a>(content: &'a WorktreeContent<'a>, ctx: &'a Ctx<'_>) -> ReviewIo<'a> {
    ReviewIo {
        content,
        temp: ctx.seams.temp,
    }
}

// --------------------------------------------------------------------------------- entry

/// milestone-plan step 0 and apply-plan-review step 0: the terminal and governing-version
/// refusals, then (two-stage items) row 1, the ready-phase withdrawal (milestone-plan only), the
/// marker and the status, once.
fn plan_entry(ctx: &mut Ctx<'_>) -> S<Done> {
    let command = ctx.opts.get("--command").unwrap_or_default().to_owned();
    let wi = ctx.work_item_id.clone();
    let root = ctx.repo_root.clone();
    let now = ctx.now.clone();
    let item = ctx.work_item().clone();
    let phase = get(&item, "phase");
    if phase_in(&phase, TERMINAL_PHASES) {
        return Err(refusal(
            "TerminalWorkItem",
            format!(
                "{} is at terminal phase {}; /{command} never plans or revises a completed work \
                 item. Nothing was written",
                py_repr_str(&wi),
                crate::pyfmt::py_repr_value(&phase)
            ),
        ));
    }
    if command == "apply-plan-review" {
        check_governing_version(ctx)?;
    }
    let gv = get(&item, "governing_workflow_version");
    let mut fields = vec![
        ("command", s(&command)),
        ("governing_workflow_version", gv.clone()),
    ];
    if !is_two_stage(&gv) {
        fields.extend([
            ("withdrawal", Value::Null),
            ("marker_written", Value::Bool(false)),
            ("status", Value::Null),
            ("phase", phase),
        ]);
        return Ok(Done {
            result: "inert",
            fields,
            commit: None,
        });
    }
    assert_plan_review_entry_phase(&item, &wi, &format!("/{command}"))?;
    let seams = ctx.seams;
    let explicit = ctx.opts.get("--explicit-id") == Some("true");
    let (withdrawal, written, state) = with_locks(seams.git, seams.temp, &root, None, |txn| {
        let mut withdrawal = Value::Null;
        if command == "milestone-plan" && phase_in(&phase, PLAN_REVIEW_READY_PHASES) {
            assert_plan_review_withdrawal_allowed(&root, &wi, explicit)?;
            let new_state = txn.publish(|state| Ok(withdraw_plan_review(state, &wi, &now)?))?;
            let new_item = &new_state["work_items"][wi.as_str()];
            let mut w = Map::new();
            w.insert("from_phase".into(), phase.clone());
            w.insert("to_phase".into(), get(new_item, "phase"));
            w.insert("record".into(), get(new_item, "plan_review_binding"));
            withdrawal = Value::Object(w);
        }
        let mut written = false;
        let state = txn.publish(|state| {
            let new = ensure_plan_review_binding_marker(state, &wi, &now)?;
            written = matches!(new, std::borrow::Cow::Owned(_));
            Ok(new.into_owned())
        })?;
        Ok((withdrawal, written, state))
    })?;
    let content = WorktreeContent { git: seams.git };
    let status = plan_review_publication_status(&root, &state, &wi, &review_io(&content, ctx))?;
    let shown: Map<String, Value> = status
        .fields
        .into_iter()
        .filter(|(k, _)| !k.starts_with('_'))
        .collect();
    fields.extend([
        ("withdrawal", withdrawal),
        ("marker_written", Value::Bool(written)),
        ("phase", get(&state["work_items"][wi.as_str()], "phase")),
        ("status", Value::Object(shown)),
    ]);
    Ok(Done {
        result: "entered",
        fields,
        commit: None,
    })
}

// --------------------------------------------------------------------------------- route

/// milestone-plan step 1 [2.1]: the declared-backlog collision check (its result discarded),
/// then one transaction: `route_work_item` with the configuration read inside it.
fn plan_route(ctx: &mut Ctx<'_>) -> S<Done> {
    let wi = argument_item(ctx);
    let revision = whole(ctx, REVISION)?;
    let root = ctx.repo_root.clone();
    let opt = |name: &str| ctx.opts.get(name).map_or(Value::Null, s);
    let (wtype, kind, plan, registry, mapping, base) = (
        opt("--work-item-type"),
        opt("--work-item-kind"),
        opt("--plan-path"),
        opt("--registry-path"),
        opt("--mapping-path"),
        opt("--base-commit"),
    );
    let root_v = s(&crate::pyfmt::os::path_text(&root));
    generate_artifacts_declarations(&s(&wi), &plan, &registry, &mapping, &wtype, Some(&root_v))
        .map_err(|e| backlog(Error::Workflow(e)))?;
    let seams = ctx.seams;
    let now = s(&ctx.now);
    let wi_v = s(&wi);
    let (created, new_state) = with_locks(seams.git, seams.temp, &root, None, |txn| {
        let mut created = false;
        let new_state = txn
            .publish(|state| {
                created = match state.get("work_items") {
                    Some(Value::Object(items)) => !items.contains_key(&wi),
                    _ => true,
                };
                let config = load_config(seams.git, &root, Path::new(DEFAULT_CONFIG_PATH))?;
                let args = RouteArgs {
                    work_item_id: &wi_v,
                    work_item_type: &wtype,
                    work_item_kind: &kind,
                    plan_path: &plan,
                    registry_path: &registry,
                    plan_revision: &revision,
                    now: &now,
                    mapping_path: &mapping,
                    base_commit: &base,
                };
                route_work_item(seams.git, state, &config, &args, Some(&root))
            })
            .map_err(with_evidence)?;
        Ok((created, new_state))
    })?;
    let item = &new_state["work_items"][wi.as_str()];
    Ok(Done {
        result: "routed",
        fields: vec![
            ("created", Value::Bool(created)),
            (
                "governing_workflow_version",
                get(item, "governing_workflow_version"),
            ),
            ("phase", get(item, "phase")),
            ("plan_revision", get(item, "plan_revision")),
            ("state_revision", get(item, "state_revision")),
            (
                "active_work_item_id",
                get(&new_state, "active_work_item_id"),
            ),
        ],
        commit: None,
    })
}

/// The one escape from `IdentityReferenceUndecidableError` (milestone-plan steps 1 and 3):
/// `authorize_identity_reference_gap` with the evidence the refusal carried and the user's
/// literal, never the agent's.
fn plan_authorize_identity_gap(ctx: &mut Ctx<'_>) -> S<Done> {
    let wi = argument_item(ctx);
    let evidence = read_input(ctx, "--evidence-file", true)?;
    let checkpoint = ctx.opts.get("--checkpoint").map(str::to_owned);
    let authorization = s(ctx.opts.get("--authorization").unwrap_or_default());
    let record = authorize_identity_reference_gap(
        ctx.seams.git,
        ctx.seams.temp,
        &ctx.repo_root,
        &wi,
        checkpoint.as_deref(),
        &ctx.now,
        &authorization,
        &evidence,
    )?;
    Ok(Done {
        result: "authorized",
        fields: vec![
            ("checkpoint_id", checkpoint.map_or(Value::Null, |c| s(&c))),
            ("record", record),
        ],
        commit: None,
    })
}

// ------------------------------------------------------------------------------ registry

/// milestone-plan step 3 [2.1] (and its publication point's items 1 and 3; apply-plan-review step
/// 5): the registry and mapping generated and written, the artifact declaration written when asked,
/// the four plan-stage paths marked intent-to-add, and the table to embed.
fn plan_sync_registry(ctx: &mut Ctx<'_>) -> S<Done> {
    let wi = ctx.work_item_id.clone();
    let root = ctx.repo_root.clone();
    let git = ctx.seams.git;
    let item = ctx.work_item().clone();
    let revision = revision_or_mirror(ctx)?;
    let checkpoints = read_input(ctx, "--checkpoints-file", false)?;
    let requirements = read_input(ctx, "--requirements-file", true)?;
    let wi_v = s(&wi);
    let registry = generate_registry(&wi_v, &revision, &checkpoints)?;
    let mapping = generate_mapping(&wi_v, &requirements, &registry)?;
    // `Path(item["registry_path"])` is built before `item["mapping_path"]` is read
    let registry_path = py_subscript(&item, "registry_path")?.clone();
    let reg_p = as_path(&registry_path)?;
    let mapping_path = py_subscript(&item, "mapping_path")?.clone();
    let map_p = as_path(&mapping_path)?;
    write_registry_and_mapping(git, &root, &reg_p, &map_p, &registry, &mapping)
        .map_err(with_evidence)?;
    let artifacts = artifacts_path_for_work_item(&wi)?;
    let written = ctx.opts.get("--artifacts") == Some("write");
    let plan_path = py_subscript(&item, "plan_path")?.clone();
    if written {
        let root_v = s(&crate::pyfmt::os::path_text(&root));
        let declarations = generate_artifacts_declarations(
            &wi_v,
            &plan_path,
            &registry_path,
            &mapping_path,
            py_subscript(&item, "work_item_type")?,
            Some(&root_v),
        )
        .map_err(|e| backlog(Error::Workflow(e)))?;
        let target = py_join(&root, Path::new(&artifacts));
        mkdir_parents_exist_ok(&py_parent(&target))?;
        write_text(&target, &format!("{}\n", dumps_indent2(&declarations)?))?;
    }
    let text = |v: &Value| -> S<String> {
        match v {
            Value::String(p) => Ok(p.clone()),
            other => Err(Error::builtin(
                "TypeError",
                format!(
                    "expected str, bytes or os.PathLike object, not {}",
                    py_type_name(other)
                ),
            )
            .into()),
        }
    };
    let (plan_t, reg_t, map_t) = (
        text(&plan_path)?,
        text(&registry_path)?,
        text(&mapping_path)?,
    );
    run_text(
        git,
        &[
            "git",
            "--literal-pathspecs",
            "add",
            "-N",
            "--",
            &plan_t,
            &reg_t,
            &map_t,
            &artifacts,
        ],
        &root,
        GitEnv::Inherit,
    )?;
    let mut ids = Vec::new();
    for checkpoint in py_iter(py_subscript(&registry, "checkpoints")?)? {
        ids.push(py_subscript(&checkpoint, "id")?.clone());
    }
    Ok(Done {
        result: "synced",
        fields: vec![
            ("plan_revision", revision),
            ("registry_path", registry_path),
            ("mapping_path", mapping_path),
            ("artifacts_path", s(&artifacts)),
            ("artifacts", s(if written { "written" } else { "kept" })),
            ("checkpoint_ids", Value::Array(ids)),
            ("table", s(&render_registry_markdown(&registry)?)),
        ],
        commit: None,
    })
}

// -------------------------------------------------------------------------- publish, bind

/// The three early checks the publication point and the bind run, in their order.
fn early_checks(ctx: &Ctx<'_>) -> S<()> {
    let (git, root, wi) = (ctx.seams.git, &ctx.repo_root, ctx.work_item_id.as_str());
    assert_plan_checkpoint_anchors(git, root, wi, None, None, false)?;
    assert_plan_governing_version_sweep(git, root, wi, None, None, false)?;
    assert_plan_artifact_declaration_coverage(git, root, wi, None, None, false)?;
    Ok(())
}

/// milestone-plan's publication point items 4 and 5 (apply-plan-review step 5's publish): the
/// three early checks (two-stage items), then one transaction computing F inside the mutator,
/// then the two advisories (two-stage items).
fn plan_publish(ctx: &mut Ctx<'_>) -> S<Done> {
    let wi = ctx.work_item_id.clone();
    let root = ctx.repo_root.clone();
    let now = ctx.now.clone();
    let revision = revision_or_mirror(ctx)?;
    let two_stage = is_two_stage(&get(ctx.work_item(), "governing_workflow_version"));
    if two_stage {
        early_checks(ctx)?;
    }
    let seams = ctx.seams;
    let (content_id, changed, new_state) = with_locks(seams.git, seams.temp, &root, None, |txn| {
        let mut content_id = Value::Null;
        let mut changed = false;
        let new_state = txn.publish(|state| {
            if two_stage {
                let (digest, _) = compute_review_content_id_plan_stage_for_work_item(
                    seams.git, &root, &wi, None,
                )?;
                content_id = s(&digest);
            }
            let new = publish_plan_revision(state, &wi, &revision, &now, &content_id)?;
            changed = matches!(new, std::borrow::Cow::Owned(_));
            Ok(new.into_owned())
        })?;
        Ok((content_id, changed, new_state))
    })?;
    let item = &new_state["work_items"][wi.as_str()];
    let mut advisories = Value::Null;
    if two_stage {
        let registry =
            load_json(&under_root(&root, &get(item, "registry_path"))?)?.unwrap_or(Value::Null);
        let plan_file = under_root(&root, &get(item, "plan_path"))?;
        let plan_text = read_text(&plan_file).map_err(|f| match f {
            ReadTextFail::Os(f) => Error::Workflow(f.exception(&plan_file)),
            ReadTextFail::Decode(e) => Error::builtin("UnicodeDecodeError", e.to_string()),
        })?;
        let mut a = Map::new();
        a.insert(
            "plan_size".into(),
            plan_size_advisory(&registry)?.map_or(Value::Null, |t| s(&t)),
        );
        a.insert(
            "plan_files".into(),
            plan_files_advisory(&plan_text, &registry)?.map_or(Value::Null, |t| s(&t)),
        );
        advisories = Value::Object(a);
    }
    Ok(Done {
        result: if changed { "published" } else { "unchanged" },
        fields: vec![
            ("plan_revision", get(item, "plan_revision")),
            ("review_content_id", content_id),
            ("phase", get(item, "phase")),
            ("record", get(item, "plan_review_binding")),
            ("advisories", advisories),
        ],
        commit: None,
    })
}

/// milestone-plan step 6's bind (apply-plan-review step 7'.2): the three early checks, the
/// verifier, then one transaction binding the verified bundle.
fn plan_bind(ctx: &mut Ctx<'_>) -> S<Done> {
    let wi = ctx.work_item_id.clone();
    let root = ctx.repo_root.clone();
    let now = ctx.now.clone();
    early_checks(ctx)?;
    let seams = ctx.seams;
    let content = WorktreeContent { git: seams.git };
    let binding = verify_plan_review_bundle(&root, &wi, None, &review_io(&content, ctx))?;
    let (changed, new_state) = with_locks(seams.git, seams.temp, &root, None, |txn| {
        let mut changed = false;
        let new_state = txn.publish(|state| {
            let new = bind_plan_review_bundle(state, &wi, &binding, &now)?;
            changed = matches!(new, std::borrow::Cow::Owned(_));
            Ok(new.into_owned())
        })?;
        Ok((changed, new_state))
    })?;
    let item = &new_state["work_items"][wi.as_str()];
    Ok(Done {
        result: if changed { "bound" } else { "already_bound" },
        fields: vec![
            ("phase", get(item, "phase")),
            ("binding", binding),
            ("current_bundle_id", get(item, "current_bundle_id")),
        ],
        commit: None,
    })
}

const COMMANDS: &[&str] = &["milestone-plan", "apply-plan-review"];

/// Slice A2b-i's steps.
pub static STEPS: [StepDef; 6] = [
    StepDef {
        noun: "plan",
        verb: "entry",
        options: &[
            Opt::any(ITEM),
            Opt::required("--command", COMMANDS),
            Opt::choice("--explicit-id", &["true", "false"]),
        ],
        item: true,
        run: plan_entry,
    },
    StepDef {
        noun: "plan",
        verb: "route",
        options: &[
            Opt::required_any(ITEM),
            Opt::required_any("--work-item-type"),
            Opt::required_any("--work-item-kind"),
            Opt::required_any("--plan-path"),
            Opt::required_any("--registry-path"),
            Opt::required_any("--mapping-path"),
            Opt::any("--base-commit"),
            Opt::required_any(REVISION),
        ],
        item: false,
        run: plan_route,
    },
    StepDef {
        noun: "plan",
        verb: "authorize-identity-gap",
        options: &[
            Opt::required_any(ITEM),
            Opt::any("--checkpoint"),
            Opt::required_any("--authorization"),
            Opt::required_any("--evidence-file"),
        ],
        item: false,
        run: plan_authorize_identity_gap,
    },
    StepDef {
        noun: "plan",
        verb: "sync-registry",
        options: &[
            Opt::any(ITEM),
            Opt::required_any("--checkpoints-file"),
            Opt::required_any("--requirements-file"),
            Opt::any(REVISION),
            Opt::choice("--artifacts", &["write", "keep"]),
        ],
        item: true,
        run: plan_sync_registry,
    },
    StepDef {
        noun: "plan",
        verb: "publish",
        options: &[Opt::any(ITEM), Opt::any(REVISION)],
        item: true,
        run: plan_publish,
    },
    StepDef {
        noun: "plan",
        verb: "bind",
        options: &[Opt::any(ITEM)],
        item: true,
        run: plan_bind,
    },
];

#[cfg(test)]
mod tests {
    use super::*;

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
    fn whole_numbers_only() {
        for (text, want) in [
            ("1", Some(1)),
            ("007", Some(7)),
            ("", None),
            ("+1", None),
            ("1.0", None),
            ("one", None),
            ("1234567890123456789", None),
        ] {
            let got = whole_text("--plan-revision", text)
                .ok()
                .and_then(|v| v.as_i64());
            assert_eq!(got, want, "{text}");
        }
    }
}
