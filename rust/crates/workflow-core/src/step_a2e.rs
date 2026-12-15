//! Functional review, remediation and acceptance steps.
use std::path::Path;

use serde_json::{json, Value};

use crate::backlog_commands::{cmd_accept, cmd_preflight_accept, BacklogSeams};
use crate::constants::{DEFAULT_CONFIG_PATH, DEFAULT_STATE_PATH};
use crate::fingerprint::artifacts_path_for_work_item;
use crate::fingerprint_git::{
    assert_functional_review_not_already_consumed, mark_functional_review_consumed,
};
use crate::fingerprint_io::{
    ensure_feedback_dir, resolve_feedback_path_contract,
    resolve_functional_review_consumed_marker_path,
};
use crate::forge::{DefaultRun, Forge, SystemEnviron};
use crate::gate_policy_history::Gp;
use crate::git::{
    run_bytes, run_text, run_with_input, GitCommand, GitEnv, GitOutput, GitRunner, RunFailure,
    SystemGit,
};
use crate::git_state::{
    blob_mode_and_sha_at_commit, read_json_at_commit_or_empty, scoped_state_from, Scope,
};
use crate::git_transitions::{
    assert_index_clean_apart_from_state, head_sha, stage_state_for_commit, system_python_program,
};
use crate::git_transitions_5c_claims::load_config;
use crate::git_transitions_5d::discover_current_functional_checklist_evidence;
use crate::git_transitions_5f::promote_legacy_work_item;
use crate::git_transitions_5f_policy::{assert_human_acceptance_pr_approved, PrForge};
use crate::git_transitions_5g::{complete_work_item, ObligationSeams};
use crate::git_transitions_5g3::{satisfy_acceptance_gate, AcceptanceSeams};
use crate::linecache::{ShowWarning, StderrWarnings};
use crate::pure_state::acceptance::acceptance_satisfied_by_trailer;
use crate::pure_state::approval_basis::{
    mark_technical_approval_stale, validate_user_confirmation,
};
use crate::pure_state::completion::resolve_own_registry_completion_status;
use crate::pure_state::defaults::assert_default_admits_new_work_item;
use crate::pure_state::dispositions::write_finding_dispositions_record;
use crate::pure_state::findings::assert_finding_dispositions_recorded;
use crate::pure_state::gate_reach::milestone_complete_gate_reachable;
use crate::pure_state::policy_records::{
    create_remediation_child_work_item, mark_pr_key_applied, RemediationChild,
};
use crate::pyfmt::ops::{py_get, py_subscript};
use crate::pyfmt::os::{path_text, py_exists};
use crate::pyfmt::{py_str_value, py_strip, py_truthy};
use crate::step_cli::{refusal, refusal_with, Ctx, Done, Opt, StepDef, StepError};
use crate::step_txn::{commit_argv, with_locks};

type S<T> = Result<T, StepError>;

const ITEM: Opt = Opt::any("--work-item");
const REQUIRED_ITEM: Opt = Opt::required_any("--work-item");
const ATTRIBUTION: Opt = Opt::repeated("--attribution");
const CONFIRMATION: Opt = Opt::required_any("--confirmation");
const MILESTONE: &str = "docs/ACTIVE_MILESTONE.md";
const FUNCTIONAL: &str = "AWAITING_FUNCTIONAL_REVIEW";
const COMPLETE: &str = "MILESTONE_COMPLETE";

fn done(result: &'static str, fields: Vec<(&'static str, Value)>) -> Done {
    Done {
        result,
        fields,
        commit: None,
    }
}

fn git(ctx: &Ctx<'_>, argv: &[&str]) -> S<String> {
    Ok(run_text(
        ctx.seams.git,
        argv,
        &ctx.repo_root,
        GitEnv::Inherit,
    )?)
}

fn blob(ctx: &Ctx<'_>, path: &str) -> S<String> {
    Ok(py_strip(&git(ctx, &["git", "hash-object", "--", path])?).to_owned())
}

fn config(ctx: &Ctx<'_>) -> S<Value> {
    Ok(load_config(
        ctx.seams.git,
        &ctx.repo_root,
        Path::new(DEFAULT_CONFIG_PATH),
    )?)
}

fn legacy_adopt(ctx: &mut Ctx<'_>) -> S<Done> {
    let adopted = ctx.work_item()["phase"] == "LEGACY_READY";
    let state = if adopted {
        let path = artifacts_path_for_work_item(&ctx.work_item_id)?;
        with_locks(ctx.seams.git, ctx.seams.temp, &ctx.repo_root, None, |txn| {
            Ok(txn.publish(|state| {
                promote_legacy_work_item(
                    ctx.seams.git,
                    state,
                    &ctx.repo_root,
                    &json!(ctx.work_item_id),
                    ctx.opts
                        .get("--required-active-milestone-substring")
                        .unwrap(),
                    &path,
                    &json!(ctx.now),
                )
            })?)
        })?
    } else {
        ctx.state.clone()
    };
    let item = &state["work_items"][&ctx.work_item_id];
    Ok(done(
        if adopted { "adopted" } else { "skipped" },
        vec![
            ("adopted", json!(adopted)),
            (
                "governing_workflow_version",
                item["governing_workflow_version"].clone(),
            ),
            ("phase", item["phase"].clone()),
        ],
    ))
}

fn checklist_evidence(ctx: &Ctx<'_>) -> S<Option<(String, String)>> {
    let item = ctx.work_item();
    let base = py_subscript(item, "base_commit")?;
    Ok(discover_current_functional_checklist_evidence(
        ctx.seams.git,
        &ctx.repo_root,
        &json!(ctx.work_item_id),
        &py_str_value(base),
        "HEAD",
        &item["implementation_revision"],
    )?)
}

fn functional_evidence(ctx: &mut Ctx<'_>) -> S<Done> {
    let item = ctx.work_item();
    let phase = &item["phase"];
    if phase != FUNCTIONAL {
        return Err(refusal(
            "phase_not_awaiting_functional_review",
            format!(
                "{} is in {}; functional review requires {FUNCTIONAL}",
                ctx.work_item_id,
                py_str_value(phase),
            ),
        ));
    }
    let revision = &item["implementation_revision"];
    let Some((commit, recorded)) = checklist_evidence(ctx)? else {
        return Err(refusal(
            "no_checklist_evidence",
            format!(
                "no functional checklist evidence for {}/{}; run /prepare-functional-review",
                ctx.work_item_id,
                py_str_value(revision),
            ),
        ));
    };
    let live = blob(ctx, MILESTONE)?;
    if live != recorded {
        return Err(refusal_with(
            "checklist_blob_mismatch",
            "the functional checklist changed; rerun /prepare-functional-review",
            None,
            Some(json!({"recorded_blob": recorded, "live_blob": live})),
        ));
    }
    let approval = &item["technical_approval"];
    let approval_status = if py_truthy(approval) {
        py_get(approval, "status")?.cloned().unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    Ok(done(
        "evidence",
        vec![
            ("phase", phase.clone()),
            ("base_commit", item["base_commit"].clone()),
            ("implementation_revision", revision.clone()),
            ("evidence", json!({"commit_sha": commit, "blob": recorded})),
            ("live_blob", json!(live)),
            ("blob_matches", json!(true)),
            ("technical_approval_status", approval_status),
        ],
    ))
}

fn checklist_commit(ctx: &mut Ctx<'_>) -> S<Done> {
    let live = blob(ctx, MILESTONE)?;
    let revision = &ctx.work_item()["implementation_revision"];
    let evidence = checklist_evidence(ctx)?;
    let (mode, sha, commit) = if let Some((sha, _)) = evidence.filter(|(_, b)| *b == live) {
        ("reused", sha, None)
    } else {
        let unchanged = git(ctx, &["git", "rev-parse", &format!("HEAD:{MILESTONE}")])
            .is_ok_and(|at_head| py_strip(&at_head) == live);
        git(ctx, &["git", "add", "--", MILESTONE])?;
        let mut argv = commit_argv(
            &format!(
                "chore(workflow): functional checklist-commit {}",
                ctx.work_item_id
            ),
            &ctx.opts.all("--attribution"),
            &[
                format!(
                    "Workflow-Functional-Checklist: {}/{}/{live}",
                    ctx.work_item_id,
                    py_str_value(revision)
                ),
                format!("Workflow-Work-Item: {}", ctx.work_item_id),
            ],
        );
        if unchanged {
            argv.push("--allow-empty".into());
        }
        argv.extend(["--only".into(), "--".into(), MILESTONE.into()]);
        let sha = with_locks(ctx.seams.git, ctx.seams.temp, &ctx.repo_root, None, |txn| {
            Ok(txn.commit(&argv)?)
        })?;
        (
            if unchanged { "empty" } else { "created" },
            sha.clone(),
            Some(sha),
        )
    };
    let dir = ensure_feedback_dir(&ctx.repo_root, &ctx.work_item_id)?;
    let mut result = done(
        mode,
        vec![
            ("mode", json!(mode)),
            ("commit_sha", json!(sha)),
            ("blob", json!(live)),
            ("implementation_revision", revision.clone()),
            ("feedback_dir", json!(path_text(&dir))),
            (
                "functional_review_path",
                json!(path_text(&dir.join("FUNCTIONAL_REVIEW.md"))),
            ),
            (
                "next_steps",
                json!([
                    "/accept-milestone",
                    "/milestone-implement",
                    "/apply-functional-review"
                ]),
            ),
        ],
    );
    result.commit = commit;
    Ok(result)
}

fn findings(ctx: &Ctx<'_>) -> S<Value> {
    let paths = resolve_feedback_path_contract(&ctx.repo_root, &ctx.work_item_id)?;
    let path = paths["functional_review_path"]
        .as_str()
        .expect("feedback contract path");
    if !py_exists(&ctx.repo_root.join(path)) {
        return Err(refusal(
            "findings_missing",
            format!("no functional review findings at {path}"),
        ));
    }
    Ok(paths)
}

fn begin_apply(ctx: &mut Ctx<'_>) -> S<Done> {
    let item = ctx.work_item();
    if item["phase"] == COMPLETE {
        return Err(refusal(
            "work_item_terminal",
            format!("{} is already {COMPLETE}", ctx.work_item_id),
        ));
    }
    let config = config(ctx)?;
    let paths = findings(ctx)?;
    assert_functional_review_not_already_consumed(
        ctx.seams.git,
        &ctx.repo_root,
        &ctx.work_item_id,
    )?;
    Ok(done(
        "ready",
        vec![
            ("has_state_entry", json!(true)),
            ("phase", item["phase"].clone()),
            (
                "governing_workflow_version",
                item["governing_workflow_version"].clone(),
            ),
            ("feedback_dir", paths["feedback_dir"].clone()),
            (
                "functional_review_path",
                paths["functional_review_path"].clone(),
            ),
            ("findings_present", json!(true)),
            (
                "config_default_version",
                config["default_workflow_version"].clone(),
            ),
        ],
    ))
}

fn consume(ctx: &mut Ctx<'_>) -> S<Done> {
    ensure_feedback_dir(&ctx.repo_root, &ctx.work_item_id)?;
    findings(ctx)?;
    mark_functional_review_consumed(
        ctx.seams.git,
        ctx.seams.temp,
        &ctx.repo_root,
        &ctx.work_item_id,
    )?;
    let marker = resolve_functional_review_consumed_marker_path(&ctx.repo_root, &ctx.work_item_id)?;
    let bytes = std::fs::read_to_string(ctx.repo_root.join(&marker)).map_err(|error| {
        crate::pyfmt::os::oserror(&error, Some(&ctx.repo_root.join(&marker)), None)
    })?;
    Ok(done(
        "consumed",
        vec![
            ("marker_path", json!(path_text(&marker))),
            ("blob", json!(py_strip(&bytes))),
        ],
    ))
}

fn remediation_preflight(ctx: &mut Ctx<'_>) -> S<Done> {
    let governing = assert_default_admits_new_work_item(&config(ctx)?)?;
    Ok(done(
        "ready",
        vec![("governing_workflow_version", governing)],
    ))
}

fn create_child(ctx: &mut Ctx<'_>) -> S<Done> {
    let config = config(ctx)?;
    let parent = &ctx.work_item_id;
    let base = head_sha(ctx.seams.git, &ctx.repo_root)?;
    let plan = ctx.opts.get("--plan-path").unwrap();
    let mut child = String::new();
    let state = with_locks(ctx.seams.git, ctx.seams.temp, &ctx.repo_root, None, |txn| {
        Ok(txn.publish(|state| {
            // The transition allocates the id. Fill the derived path before publishing.
            let (mut new_state, id) = create_remediation_child_work_item(
                state,
                &config,
                &RemediationChild {
                    parent_work_item_id: parent,
                    plan_path: plan,
                    registry_path: "",
                    base_commit: &base,
                    now: &ctx.now,
                },
            )?;
            new_state["work_items"][&id]["registry_path"] =
                json!(format!("docs/ai-workflow/registry/{id}-registry.json"));
            if let Some(key) = ctx.opts.get("--applied-pr-key") {
                new_state = mark_pr_key_applied(&new_state, parent, key, &ctx.now)?.into_owned();
            }
            child = id;
            Ok(new_state)
        })?)
    })?;
    Ok(done(
        "created",
        vec![
            ("child_work_item_id", json!(child)),
            ("parent", json!(parent)),
            (
                "governing_workflow_version",
                state["work_items"][&child]["governing_workflow_version"].clone(),
            ),
        ],
    ))
}

fn mark_stale(ctx: &mut Ctx<'_>) -> S<Done> {
    let root = &ctx.repo_root;
    let seams = ctx.seams;
    let id = &ctx.work_item_id;
    with_locks(seams.git, seams.temp, root, None, |txn| {
        assert_index_clean_apart_from_state(seams.git, root)?;
        let state =
            txn.publish_for_commit(|state| mark_technical_approval_stale(state, id, &ctx.now))?;
        stage_state_for_commit(seams.git, root, &Scope::WorkItem(id.clone()))?;
        let staged = !git(ctx, &["git", "diff", "--cached", "--name-only"])?.is_empty();
        let commit = if staged {
            let mut argv = commit_argv(
                &format!("chore(workflow): gate mark-stale {id}"),
                &ctx.opts.all("--attribution"),
                &[],
            );
            argv.truncate(argv.len() - 2);
            Some(txn.commit(&argv)?)
        } else {
            None
        };
        Ok(Done {
            result: if staged { "stale" } else { "nothing_to_commit" },
            fields: vec![
                (
                    "state_revision",
                    state["work_items"][id]["state_revision"].clone(),
                ),
                ("committed", json!(staged)),
                ("commit_sha", json!(commit)),
            ],
            commit,
        })
    })
}

fn confirmation(ctx: &Ctx<'_>) -> S<()> {
    Ok(validate_user_confirmation(
        &json!(ctx.opts.get("--confirmation").unwrap()),
        &json!(ctx.work_item_id),
        &json!("acceptance"),
    )?)
}

fn is_child(item: &Value) -> bool {
    crate::pyfmt::py_truthy(&item["parent_work_item_id"])
}

fn backlog_preflight(ctx: &Ctx<'_>) -> S<Value> {
    if is_child(ctx.work_item()) {
        Ok(json!({"declared": false}))
    } else {
        cmd_preflight_accept(&ctx.repo_root, &ctx.work_item_id).map_err(backlog_error)
    }
}

fn backlog_error(error: crate::errors::WorkflowError) -> StepError {
    if error.class() != "BacklogError" {
        return error.into();
    }
    refusal_with(
        "BacklogError",
        error.message(),
        Some(crate::backlog_commands::code(&error).to_owned()),
        Some(json!({"next_step": crate::backlog_commands::next_step(&error)})),
    )
}

fn acceptance_error(error: crate::wferr::Error) -> StepError {
    if !crate::forge::is_forge_error(&error) {
        return error.into();
    }
    // Forge exceptions carry their code as a Python class attribute.
    let class = error.class_name();
    let mut code = String::new();
    for letter in class.strip_suffix("Error").unwrap_or(class).chars() {
        if letter.is_ascii_uppercase() && !code.is_empty() {
            code.push('_');
        }
        code.push(letter.to_ascii_lowercase());
    }
    if code == "forge" {
        code.push_str("_error");
    }
    refusal_with(class, error.message(), Some(code), None)
}

fn forge<'a>(ctx: &'a Ctx<'_>) -> Forge<'a> {
    Forge {
        git: ctx.seams.git,
        temp: ctx.seams.temp,
        environ: &SystemEnviron,
    }
}

fn pr_forge<'a>(forge: &'a Forge<'a>) -> PrForge<'a> {
    PrForge {
        forge,
        run: &DefaultRun,
        resolve: None,
    }
}

fn obligations<'a>(
    ctx: &'a Ctx<'_>,
    python: &'a dyn crate::git::GitRunner,
    warn: &'a dyn ShowWarning,
) -> ObligationSeams<'a> {
    ObligationSeams {
        git: ctx.seams.git,
        python,
        temp: ctx.seams.temp,
        warn,
    }
}

fn accept_preflight(ctx: &mut Ctx<'_>) -> S<Done> {
    let item = ctx.work_item();
    let phase = &item["phase"];
    let id = &ctx.work_item_id;
    if phase == COMPLETE {
        return Err(refusal_with(
            "CompletionPhaseNotReachableError",
            format!("{id} is already {COMPLETE}"),
            Some("work_item_terminal".into()),
            None,
        ));
    }
    confirmation(ctx)?;
    let (terminal, outstanding) =
        resolve_own_registry_completion_status(ctx.seams.git, &ctx.repo_root, item)?;
    if milestone_complete_gate_reachable(phase, &json!(terminal)) != true {
        return Err(refusal_with("CompletionPhaseNotReachableError", format!(
            "the phase is {}; the acceptance stage needs AWAITING_FUNCTIONAL_REVIEW or AWAITING_USER_ACCEPTANCE",
            py_str_value(phase),
        ), Some("phase_not_reachable".into()),
            Some(json!({"phase": phase, "outstanding_checkpoint_id": outstanding}))));
    }
    assert_finding_dispositions_recorded(&path_text(&ctx.repo_root), &ctx.state, &json!(id))?;
    let backlog = backlog_preflight(ctx)?;
    let forge = forge(ctx);
    let pr = assert_human_acceptance_pr_approved(
        Gp::new(ctx.seams.git, ctx.seams.cache),
        ctx.seams.temp,
        ctx.acceptance_forge.unwrap_or_else(|| pr_forge(&forge)),
        &ctx.repo_root,
        &json!(id),
        &json!(ctx.now),
        &Value::Null,
    )
    .map_err(acceptance_error)?;
    Ok(done(
        "ready",
        vec![
            ("ready", json!(true)),
            ("is_remediation_child", json!(is_child(item))),
            ("backlog", backlog),
            ("pr_approved", json!(pr)),
        ],
    ))
}

fn accept_complete(ctx: &mut Ctx<'_>) -> S<Done> {
    confirmation(ctx)?;
    let python = SystemGit::with_program(system_python_program());
    let warn = StderrWarnings::for_process();
    let seams = obligations(ctx, &python, &warn);
    let mut reset = false;
    let state = with_locks(ctx.seams.git, ctx.seams.temp, &ctx.repo_root, None, |txn| {
        Ok(txn.publish(|state| {
            let completed =
                complete_work_item(seams, state, &ctx.work_item_id, &ctx.now, &ctx.repo_root)?;
            reset = state["active_work_item_id"] == ctx.work_item_id;
            Ok(completed)
        })?)
    })?;
    Ok(done(
        "completed",
        vec![
            ("phase", json!(COMPLETE)),
            (
                "is_remediation_child",
                json!(is_child(&state["work_items"][&ctx.work_item_id])),
            ),
            ("active_work_item_reset", json!(reset)),
        ],
    ))
}

fn gate_satisfy(ctx: &mut Ctx<'_>) -> S<Done> {
    if ctx.opts.get("--stage") == Some("implementation") {
        let pilot = crate::step_a2a::STEPS
            .iter()
            .find(|step| step.noun == "gate" && step.verb == "satisfy")
            .expect("A2a owns implementation-stage satisfaction");
        return (pilot.run)(ctx);
    }
    backlog_preflight(ctx)?;
    let forge = forge(ctx);
    let python = SystemGit::with_program(system_python_program());
    let warn = StderrWarnings::for_process();
    let settled = satisfy_acceptance_gate(
        AcceptanceSeams {
            cx: Gp::new(ctx.seams.git, ctx.seams.cache),
            temp: ctx.seams.temp,
            pr: ctx.acceptance_forge.unwrap_or_else(|| pr_forge(&forge)),
            obligations: obligations(ctx, &python, &warn),
        },
        &ctx.repo_root,
        &ctx.work_item_id,
        &ctx.now,
        &Value::Null,
    )
    .map_err(acceptance_error)?;
    Ok(done(
        "satisfied",
        vec![
            ("stage", json!("acceptance")),
            ("record", settled["record"].clone()),
            ("trailer", settled["trailer"].clone()),
        ],
    ))
}

/// A failed completion commit can already have staged the exact scoped state.
fn stage_completion(ctx: &Ctx<'_>, head: &Value, scope: &Scope) -> S<()> {
    let path = DEFAULT_STATE_PATH;
    if !head.is_object() || head.as_object().is_some_and(|obj| obj.is_empty()) {
        return Ok(stage_state_for_commit(
            ctx.seams.git,
            &ctx.repo_root,
            scope,
        )?);
    }
    let mut expected = scoped_state_from(head, &ctx.state, scope)?;
    let clears_active = head["active_work_item_id"] == ctx.work_item_id
        && ctx.state.get("active_work_item_id") == Some(&Value::Null);
    if clears_active {
        expected["active_work_item_id"] = Value::Null;
    }
    let staged = git(ctx, &["git", "show", &format!(":{path}")]);
    if staged.as_ref().is_ok_and(|text| {
        crate::pyjson::loads(text).is_ok_and(|value| crate::pyfmt::py_eq(&value, &expected))
    }) {
        return Ok(());
    }
    if !clears_active {
        return Ok(stage_state_for_commit(
            ctx.seams.git,
            &ctx.repo_root,
            scope,
        )?);
    }
    if !git(
        ctx,
        &["git", "diff", "--name-only", "--cached", "HEAD", "--", path],
    )?
    .is_empty()
    {
        return Err(refusal("DirtyIndexBeforeStagingError", format!(
            "{path} is already staged and differs from HEAD before scoped staging ran -- resolve or unstage it first"
        )));
    }
    // The active pointer cleared by completion belongs to this item, alongside its own entry.
    if crate::pyfmt::py_eq(&expected, &ctx.state) {
        git(ctx, &["git", "add", "--", path])?;
        return Ok(());
    }
    let mode = blob_mode_and_sha_at_commit(ctx.seams.git, &ctx.repo_root, "HEAD", path)?
        .map_or_else(|| "100644".to_owned(), |(mode, _)| mode);
    let bytes = crate::json::canonical_state_bytes(&expected)
        .map_err(|error| crate::errors::WorkflowError::from_json_error(&error))?;
    let sha = run_with_input(
        ctx.seams.git,
        &["git", "hash-object", "-w", "--stdin"],
        &ctx.repo_root,
        &bytes,
    )?;
    git(
        ctx,
        &[
            "git",
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("{mode},{},{path}", py_strip(&sha)),
        ],
    )?;
    Ok(())
}

struct CompletionIndex<'a> {
    git: &'a dyn GitRunner,
    index: &'a Path,
}

impl GitRunner for CompletionIndex<'_> {
    fn run(&self, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
        let mut cmd = cmd.clone();
        cmd.env_set
            .push(("GIT_INDEX_FILE".into(), path_text(self.index)));
        self.git.run(&cmd)
    }
}

fn commit_completion(ctx: &Ctx<'_>, paths: &[String], argv: &[String]) -> S<String> {
    let root = &ctx.repo_root;
    let index = git(
        ctx,
        &[
            "git",
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "index",
        ],
    )?;
    let index = Path::new(index.strip_suffix('\n').unwrap_or(&index));
    let (temporary, file) = ctx
        .seams
        .temp
        .make_file(index.parent(), ".accept-finish-", ".index")
        .map_err(|error| crate::pyfmt::os::oserror(&error, None, None))?;
    drop(file);
    let result = (|| {
        // Start from the staged blobs, including the scoped state. Hooks see only the
        // completion index, and a failed commit leaves the real index available for retry.
        std::fs::copy(index, &temporary)
            .map_err(|error| crate::pyfmt::os::oserror(&error, Some(index), Some(&temporary)))?;
        let git = CompletionIndex {
            git: ctx.seams.git,
            index: &temporary,
        };
        let diff_args = [
            "git",
            "--literal-pathspecs",
            "diff",
            "--cached",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "--ignore-submodules=none",
            "-z",
            "--",
        ];
        let diff = |args: &[&str]| run_bytes(&git, args, root, GitEnv::LiteralPathspec, None);
        let mut scoped_args = diff_args.to_vec();
        scoped_args.extend(paths.iter().map(String::as_str));
        let scoped = diff(&scoped_args)?;
        if diff(&diff_args)? != scoped {
            let source = match head_sha(&git, root) {
                Ok(head) => head,
                Err(_) => py_strip(&run_with_input(
                    &git,
                    &["git", "hash-object", "-t", "tree", "-w", "--stdin"],
                    root,
                    b"",
                )?)
                .to_owned(),
            };
            let excluded: Vec<_> = paths
                .iter()
                .map(|path| format!(":(exclude,literal){path}"))
                .collect();
            let mut restore = vec![
                "git",
                "--no-literal-pathspecs",
                "restore",
                "--source",
                &source,
                "--staged",
                "--ignore-skip-worktree-bits",
                "--",
                ".",
            ];
            restore.extend(excluded.iter().map(String::as_str));
            run_text(&git, &restore, root, GitEnv::LiteralPathspec)?;
            if diff(&diff_args)? != scoped {
                return Err(crate::errors::WorkflowError::builtin(
                    "RuntimeError",
                    "could not isolate staged acceptance completion paths",
                )
                .into());
            }
        }
        with_locks(
            &git,
            ctx.seams.temp,
            root,
            None,
            |txn| Ok(txn.commit(argv)?),
        )
    })();
    let _ = std::fs::remove_file(temporary);
    result
}

fn accept_finish(ctx: &mut Ctx<'_>) -> S<Done> {
    let root = &ctx.repo_root;
    let id = &ctx.work_item_id;
    let scope = Scope::WorkItem(id.clone());
    let head = read_json_at_commit_or_empty(ctx.seams.git, root, "HEAD", DEFAULT_STATE_PATH)?;
    if ctx.work_item()["phase"] != COMPLETE || {
        let empty = Value::Object(Default::default());
        let items = py_get(&head, "work_items")?.unwrap_or(&empty);
        let item = py_get(items, id)?.unwrap_or(&empty);
        py_get(item, "phase")?.is_some_and(|phase| phase == COMPLETE)
    } {
        return Err(refusal(
            "NoPendingAcceptance",
            format!("{id} has no uncommitted {COMPLETE} transition"),
        ));
    }
    let mut trailers = vec![format!("Workflow-Work-Item: {id}")];
    if ctx.opts.get("--policy") == Some("true") {
        let trailer = acceptance_satisfied_by_trailer(&ctx.work_item()["acceptance_satisfaction"])?;
        trailers.push(format!("Workflow-Gate-Satisfied-By: {trailer}"));
    }
    let backlog = if is_child(ctx.work_item()) {
        json!({"declared": false})
    } else {
        let seams = BacklogSeams {
            temp: ctx.seams.temp,
            run_generator: &|program, cmd| SystemGit::with_program(program).run(cmd),
        };
        cmd_accept(&seams, root, id, ctx.opts.get("--release")).map_err(backlog_error)?
    };
    let mut paths = ctx.opts.all("--stage-path");
    paths.extend(
        write_finding_dispositions_record(&path_text(root), &ctx.state, &json!(id))?
            .iter()
            .map(|p| path_text(p)),
    );
    if let Some(paths_from_backlog) = backlog["paths"].as_array() {
        paths.extend(
            paths_from_backlog
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned),
        );
    }
    paths.retain(|p| p != DEFAULT_STATE_PATH);
    paths.sort();
    paths.dedup();

    let argv = commit_argv(
        &format!("chore(workflow): accept finish {id}"),
        &ctx.opts.all("--attribution"),
        &trailers,
    );
    if !paths.is_empty() {
        let mut add = vec!["git", "--literal-pathspecs", "add", "--"];
        add.extend(paths.iter().map(String::as_str));
        git(ctx, &add)?;
    }
    stage_completion(ctx, &head, &scope)?;
    paths.insert(0, DEFAULT_STATE_PATH.into());
    let sha = commit_completion(ctx, &paths, &argv)?;
    Ok(Done {
        result: "finished",
        fields: vec![
            ("commit_sha", json!(sha)),
            ("paths", json!(paths)),
            ("backlog", backlog),
        ],
        commit: Some(sha),
    })
}

pub static STEPS: [StepDef; 12] = [
    StepDef {
        noun: "legacy",
        verb: "adopt",
        options: &[
            ITEM,
            Opt::required_any("--required-active-milestone-substring"),
        ],
        item: true,
        run: legacy_adopt,
    },
    StepDef {
        noun: "functional",
        verb: "evidence",
        options: &[ITEM],
        item: true,
        run: functional_evidence,
    },
    StepDef {
        noun: "functional",
        verb: "checklist-commit",
        options: &[ITEM, ATTRIBUTION],
        item: true,
        run: checklist_commit,
    },
    StepDef {
        noun: "functional",
        verb: "begin-apply",
        options: &[ITEM],
        item: true,
        run: begin_apply,
    },
    StepDef {
        noun: "functional",
        verb: "consume",
        options: &[ITEM],
        item: true,
        run: consume,
    },
    StepDef {
        noun: "remediation",
        verb: "preflight",
        options: &[],
        item: false,
        run: remediation_preflight,
    },
    StepDef {
        noun: "remediation",
        verb: "create-child",
        options: &[
            ITEM,
            Opt::any("--parent"),
            Opt::required_any("--plan-path"),
            Opt::any("--applied-pr-key"),
        ],
        item: true,
        run: create_child,
    },
    StepDef {
        noun: "gate",
        verb: "mark-stale",
        options: &[ITEM, ATTRIBUTION],
        item: true,
        run: mark_stale,
    },
    StepDef {
        noun: "accept",
        verb: "preflight",
        options: &[REQUIRED_ITEM, CONFIRMATION],
        item: true,
        run: accept_preflight,
    },
    StepDef {
        noun: "accept",
        verb: "complete",
        options: &[REQUIRED_ITEM, CONFIRMATION],
        item: true,
        run: accept_complete,
    },
    StepDef {
        noun: "gate",
        verb: "satisfy",
        options: &[
            ITEM,
            Opt::required("--stage", &["implementation", "acceptance"]),
            ATTRIBUTION,
        ],
        item: true,
        run: gate_satisfy,
    },
    StepDef {
        noun: "accept",
        verb: "finish",
        options: &[
            REQUIRED_ITEM,
            Opt::choice("--policy", &["true", "false"]),
            Opt::any("--release"),
            Opt::repeated("--stage-path"),
            ATTRIBUTION,
        ],
        item: true,
        run: accept_finish,
    },
];

#[cfg(test)]
pub(crate) const OVERRIDE: (&str, &str) = ("gate", "satisfy");

/// Run the ordinary step dispatcher with the canned forge used by parity fixtures.
#[doc(hidden)]
pub fn run_forge_fixture(
    args: Vec<std::ffi::OsString>,
    cwd: Option<&Path>,
    fixture: Value,
) -> crate::step_cli::StepOutcome {
    let git = SystemGit::default();
    let temp = crate::temp::SystemTempRoot;
    let cache = crate::gate_policy_history::GpCache::new();
    let forge = Forge {
        git: &git,
        temp: &temp,
        environ: &SystemEnviron,
    };
    let run = crate::git_transitions_5f_ops::Canned {
        spec: fixture["run"]
            .as_object()
            .expect("canned forge response")
            .clone(),
        seen: Default::default(),
    };
    let resolve = |_: &Path| {
        Ok(crate::forge::GhLocation {
            path: fixture["resolve"]["path"]
                .as_str()
                .expect("canned forge path")
                .to_owned(),
            sha256: fixture["resolve"]["sha256"]
                .as_str()
                .expect("canned forge digest")
                .to_owned(),
        })
    };
    crate::step_cli::run_with_acceptance_forge(
        &crate::step_cli::StepSeams {
            git: &git,
            temp: &temp,
            clock: &crate::clock::SystemClock,
            cache: &cache,
        },
        args,
        cwd,
        Some(PrForge {
            forge: &forge,
            run: &run,
            resolve: Some(&resolve),
        }),
    )
}
