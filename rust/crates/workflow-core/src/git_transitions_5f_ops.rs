//! The parity shim's ops for step 5f (`git.<function>`): one op per ported function of
//! [`crate::git_transitions_5f`] and [`crate::git_transitions_5f_policy`], taking the JSON
//! arguments of the Python wrappers `g5f_*` in `rust/parity/adapters/parity_wrappers.py` and
//! returning the frame they would print.
//!
//! Every op runs the case's `setup` steps (those of 5b), then answers `{"result"}` or
//! `{"raised"}` plus the exception's `evidence` and `errors`; the staging and commit ops add the
//! index (`git ls-files -s`) and `HEAD` afterwards (`observe`). Temp names come from a
//! `FixedRootTemp`. The forge ops take a canned `run` and a canned `resolve`; both are required,
//! so no case reaches a real `gh`. The floor command's clock is a `FixedClock` at the wrappers'
//! `G5F_CLOCK`. With `PARITY_KEY_ORDER` set the result and the exception's evidence are their
//! `json.dumps(indent=2)` text (the cases that pin the key order of the dicts the functions build).

use std::cell::RefCell;
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::clock::FixedClock;
use crate::errors::Attr;
use crate::forge::{GhLocation, GhRunner};
use crate::gate_policy_history::{Gp, GpCache};
use crate::git::Timeout;
use crate::git::{GitRunner, SystemGit};
use crate::git_transitions_5b_ops::{run_setup, KW};
use crate::git_transitions_5e_lifecycle::sv;
use crate::git_transitions_5f as f;
use crate::git_transitions_5f_policy as p;
use crate::parity_ops::{bad, Args, BadRequest, Frame};
use crate::temp::FixedRootTemp;
use crate::wferr::Error;

/// The wrappers' `G5F_CLOCK`.
const G5F_CLOCK: &str = "2026-02-03T04:05:06Z";

fn git_text(git: &dyn GitRunner, root: &str, args: &[&str]) -> Option<String> {
    let out = crate::git::probe(git, Path::new(root), args).ok()?;
    if out.status != 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `_g5f_frame`: the result or the failure, then the observation.
pub(crate) fn g5f_frame(
    git: &dyn GitRunner,
    root: &str,
    result: Result<Value, Error>,
    observe: bool,
    extra: Option<Map<String, Value>>,
) -> Frame {
    let mut m = Map::new();
    match result {
        Ok(v) if std::env::var_os("PARITY_KEY_ORDER").is_some() => {
            let text = crate::pyfmt::dumps::dumps_indent2(&v).unwrap_or_default();
            m.insert("result".into(), Value::String(text));
        }
        Ok(v) => {
            m.insert("result".into(), v);
        }
        Err(e) => {
            m.insert(
                "raised".into(),
                Value::String(format!("{}: {}", e.class_name(), e.message())),
            );
            if let Error::Workflow(w) = &e {
                if let Some(Attr::Json(evidence)) = w.attr("evidence") {
                    let shown = if std::env::var_os("PARITY_KEY_ORDER").is_some() {
                        Value::String(
                            crate::pyfmt::dumps::dumps_indent2(evidence).unwrap_or_default(),
                        )
                    } else {
                        evidence.clone()
                    };
                    m.insert("evidence".into(), shown);
                }
                if let Some(Attr::StrList(errors)) = w.attr("errors") {
                    m.insert("errors".into(), json!(errors));
                }
            }
        }
    }
    if observe {
        m.insert(
            "index".into(),
            git_text(git, root, &["ls-files", "-s"]).map_or(Value::Null, Value::String),
        );
        m.insert(
            "head".into(),
            git_text(git, root, &["rev-parse", "--verify", "-q", "HEAD"])
                .map_or(Value::Null, |h| sv(h.trim())),
        );
    }
    if let Some(extra) = extra {
        m.extend(extra);
    }
    Frame::Json(Value::Object(m))
}

/// The canned `run` of the forge ops (the wrappers' `_g5f_forge`): `fails` refuses the first
/// call, `stdout` answers it; a later call (the owner-type query) refuses with `owner_fails`,
/// else answers `owner_stdout`, else `stdout`. Every call is recorded.
pub(crate) struct Canned {
    pub(crate) spec: Map<String, Value>,
    pub(crate) seen: RefCell<Vec<Value>>,
}

impl GhRunner for Canned {
    fn run(&self, argv: &[Value], timeout: Timeout) -> Result<String, Error> {
        let timeout = match timeout {
            Timeout::Int(n) => json!(n),
            Timeout::Float(f) => json!(f),
        };
        let first = self.seen.borrow().is_empty();
        self.seen
            .borrow_mut()
            .push(json!({"argv": argv, "timeout": timeout}));
        let text = |k: &str| self.spec.get(k).and_then(Value::as_str).map(str::to_owned);
        let unavailable = |m: String| Err(Error::workflow("ForgeUnavailableError", m));
        if first {
            if let Some(m) = text("fails") {
                return unavailable(m);
            }
            return Ok(text("stdout").unwrap_or_default());
        }
        if let Some(m) = text("owner_fails") {
            return unavailable(m);
        }
        Ok(text("owner_stdout")
            .or_else(|| text("stdout"))
            .unwrap_or_default())
    }
}

fn plan_arg(v: &Value) -> Result<crate::fingerprint_git::PlanApprovalCommitPlan, BadRequest> {
    let m = v
        .as_object()
        .ok_or_else(|| BadRequest("plan must be an object".into()))?;
    let list = |k: &str| -> Vec<Value> {
        m.get(k)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let opt = |k: &str| m.get(k).and_then(Value::as_str).map(str::to_owned);
    Ok(crate::fingerprint_git::PlanApprovalCommitPlan {
        paths: list("paths"),
        artifacts_declaration_path: opt("artifacts_declaration_path"),
        artifacts_declaration_sha256: opt("artifacts_declaration_sha256"),
        protected_paths: list("protected_paths"),
        removal_paths: list("removal_paths")
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
    })
}

/// Runs one 5f op. `Ok(None)` is an unknown op (the caller tries the next module).
pub fn dispatch(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadRequest> {
    let Some(name) = op.strip_prefix("git.") else {
        return crate::state_io_ops::dispatch(op, args, kwargs);
    };
    let git = SystemGit::default();
    let a = Args { op, args, kwargs };
    let cache = GpCache::new();
    let cx = Gp::new(&git, &cache);
    let tmp = FixedRootTemp::new(".");
    let head_arg = |i: usize| -> Result<&str, BadRequest> {
        match a.opt(i, "head") {
            None => Ok("HEAD"),
            Some(_) => a.string(i, "head"),
        }
    };
    let state_path = |i: usize| -> Result<&str, BadRequest> {
        match a.opt(i, "state_path") {
            None | Some(Value::Null) => Ok(crate::constants::DEFAULT_STATE_PATH),
            Some(_) => a.string(i, "state_path"),
        }
    };
    let frame = |root: &str, r: Result<Value, Error>, observe: bool| {
        g5f_frame(&git, root, r, observe, None)
    };
    let fr = match name {
        "load_pre_amendment_snapshot" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            frame(
                r,
                f::load_pre_amendment_snapshot(
                    &git,
                    Path::new(r),
                    a.raw(1, "work_item_id")?,
                    a.raw(2, "plan_path")?,
                    a.raw(3, "registry_path")?,
                    a.raw(4, "entry")?,
                )
                .map(|(text, registry)| Value::Array(vec![Value::String(text), registry])),
                false,
            )
        }
        "prove_plan_approval_index_closure" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let out =
                f::prove_plan_approval_index_closure(&git, Path::new(r), a.raw(1, "journal")?);
            frame(r, out.map(Value::String), true)
        }
        "stage_plan_approval_commit_paths" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let paths = match a.raw(1, "paths")? {
                Value::Array(items) => items.clone(),
                _ => return bad("paths must be a list"),
            };
            let out = f::stage_plan_approval_commit_paths(&git, Path::new(r), &paths);
            frame(r, out.map(|()| Value::Null), true)
        }
        "plan_approval_member_bytes" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let path = crate::pyfmt::os::py_join(Path::new(r), Path::new(a.string(1, "path")?));
            let out = f::plan_approval_member_bytes(&path).map(|b| match b {
                None => Value::Null,
                Some(bytes) => Value::String(bytes.iter().map(|&c| c as char).collect()),
            });
            frame(r, out, false)
        }
        "assert_plan_approval_members_fresh" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let id = a.raw(1, "work_item_id")?;
            let out = (|| -> Result<Value, Error> {
                let plan = match a.raw(2, "plan") {
                    Ok(Value::String(s)) if s == "@live" => {
                        crate::fingerprint_git::resolve_plan_stage_approval_commit_paths(
                            &git,
                            Path::new(r),
                            f::vid(id)?,
                            crate::constants::DEFAULT_STATE_PATH,
                        )?
                    }
                    Ok(v) => plan_arg(v).map_err(|e| Error::builtin("ValueError", e.0))?,
                    Err(e) => return Err(Error::builtin("ValueError", e.0)),
                };
                f::assert_plan_approval_members_fresh(&git, Path::new(r), id, &plan)
                    .map(|()| Value::Null)
            })();
            frame(r, out, false)
        }
        "resolve_fresh_plan_approval_members" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let sp = state_path(2)?;
            let out = f::resolve_fresh_plan_approval_members(
                &git,
                Path::new(r),
                a.raw(1, "work_item_id")?,
                sp,
            );
            frame(r, out.map(|p| f::plan_value(&p)), false)
        }
        "assert_plan_approval_member_set_unchanged" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let sp = state_path(2)?;
            let out = f::assert_plan_approval_member_set_unchanged(
                &git,
                Path::new(r),
                a.raw(1, "journal")?,
                sp,
            );
            frame(r, out.map(|p| f::plan_value(&p)), false)
        }
        "stage_plan_approval_members" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let held = match a.opt(3, "resolution_held") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v),
            };
            let out = f::stage_plan_approval_members(
                &git,
                Path::new(r),
                a.raw(1, "journal")?,
                a.string(2, "mode")?,
                held,
            );
            frame(r, out.map(|()| Value::Null), true)
        }
        "implementing_entry_status"
        | "implementing_entry_reachable"
        | "verify_implementation_provenance_interval"
        | "implementation_provenance_interval_reachable"
        | "resolve_bundle_generation_outcome"
        | "verify_implementation_provenance_recovery" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let root = Path::new(r);
            let (wi, base) = (a.raw(1, "work_item")?, a.raw(2, "base_commit")?);
            let head = head_arg(3)?;
            let out = match name {
                "implementing_entry_status" => {
                    f::implementing_entry_status(&git, root, wi, base, head)
                }
                "implementing_entry_reachable" => {
                    f::implementing_entry_reachable(&git, root, wi, base, head).map(Value::Bool)
                }
                "verify_implementation_provenance_interval" => {
                    f::verify_implementation_provenance_interval(&git, root, wi, base, head)
                        .map(Value::String)
                }
                "implementation_provenance_interval_reachable" => {
                    f::implementation_provenance_interval_reachable(&git, root, wi, base, head)
                        .map(Value::Bool)
                }
                "resolve_bundle_generation_outcome" => f::resolve_bundle_generation_outcome(
                    &git, root, wi, base, head,
                )
                .map(|(outcome, t)| {
                    Value::Array(vec![sv(outcome), t.map_or(Value::Null, Value::String)])
                }),
                _ => f::verify_implementation_provenance_recovery(&git, root, wi, base, head)
                    .map(Value::String),
            };
            frame(r, out, false)
        }
        "promote_legacy_work_item" => {
            let r = a.string(1, "repo_root")?;
            run_setup(&git, &a, r)?;
            let out = f::promote_legacy_work_item(
                &git,
                a.raw(0, "state")?,
                Path::new(r),
                a.raw(2, "work_item_id")?,
                a.string(3, "required_active_milestone_substring")?,
                a.string(4, "artifacts_path")?,
                a.raw(5, "now")?,
            );
            frame(r, out, false)
        }
        "ingest_feedback_only_verdict" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let out = f::ingest_feedback_only_verdict(
                Path::new(r),
                &tmp,
                a.string(1, "work_item_id")?,
                a.string(2, "stage")?,
                a.string(3, "verdict_text")?,
                a.raw(4, "parsed")?,
            );
            frame(r, out, false)
        }
        "validate_gate_policy_adoption_commit" | "validate_gate_policy_floor_commit" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let commit = a.string(1, "commit")?;
            let out = if name == "validate_gate_policy_adoption_commit" {
                p::validate_gate_policy_adoption_commit(cx, Path::new(r), commit)
            } else {
                p::validate_gate_policy_floor_commit(cx, Path::new(r), commit)
            };
            frame(r, out.map(|()| Value::Null), false)
        }
        "commit_gate_policy_floor" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let out = p::commit_gate_policy_floor(cx, &tmp, Path::new(r), a.raw(1, "now")?);
            frame(r, out.map(|c| c.map_or(Value::Null, Value::String)), true)
        }
        "commit_pending_gate_policy_floor" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let out = p::commit_pending_gate_policy_floor(cx, Path::new(r));
            frame(r, out.map(|c| c.map_or(Value::Null, Value::String)), true)
        }
        "gate_policy_adoption_preview" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            frame(r, p::gate_policy_adoption_preview(cx, Path::new(r)), false)
        }
        "query_and_store_pr_fact" | "assert_human_acceptance_pr_approved" | "begin_pr_review" => {
            let r = a.string(0, "repo_root")?;
            let spec = match a.opt(KW, "run") {
                Some(Value::Object(m)) => m.clone(),
                _ => return bad("a g5f forge case cans both run and resolve"),
            };
            let location = match a.opt(KW, "resolve") {
                Some(Value::Object(m)) => GhLocation {
                    path: m
                        .get("path")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    sha256: m
                        .get("sha256")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                },
                _ => return bad("a g5f forge case cans both run and resolve"),
            };
            run_setup(&git, &a, r)?;
            let canned = Canned {
                spec,
                seen: RefCell::new(Vec::new()),
            };
            let resolve = move |_: &Path| -> Result<GhLocation, Error> { Ok(location.clone()) };
            let environ = crate::forge::SystemEnviron;
            let forge = crate::forge::Forge {
                git: &git,
                temp: &tmp,
                environ: &environ,
            };
            let pr = p::PrForge {
                forge: &forge,
                run: &canned,
                resolve: Some(&resolve),
            };
            let (id, now) = (a.raw(1, "work_item_id")?, a.raw(2, "now")?);
            let run_ref = a.opt(3, "run_ref").unwrap_or(&Value::Null);
            let root = Path::new(r);
            let out = match name {
                "query_and_store_pr_fact" => {
                    p::query_and_store_pr_fact(cx, &tmp, pr, root, id, now, run_ref)
                }
                "assert_human_acceptance_pr_approved" => {
                    p::assert_human_acceptance_pr_approved(cx, &tmp, pr, root, id, now, run_ref)
                        .map(|o| o.map_or(Value::Null, Value::Array))
                }
                _ => p::begin_pr_review(cx, &tmp, pr, root, id, now, run_ref),
            };
            let mut extra = Map::new();
            extra.insert("runs".into(), Value::Array(canned.seen.borrow().clone()));
            g5f_frame(&git, r, out, false, Some(extra))
        }
        "commit_gate_policy_floor_cli" => {
            run_setup(&git, &a, ".")?;
            let clock = FixedClock::from_stamp(G5F_CLOCK).expect("a valid stamp");
            let now = match a.opt(1, "now") {
                None | Some(Value::Null) => None,
                Some(_) => Some(a.string(1, "now")?),
            };
            let cwd = std::env::current_dir().map_err(|e| BadRequest(e.to_string()))?;
            let out = p::commit_gate_policy_floor_cli(
                cx,
                &tmp,
                &clock,
                &cwd,
                a.raw(0, "work_item_id")?,
                now,
            )
            .map(|(code, stdout)| json!({"code": code, "stdout": stdout}));
            frame(".", out, true)
        }
        "plan_approval_gate_status" | "technical_approval_gate_status" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let (state, id) = (a.raw(1, "state")?, a.raw(2, "work_item_id")?);
            let out = if name == "plan_approval_gate_status" {
                p::plan_approval_gate_status(&git, &tmp, Path::new(r), state, id)
            } else {
                p::technical_approval_gate_status(&git, Path::new(r), state, id)
            };
            frame(r, out, false)
        }
        "plan_approval_gate_reachable" => {
            let out = p::plan_approval_gate_reachable(
                a.raw(0, "latest_round_status")?,
                a.raw(1, "governing_workflow_version")?,
                a.raw(2, "plan_review_stages")?,
                a.raw(3, "current_review_content_id")?,
            );
            frame(".", out.map(Value::Bool), false)
        }
        _ => return crate::git_transitions_5g_ops::dispatch(op, args, kwargs),
    };
    Ok(Some(fr))
}
