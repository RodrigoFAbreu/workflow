//! The parity shim's ops for step 5d (`git.<function>`): one op per ported function of
//! [`crate::git_transitions_5d`], taking the JSON arguments of the Python wrappers `g5d_*` in
//! `rust/parity/adapters/parity_wrappers.py` and returning the frame they would print.
//!
//! The setup steps, the claims listing and the exception frames are those of the 5b ops; this
//! module adds two setup steps (`publish_guard`, which publishes a guard body the way
//! `_publish_guard` does so this process holds its lock, and `hold_flock`, which starts a child
//! process holding an exclusive `flock` on a file until the op returns). Temp names come from a
//! `FixedRootTemp` (the counter `00000001`, ..., as the wrappers patch
//! `tempfile._get_candidate_names`), random ids from the system source (the cases declare the
//! `uuid-hex` normalizer on the lease ids).

use std::path::Path;
use std::sync::Mutex;

use serde_json::{Map, Value};

use crate::errors::Attr;
use crate::git::{GitRunner, SystemGit};
use crate::git_transitions_5b as b;
use crate::git_transitions_5b::PathClasses;
use crate::git_transitions_5b_ops::{
    claims_listing, evidence_frame, exception_frame, run_setup, subst, KW,
};
use crate::git_transitions_5c_claims as c;
use crate::git_transitions_5d as d;
use crate::ids::SystemIds;
use crate::parity_ops::{bad, frame, null, Args, BadRequest, Frame};
use crate::temp::FixedRootTemp;
use crate::wferr::Error;

static CHILDREN: Mutex<Vec<std::process::Child>> = Mutex::new(Vec::new());

fn object(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn held_value() -> Value {
    Value::Array(
        crate::state_io::held_primitives()
            .into_iter()
            .map(|(p, id)| Value::Array(vec![Value::String(p), Value::String(id)]))
            .collect(),
    )
}

fn str_value(s: &str) -> Value {
    Value::String(s.to_owned())
}

/// `{"result": value, "claims": listing, "held": primitives}`: a writing function's effect.
fn probe_value(root: &str, result: Result<Value, Error>) -> Frame {
    frame(result, |v| {
        Frame::Json(object(vec![
            ("result", v),
            ("claims", claims_listing(root)),
            ("held", held_value()),
        ]))
    })
}

/// `probe_value`, except that an error answers `{"raised", "claims"}`, and `"evidence"` when it
/// carries any: the claims directory lies under `.git`, so the listing is what shows whether the
/// temp file of a failed replace was removed (the wrapper `_witness_frame` builds the same frame).
fn probe_witness(root: &str, result: Result<Value, Error>) -> Frame {
    match result {
        Ok(v) => probe_value(root, Ok(v)),
        Err(e) => {
            let mut m = Map::new();
            m.insert("raised".into(), Value::String(frame_text_of(&e)));
            m.insert("claims".into(), claims_listing(root));
            if let Error::Workflow(w) = &e {
                if let Some(Attr::Json(evidence)) = w.attr("evidence") {
                    m.insert("evidence".into(), evidence.clone());
                }
            }
            Frame::Json(Value::Object(m))
        }
    }
}

fn frame_text_of(e: &Error) -> String {
    format!("{}: {}", e.class_name(), e.message())
}

/// A setup step this module adds to the 5b ones. `Ok(false)` is an unknown step.
pub(crate) fn extra_step(
    git: &dyn GitRunner,
    a: &Args<'_>,
    repo_root: &str,
    step: &Map<String, Value>,
) -> Result<bool, BadRequest> {
    if let Some(body) = step.get("publish_guard") {
        let body = subst(git, body, repo_root)?;
        let id = match step.get("work_item_id") {
            Some(Value::String(s)) => s.clone(),
            _ => return bad(format!("{}: publish_guard needs a work_item_id", a.op)),
        };
        let temp = FixedRootTemp::new(".");
        b::publish_guard(git, &temp, Path::new(repo_root), &id, &body)
            .map_err(|e| BadRequest(format!("setup: publish_guard: {e}")))?;
        return Ok(true);
    }
    if let Some(path) = step.get("hold_flock") {
        let path = crate::git_transitions_5b_ops::expand(
            git,
            path.as_str()
                .ok_or_else(|| BadRequest(format!("{}: hold_flock needs a path", a.op)))?,
            repo_root,
        )?;
        use std::io::BufRead;
        let mut child = std::process::Command::new("python3")
            .args([
                "-I",
                "-c",
                "import fcntl,sys,time\nf=open(sys.argv[1],'rb')\nfcntl.flock(f,fcntl.LOCK_EX)\nprint('ready',flush=True)\ntime.sleep(120)",
                &path,
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| BadRequest(format!("setup: hold_flock: {e}")))?;
        let stdout = child.stdout.take().expect("piped");
        let mut line = String::new();
        std::io::BufReader::new(stdout)
            .read_line(&mut line)
            .map_err(|e| BadRequest(format!("setup: hold_flock: {e}")))?;
        CHILDREN.lock().unwrap().push(child);
        return Ok(true);
    }
    Ok(false)
}

fn reap_children() {
    for mut child in CHILDREN.lock().unwrap().drain(..) {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// The four key lists of a classification argument.
struct Classes {
    protected_paths: Vec<String>,
    protected_prefixes: Vec<String>,
    excluded_paths: Vec<String>,
    excluded_prefixes: Vec<String>,
}

impl Classes {
    fn of(a: &Args<'_>, i: usize) -> Result<Self, BadRequest> {
        let Value::Object(m) = a.raw(i, "classification")? else {
            return bad(format!("{}: classification must be an object", a.op));
        };
        let list = |name: &str| -> Result<Vec<String>, BadRequest> {
            match m.get(name) {
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|v| {
                        v.as_str().map(str::to_owned).ok_or_else(|| {
                            BadRequest(format!("{}: {name} must hold strings", a.op))
                        })
                    })
                    .collect(),
                _ => bad(format!("{}: classification needs a list {name}", a.op)),
            }
        };
        Ok(Classes {
            protected_paths: list("protected_paths")?,
            protected_prefixes: list("protected_prefixes")?,
            excluded_paths: list("excluded_paths")?,
            excluded_prefixes: list("excluded_prefixes")?,
        })
    }
}

fn refs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

/// A typed `str` the wrapper passes through: the shim refuses another type as a bad request.
fn id_arg<'a>(a: &Args<'a>, i: usize) -> Result<&'a Value, BadRequest> {
    a.raw(i, "work_item_id")
}

macro_rules! wid {
    ($a:expr, $i:expr) => {
        match b::encode_arg(id_arg(&$a, $i)?) {
            Ok(s) => s,
            Err(e) => return Ok(Some(exception_frame(e))),
        }
    };
}

/// The `work_item_id` of `acquire_guard` and `owner_mutation`: Python runs `_worktree_git_dir`
/// (a git call) and the `step_class` check before the path builders' `.encode()`, so for an id
/// that is not a `str` the answer is the first error of that order.
fn guard_wid<'a>(
    git: &dyn GitRunner,
    a: &Args<'a>,
    i: usize,
    root: &Path,
    step_class: &str,
) -> Result<Result<&'a str, Error>, BadRequest> {
    Ok(match b::encode_arg(id_arg(a, i)?) {
        Ok(s) => Ok(s),
        Err(e) => d::guard_preamble(git, root, step_class).and(Err(e)),
    })
}

/// Masks the named keys of the result with `<id>` (the observation ids of records that hold the
/// run's own paths).
fn mask(value: &mut Value, names: &[String]) {
    match value {
        Value::Object(m) => {
            for (k, v) in m.iter_mut() {
                if names.iter().any(|n| n == k) && v.is_string() {
                    *v = str_value("<id>");
                } else {
                    mask(v, names);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| mask(v, names)),
        _ => {}
    }
}

/// Runs one 5d op. `Ok(None)` is an unknown op (the caller tries the next module).
pub fn dispatch(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadRequest> {
    let out = dispatch_inner(op, args, kwargs);
    reap_children();
    out
}

fn dispatch_inner(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadRequest> {
    let Some(name) = op.strip_prefix("git.") else {
        return crate::state_io_ops::dispatch(op, args, kwargs);
    };
    let git = SystemGit::default();
    let ids = SystemIds;
    let a = Args { op, args, kwargs };
    let root_str = |i| a.string(i, "repo_root");
    let root = |i| root_str(i).map(Path::new);
    let text = |i, n: &str| a.string(i, n);
    let fixed = || FixedRootTemp::new(".");
    let f = match name {
        "discover_current_bundle_generation_record_commit" => frame(
            d::discover_current_bundle_generation_record_commit(
                &git,
                root(0)?,
                a.raw(1, "work_item_id")?,
                text(2, "base_commit")?,
                text(3, "head")?,
                a.raw(4, "implementation_revision")?,
            ),
            |v| v.map_or(Frame::Json(Value::Null), Frame::Str),
        ),
        "classify_generation_record_interval" => {
            let classes = Classes::of(&a, 4)?;
            let (pp, pf, ep, ef) = (
                refs(&classes.protected_paths),
                refs(&classes.protected_prefixes),
                refs(&classes.excluded_paths),
                refs(&classes.excluded_prefixes),
            );
            let commits = a.strings(3, "chronological_commits")?;
            let commits: Vec<String> = commits.into_iter().map(str::to_owned).collect();
            frame(
                d::classify_generation_record_interval(
                    &git,
                    root(0)?,
                    a.raw(1, "work_item_id")?,
                    a.raw(2, "implementation_revision")?,
                    &commits,
                    &PathClasses {
                        protected_paths: &pp,
                        protected_prefixes: &pf,
                        excluded_paths: &ep,
                        excluded_prefixes: &ef,
                    },
                ),
                |v| v.map_or(Frame::Json(Value::Null), Frame::Str),
            )
        }
        "other_revision_found_suffix" => frame(
            d::other_revision_found_suffix(
                &git,
                root(0)?,
                a.raw(1, "work_item_id")?,
                text(2, "base_commit")?,
                text(3, "head")?,
                a.raw(4, "implementation_revision")?,
            ),
            Frame::Str,
        ),
        "discover_current_functional_checklist_evidence" => frame(
            d::discover_current_functional_checklist_evidence(
                &git,
                root(0)?,
                a.raw(1, "work_item_id")?,
                text(2, "base_commit")?,
                text(3, "head")?,
                a.raw(4, "implementation_revision")?,
            ),
            |v| {
                Frame::Json(v.map_or(Value::Null, |(commit, blob)| {
                    object(vec![
                        ("commit_sha", Value::String(commit)),
                        ("blob", Value::String(blob)),
                    ])
                }))
            },
        ),
        "classify_plan_approval_outcome" => frame(
            d::classify_plan_approval_outcome(&git, root(0)?, a.raw(1, "journal")?),
            |s| Frame::Str(s.to_owned()),
        ),
        "claim_or_refuse" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            let record = subst(&git, a.raw(2, "record")?, root_str(0)?)?;
            probe_value(
                root_str(0)?,
                d::claim_or_refuse(&git, &fixed(), root(0)?, id, &record),
            )
        }
        "classify_checkpoint_start" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = id_arg(&a, 1)?;
            let state = match a.opt(3, "state") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v),
            };
            frame(
                d::classify_checkpoint_start(&git, root(0)?, id, text(2, "checkpoint_id")?, state),
                |(kind, working, baseline, claim)| {
                    Frame::Json(Value::Array(vec![
                        str_value(kind),
                        working.unwrap_or(Value::Null),
                        baseline.unwrap_or(Value::Null),
                        claim,
                    ]))
                },
            )
        }
        "observe_checkpoint_start_release" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = id_arg(&a, 1)?;
            frame(
                d::observe_checkpoint_start_release(&git, root(0)?, id, text(2, "checkpoint_id")?),
                Frame::Json,
            )
        }
        "current_owner_token" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            frame(d::current_owner_token(&git, root(0)?, id), |(token, ok)| {
                Frame::Json(Value::Array(vec![token, Value::Bool(ok)]))
            })
        }
        "clear_malformed_guard" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            probe_value(
                root_str(0)?,
                d::clear_malformed_guard(&git, root(0)?, id, a.raw(2, "user_authorization")?)
                    .map(|()| Value::Null),
            )
        }
        "guard_holder_is_running" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            frame(d::guard_holder_is_running(&git, root(0)?, id), |v| {
                Frame::Json(Value::Bool(v))
            })
        }
        "assert_claim_owner" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            frame(
                d::assert_claim_owner(&git, root(0)?, id, text(2, "owner_token")?),
                Frame::Json,
            )
        }
        "takeover_evidence" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            let masked: Vec<String> = match a.opt(KW, "mask") {
                Some(Value::Array(items)) => items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect(),
                _ => Vec::new(),
            };
            frame(d::takeover_evidence(&git, root(0)?, id), |mut v| {
                mask(&mut v, &masked);
                Frame::Json(v)
            })
        }
        "read_amendment_witness" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            evidence_frame(d::read_amendment_witness(&git, root(0)?, id), |v| {
                Frame::Json(v.unwrap_or(Value::Null))
            })
        }
        "write_registry_and_mapping" => {
            run_setup(&git, &a, root_str(0)?)?;
            frame(
                d::write_registry_and_mapping(
                    &git,
                    root(0)?,
                    Path::new(text(1, "registry_path")?),
                    Path::new(text(2, "mapping_path")?),
                    a.raw(3, "registry")?,
                    a.raw(4, "mapping")?,
                ),
                null,
            )
        }
        "acquire_guard_locked" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            let body = subst(&git, a.raw(2, "body")?, root_str(0)?)?;
            let request = request_of(&a, 3)?;
            probe_value(
                root_str(0)?,
                c::guard_mutation_lock(&git, root(0)?, id, || {
                    d::acquire_guard_locked(&git, &fixed(), root(0).unwrap(), id, &body, &request)
                }),
            )
        }
        "release_guard_path" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            probe_value(
                root_str(0)?,
                d::release_guard_path(&git, root(0)?, id, a.raw(2, "lease_id")?)
                    .map(|()| Value::Null),
            )
        }
        "publish_amendment_witness" | "rollback_witness" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = match b::encode_arg(id_arg(&a, 1)?) {
                Ok(s) => s,
                Err(e) => return Ok(Some(probe_witness(root_str(0)?, Err(e)))),
            };
            let witness = subst(&git, a.raw(2, "witness")?, root_str(0)?)?;
            let locked = !matches!(a.opt(KW, "locked"), Some(Value::Bool(false)));
            let temp = fixed();
            let work = || {
                if name == "rollback_witness" {
                    d::rollback_witness(&git, &temp, root(0).unwrap(), id, &witness)
                } else {
                    d::publish_amendment_witness(&git, &temp, root(0).unwrap(), id, &witness)
                        .map(|()| Value::Null)
                }
            };
            let result = if locked {
                c::lifecycle_lock(&git, root(0)?, id, work)
            } else {
                work()
            };
            probe_witness(root_str(0)?, result)
        }
        "acquire_guard" => {
            run_setup(&git, &a, root_str(0)?)?;
            let request = request_of(&a, 2)?;
            let id = match guard_wid(&git, &a, 1, root(0)?, request.step_class)? {
                Ok(s) => s,
                Err(e) => return Ok(Some(exception_frame(e))),
            };
            probe_value(
                root_str(0)?,
                d::acquire_guard(&git, &fixed(), &ids, root(0)?, id, &request),
            )
        }
        "release_guard" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            let lease = subst(&git, a.raw(2, "lease")?, root_str(0)?)?;
            probe_value(
                root_str(0)?,
                d::release_guard(&git, root(0)?, id, &lease).map(|()| Value::Null),
            )
        }
        "owner_mutation" => {
            run_setup(&git, &a, root_str(0)?)?;
            let step_class = text(5, "step_class")?;
            let id = match guard_wid(&git, &a, 1, root(0)?, step_class)? {
                Ok(s) => s,
                // The wrapper reports every exception inside its report.
                Err(e) => {
                    return Ok(Some(Frame::Json(object(vec![
                        ("inside", Value::Null),
                        ("after", held_value()),
                        ("claims", claims_listing(root_str(0)?)),
                        (
                            "raised",
                            Value::String(format!("{}: {}", e.class_name(), e.message())),
                        ),
                    ]))))
                }
            };
            let token = text(2, "owner_token")?;
            let window = d::OwnerWindow {
                checkpoint_id: a.optional_string(3, "checkpoint_id")?,
                step: text(4, "step")?,
                step_class: text(5, "step_class")?,
                now: text(6, "now")?,
            };
            let spec = a.opt(7, "body");
            let raise = match spec {
                Some(Value::Object(m)) => match m.get("raise") {
                    Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
                    _ => None,
                },
                _ => None,
            };
            let inside = std::cell::RefCell::new(Value::Null);
            let root_text = root_str(0)?;
            let result = d::owner_mutation(
                &git,
                &fixed(),
                &ids,
                root(0)?,
                id,
                token,
                &window,
                |claim| {
                    *inside.borrow_mut() = object(vec![
                        ("claim", claim.clone()),
                        ("held", held_value()),
                        ("claims", claims_listing(root_text)),
                    ]);
                    match &raise {
                        Some(msg) => Err(Error::builtin("RuntimeError", msg.clone())),
                        None => Ok(()),
                    }
                },
            );
            let mut m = vec![
                ("inside", inside.borrow().clone()),
                ("after", held_value()),
                ("claims", claims_listing(root_text)),
            ];
            match result {
                Ok(()) => {}
                Err(e) => m.push((
                    "raised",
                    Value::String(format!("{}: {}", e.class_name(), e.message())),
                )),
            }
            Frame::Json(object(m))
        }
        "release_checkpoint" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            let now = a.optional_string(4, "now")?.unwrap_or("release");
            probe_value(
                root_str(0)?,
                d::release_checkpoint(
                    &git,
                    &fixed(),
                    &ids,
                    root(0)?,
                    id,
                    text(2, "checkpoint_id")?,
                    text(3, "owner_token")?,
                    now,
                )
                .map(|()| Value::Null),
            )
        }
        _ => return crate::git_transitions_5e_ops::dispatch(op, args, kwargs),
    };
    Ok(Some(f))
}

/// The `GuardRequest` of a request object: `{holder_owner_token, checkpoint_id, step,
/// step_class, now, role, authorized_lease_id}`.
fn request_of<'a>(a: &Args<'a>, i: usize) -> Result<d::GuardRequest<'a>, BadRequest> {
    let Value::Object(m) = a.raw(i, "request")? else {
        return bad(format!("{}: request must be an object", a.op));
    };
    let opt = |k: &str| -> Result<Option<&'a str>, BadRequest> {
        match m.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.as_str())),
            Some(_) => bad(format!("{}: {k} must be a string or null", a.op)),
        }
    };
    let req = |k: &str| -> Result<&'a str, BadRequest> {
        opt(k)?.ok_or_else(|| BadRequest(format!("{}: {k} is required", a.op)))
    };
    Ok(d::GuardRequest {
        holder_owner_token: opt("holder_owner_token")?,
        checkpoint_id: opt("checkpoint_id")?,
        step: req("step")?,
        step_class: req("step_class")?,
        now: req("now")?,
        role: opt("role")?.unwrap_or("owner"),
        authorized_lease_id: opt("authorized_lease_id")?,
    })
}
