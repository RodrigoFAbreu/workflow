//! The parity shim's ops for step 5b (`git.<function>`): one op per ported function of
//! [`crate::git_transitions_5b`], taking the JSON arguments of the Python wrappers in
//! `rust/parity/adapters/parity_wrappers.py` (`g5b_*`) and returning the frame they would print.
//!
//! The claim, guard and witness files live under `.git`, which the harness snapshot leaves out,
//! so a case seeds them (and any linked worktree or held primitive) with the `setup` steps
//! below, run by the same rules in both wrappers, and the writing ops answer what is left in
//! the claims directory (`probe`). A refusal that carries `.evidence` answers
//! `{"raised": "Class: message", "evidence": {...}}`.

use std::path::Path;

use serde_json::{Map, Value};

use crate::constants::{CLAIMS_RELDIR, WORKTREE_IDENTITY_PATH};
use crate::errors::{is_workflow_class, Attr, WorkflowError};
use crate::git::{GitRunner, SystemGit};
use crate::git_state::sha256_hex;
use crate::git_transitions_5b as t;
use crate::ids::SystemIds;
use crate::parity_ops::{bad, frame, null, Args, BadRequest, Frame};
use crate::state_io::{held_primitives, note_primitive_acquired};
use crate::wferr::Error;

pub(crate) const KW: usize = usize::MAX;

fn strings_value<I: IntoIterator<Item = String>>(items: I) -> Value {
    Value::Array(items.into_iter().map(Value::String).collect())
}

pub(crate) fn path_frame(p: std::path::PathBuf) -> Frame {
    Frame::Str(crate::pyfmt::os::path_text(&p))
}

pub(crate) fn bool_frame(b: bool) -> Frame {
    Frame::Json(Value::Bool(b))
}

pub(crate) fn value_frame(v: Value) -> Frame {
    Frame::Json(v)
}

/// `frame`, except that a refusal carrying `.evidence` answers `{"raised", "evidence"}`.
pub(crate) fn evidence_frame<T>(r: Result<T, Error>, ok: impl FnOnce(T) -> Frame) -> Frame {
    if let Err(Error::Workflow(w)) = &r {
        if let Some(Attr::Json(evidence)) = w.attr("evidence") {
            let mut m = Map::new();
            m.insert("raised".into(), Value::String(w.frame_text()));
            m.insert("evidence".into(), evidence.clone());
            return Frame::Json(Value::Object(m));
        }
    }
    frame(r, ok)
}

pub(crate) fn exception_frame(e: Error) -> Frame {
    frame::<()>(Err(e), null)
}

/// `.encode()` of the work item id: Python's `AttributeError` frame for any other type.
macro_rules! wid {
    ($a:expr, $i:expr) => {
        match t::encode_arg($a.raw($i, "work_item_id")?) {
            Ok(s) => s,
            Err(e) => return Ok(Some(exception_frame(e))),
        }
    };
}

/// The key list of a mapping argument (`path in mapping`, iteration of the prefixes).
fn mapping_keys<'a>(a: &Args<'a>, i: usize, name: &str) -> Result<Vec<&'a str>, BadRequest> {
    match a.raw(i, name)? {
        Value::Object(m) => Ok(m.keys().map(String::as_str).collect()),
        Value::Array(items) => items
            .iter()
            .map(|v| {
                v.as_str()
                    .ok_or_else(|| BadRequest(format!("{}: {name} must hold strings", a.op)))
            })
            .collect(),
        _ => bad(format!("{}: {name} must be an object or a list", a.op)),
    }
}

// ---------------------------------------------------------------------------
// The shared case setup and probe (the wrappers' `_setup`, `_expand`, `_claims_listing`).
// ---------------------------------------------------------------------------

fn top_dir() -> Result<String, BadRequest> {
    let cwd = std::env::current_dir().map_err(|e| BadRequest(format!("cwd: {e}")))?;
    let real = std::fs::canonicalize(cwd).map_err(|e| BadRequest(format!("realpath: {e}")))?;
    Ok(real.to_string_lossy().into_owned())
}

pub(crate) fn claims_dir_of(repo_root: &str) -> String {
    Path::new(repo_root)
        .join(".git")
        .join(CLAIMS_RELDIR)
        .to_string_lossy()
        .into_owned()
}

/// `{claims}`, `{top}`, `{common}`, `{token:ID}` and `{lifecycle:ID}` of the wrappers.
pub(crate) fn expand(
    git: &dyn GitRunner,
    text: &str,
    repo_root: &str,
) -> Result<String, BadRequest> {
    let top = top_dir()?;
    let mut text = text
        .replace("{claims}", &claims_dir_of(repo_root))
        .replace("{top}", &top)
        .replace("{common}", &format!("{top}/.git"));
    while let Some(start) = text.find("{token:") {
        let end = text[start..]
            .find('}')
            .map(|e| start + e)
            .ok_or_else(|| BadRequest("unterminated {token:".into()))?;
        let digest = sha256_hex(&text.as_bytes()[start + 7..end]);
        text = format!("{}{digest}{}", &text[..start], &text[end + 1..]);
    }
    while let Some(start) = text.find("{lifecycle:") {
        let end = text[start..]
            .find('}')
            .map(|e| start + e)
            .ok_or_else(|| BadRequest("unterminated {lifecycle:".into()))?;
        let path = t::lifecycle_lock_path(git, Path::new(repo_root), &text[start + 11..end])
            .map_err(|e| BadRequest(format!("lifecycle_lock_path: {e}")))?;
        let shown = crate::pyfmt::os::path_text(&path);
        text = format!("{}{shown}{}", &text[..start], &text[end + 1..]);
    }
    Ok(text)
}

pub(crate) fn subst(
    git: &dyn GitRunner,
    value: &Value,
    repo_root: &str,
) -> Result<Value, BadRequest> {
    Ok(match value {
        Value::String(s) => Value::String(expand(git, s, repo_root)?),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| subst(git, v, repo_root))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, v)| Ok((k.clone(), subst(git, v, repo_root)?)))
                .collect::<Result<_, BadRequest>>()?,
        ),
        other => other.clone(),
    })
}

fn step_bytes(
    git: &dyn GitRunner,
    step: &Map<String, Value>,
    a: &Args<'_>,
    repo_root: &str,
) -> Result<Vec<u8>, BadRequest> {
    if let Some(Value::String(b64)) = step.get("b64") {
        let probe = Args {
            op: a.op,
            args: &[],
            kwargs: &Map::from_iter([("b".to_owned(), serde_json::json!({ "b64": b64 }))]),
        };
        return probe.bytes(KW, "b");
    }
    match step.get("text") {
        Some(Value::String(t)) => Ok(expand(git, t, repo_root)?.into_bytes()),
        _ => bad(format!("{}: a write step needs text or b64", a.op)),
    }
}

fn make_parent(path: &Path) -> Result<(), BadRequest> {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => std::fs::create_dir_all(p)
            .map_err(|e| BadRequest(format!("setup: mkdir {}: {e}", p.display()))),
        _ => Ok(()),
    }
}

pub(crate) fn run_setup(
    git: &dyn GitRunner,
    a: &Args<'_>,
    repo_root: &str,
) -> Result<(), BadRequest> {
    run_steps(git, a, repo_root, "setup")
}

pub(crate) fn run_steps(
    git: &dyn GitRunner,
    a: &Args<'_>,
    repo_root: &str,
    key: &str,
) -> Result<(), BadRequest> {
    let steps = match a.opt(KW, key) {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::Array(steps)) => steps,
        Some(_) => return bad(format!("{}: setup must be a list", a.op)),
    };
    let text = |v: &Value| -> Result<String, BadRequest> {
        expand(
            git,
            v.as_str()
                .ok_or_else(|| BadRequest(format!("{}: setup path must be a string", a.op)))?,
            repo_root,
        )
    };
    for step in steps {
        let Value::Object(step) = step else {
            return bad(format!("{}: a setup step is an object", a.op));
        };
        if let Some(path) = step.get("write") {
            let path = text(path)?;
            make_parent(Path::new(&path))?;
            std::fs::write(&path, step_bytes(git, step, a, repo_root)?)
                .map_err(|e| BadRequest(format!("setup: write {path}: {e}")))?;
        } else if let Some(path) = step.get("mkdir") {
            let path = text(path)?;
            std::fs::create_dir_all(&path)
                .map_err(|e| BadRequest(format!("setup: mkdir {path}: {e}")))?;
        } else if let Some(path) = step.get("symlink") {
            let path = text(path)?;
            let to = text(step.get("to").unwrap_or(&Value::Null))?;
            make_parent(Path::new(&path))?;
            std::os::unix::fs::symlink(&to, &path)
                .map_err(|e| BadRequest(format!("setup: symlink {path}: {e}")))?;
        } else if let Some(path) = step.get("rmtree") {
            let path = text(path)?;
            std::fs::remove_dir_all(&path)
                .map_err(|e| BadRequest(format!("setup: rmtree {path}: {e}")))?;
        } else if let Some(path) = step.get("remove") {
            let path = text(path)?;
            std::fs::remove_file(&path)
                .map_err(|e| BadRequest(format!("setup: remove {path}: {e}")))?;
        } else if let Some(path) = step.get("chmod") {
            use std::os::unix::fs::PermissionsExt;
            let path = text(path)?;
            let mode = step
                .get("mode")
                .and_then(Value::as_str)
                .and_then(|m| u32::from_str_radix(m.trim_start_matches("0o"), 8).ok())
                .ok_or_else(|| BadRequest(format!("{}: chmod needs an octal mode", a.op)))?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
                .map_err(|e| BadRequest(format!("setup: chmod {path}: {e}")))?;
        } else if let Some(Value::Array(argv)) = step.get("git") {
            let argv: Vec<&str> = argv.iter().filter_map(Value::as_str).collect();
            let done = std::process::Command::new("git")
                .args(&argv)
                .output()
                .map_err(|e| BadRequest(format!("setup: git: {e}")))?;
            if !done.status.success() {
                return bad(format!("setup: git {argv:?} failed"));
            }
        } else if let Some(Value::Array(pair)) = step.get("note_primitive") {
            let (Some(Value::String(primitive)), Some(identity)) = (pair.first(), pair.get(1))
            else {
                return bad(format!("{}: note_primitive is [primitive, identity]", a.op));
            };
            note_primitive_acquired(primitive, &text(identity)?);
        } else if !crate::git_transitions_5d_ops::extra_step(git, a, repo_root, step)? {
            return bad(format!("{}: unknown setup step", a.op));
        }
    }
    Ok(())
}

pub(crate) fn claims_listing(repo_root: &str) -> Value {
    let dir = claims_dir_of(repo_root);
    let mut out = Map::new();
    if let Ok(read) = std::fs::read_dir(&dir) {
        let mut names: Vec<String> = read
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        for name in names {
            let full = Path::new(&dir).join(&name);
            let shown = match std::fs::symlink_metadata(&full) {
                Ok(m) if m.file_type().is_symlink() => format!(
                    "-> {}",
                    std::fs::read_link(&full)
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default()
                ),
                Ok(m) if m.is_dir() => "<dir>".to_owned(),
                _ => std::fs::read(&full)
                    .map(|b| b.iter().map(|c| char::from(*c)).collect())
                    .unwrap_or_default(),
            };
            out.insert(name, Value::String(shown));
        }
    }
    Value::Object(out)
}

pub(crate) fn probe_frame(repo_root: &str, result: Result<(), Error>) -> Frame {
    frame(result, |()| {
        let mut m = Map::new();
        m.insert("result".into(), Value::Null);
        m.insert("claims".into(), claims_listing(repo_root));
        m.insert(
            "held".into(),
            Value::Array(
                held_primitives()
                    .into_iter()
                    .map(|(p, id)| Value::Array(vec![Value::String(p), Value::String(id)]))
                    .collect(),
            ),
        );
        Frame::Json(Value::Object(m))
    })
}

/// A claim argument: JSON `null` is Python's `None`.
fn optional_claim(v: &Value) -> Option<&Value> {
    (!v.is_null()).then_some(v)
}

/// The exception of `g5b_attach_ownership_evidence`'s `exc_spec`.
fn exception_of(a: &Args<'_>, spec: &Value) -> Result<WorkflowError, BadRequest> {
    let Value::Object(spec) = spec else {
        return bad(format!("{}: exc_spec must be an object", a.op));
    };
    let (Some(Value::String(class)), Some(Value::String(message))) =
        (spec.get("class"), spec.get("message"))
    else {
        return bad(format!("{}: exc_spec needs class and message", a.op));
    };
    if !is_workflow_class(class) {
        return bad(format!("{}: {class} is not a workflow exception", a.op));
    }
    let mut exc = match (class.as_str(), spec.get("evidence")) {
        ("CheckpointOriginationUnprovableError", Some(ev)) => {
            WorkflowError::checkpoint_origination_unprovable(message.clone(), ev.clone())
        }
        ("IdentityReferenceUndecidableError", Some(ev)) => {
            WorkflowError::identity_reference_undecidable(message.clone(), ev.clone())
        }
        (c, ev) if crate::errors::is_a(c, "LifecycleRefusalError") => {
            WorkflowError::lifecycle_refusal(c, message.clone(), ev.cloned())
        }
        (_, None) => WorkflowError::new(class, message.clone()),
        _ => return bad(format!("{}: {class} takes no evidence here", a.op)),
    };
    if let Some(ev) = spec.get("ownership_evidence") {
        exc.set_attr("ownership_evidence", Attr::Json(ev.clone()));
    }
    Ok(exc)
}

/// Runs one 5b op. `Ok(None)` is an unknown op (the caller tries the next module).
pub fn dispatch(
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
    let f = match name {
        "assert_plan_approval_index_clean" => {
            frame(t::assert_plan_approval_index_clean(&git, root(0)?), null)
        }
        "hash_dirty_paths" => {
            run_setup(&git, &a, root_str(0)?)?;
            frame(t::hash_dirty_paths(&git, root(0)?), |entries| {
                Frame::Json(Value::Array(
                    entries
                        .into_iter()
                        .map(|(path, sha)| {
                            let mut m = Map::new();
                            m.insert("path".into(), Value::String(path));
                            m.insert("sha256".into(), Value::String(sha));
                            Value::Object(m)
                        })
                        .collect(),
                ))
            })
        }
        "verify_dirty_resume_safety" => {
            run_setup(&git, &a, root_str(0)?)?;
            let path = a
                .optional_string(KW, "path")?
                .unwrap_or(WORKTREE_IDENTITY_PATH);
            frame(
                t::verify_dirty_resume_safety(
                    &git,
                    root(0)?,
                    a.raw(1, "work_item_id")?,
                    Path::new(path),
                ),
                null,
            )
        }
        "checkpoint_origination_provable" => evidence_frame(
            t::checkpoint_origination_provable(
                &git,
                root(0)?,
                a.string(1, "work_item_id")?,
                a.string(2, "checkpoint_id")?,
                a.optional_string(KW, "state_rel_path")?,
            ),
            value_frame,
        ),
        "claims_dir" => {
            run_setup(&git, &a, root_str(0)?)?;
            frame(t::claims_dir(&git, root(0)?), path_frame)
        }
        "claim_is_this_worktree" => {
            run_setup(&git, &a, root_str(0)?)?;
            let claim = subst(&git, a.raw(1, "claim")?, root_str(0)?)?;
            frame(
                t::claim_is_this_worktree(&git, root(0)?, &claim),
                bool_frame,
            )
        }
        "build_claim_record" => {
            run_setup(&git, &a, root_str(0)?)?;
            let adopted = a.opt(KW, "adopted").cloned().unwrap_or(Value::Bool(false));
            let count = a
                .opt(KW, "takeover_count")
                .cloned()
                .unwrap_or(Value::from(0));
            let previous = a
                .opt(KW, "previous_owner_tokens")
                .cloned()
                .unwrap_or(Value::Array(Vec::new()));
            let fields = t::ClaimFields {
                work_item_id: a.raw(1, "work_item_id")?,
                checkpoint_id: a.raw(2, "checkpoint_id")?,
                now: a.raw(3, "now")?,
                adopted: &adopted,
                taken_over_from: a.opt(KW, "taken_over_from"),
                takeover_count: &count,
                previous_owner_tokens: &previous,
            };
            frame(
                t::build_claim_record(&git, &ids, root(0)?, &fields),
                value_frame,
            )
        }
        "workflow_release_lags" => {
            frame(t::workflow_release_lags(a.raw(0, "version")?), bool_frame)
        }
        "here_identity" => {
            run_setup(&git, &a, root_str(0)?)?;
            frame(t::here_identity(&git, root(0)?), value_frame)
        }
        "scan_identity_reference" => evidence_frame(
            t::scan_identity_reference(
                &git,
                root(0)?,
                a.string(1, "work_item_id")?,
                a.optional_string(2, "checkpoint_id")?,
                a.optional_string(KW, "state_rel_path")?,
            ),
            value_frame,
        ),
        "identity_gap_authorizations_dir" => frame(
            t::identity_gap_authorizations_dir(&git, root(0)?),
            path_frame,
        ),
        "identity_gap_lock_path" => frame(t::identity_gap_lock_path(&git, root(0)?), path_frame),
        "identity_gap_authorization_path" => {
            let gap_oid = match t::encode_arg(a.raw(1, "gap_oid")?) {
                Ok(s) => s,
                Err(e) => return Ok(Some(exception_frame(e))),
            };
            frame(
                t::identity_gap_authorization_path(&git, root(0)?, gap_oid),
                path_frame,
            )
        }
        "any_protected_path_dirty" => {
            let (pp, ppre, ep, epre) = (
                mapping_keys(&a, 1, "protected_paths")?,
                mapping_keys(&a, 2, "protected_prefixes")?,
                mapping_keys(&a, 3, "excluded_paths")?,
                mapping_keys(&a, 4, "excluded_prefixes")?,
            );
            let classes = t::PathClasses {
                protected_paths: &pp,
                protected_prefixes: &ppre,
                excluded_paths: &ep,
                excluded_prefixes: &epre,
            };
            frame(
                t::any_protected_path_dirty(&git, root(0)?, &classes),
                bool_frame,
            )
        }
        "any_protected_path_changed_since" => {
            let repo = root(0)?;
            let (pp, ppre, ep, epre) = (
                mapping_keys(&a, 3, "protected_paths")?,
                mapping_keys(&a, 4, "protected_prefixes")?,
                mapping_keys(&a, 5, "excluded_paths")?,
                mapping_keys(&a, 6, "excluded_prefixes")?,
            );
            let classes = t::PathClasses {
                protected_paths: &pp,
                protected_prefixes: &ppre,
                excluded_paths: &ep,
                excluded_prefixes: &epre,
            };
            frame(
                fspath_pair(a.raw(1, "base")?, a.raw(2, "head")?).and_then(|(base, head)| {
                    t::any_protected_path_changed_since(&git, repo, base, head, &classes)
                }),
                bool_frame,
            )
        }
        "find_latest_activation_event" => {
            let head = a.optional_string(1, "head")?.unwrap_or("HEAD");
            frame(
                t::find_latest_activation_event(&git, root(0)?, head),
                |event| {
                    Frame::Json(event.map_or(Value::Null, |(kind, dest, commit)| {
                        Value::Array(vec![
                            Value::String(kind),
                            dest.map_or(Value::Null, Value::String),
                            Value::String(commit),
                        ])
                    }))
                },
            )
        }
        "package_tracked_subtree" => frame(
            t::package_tracked_subtree(
                &git,
                root(0)?,
                a.string(1, "commit")?,
                a.string(2, "package_dir")?,
            ),
            |v| Frame::Json(strings_value(v)),
        ),
        "commit_own_changed_paths" => frame(
            t::commit_own_changed_paths(&git, root(0)?, a.string(1, "commit")?),
            |set| Frame::Json(strings_value(set)),
        ),
        "validate_technical_approval_commit" => frame(
            t::validate_technical_approval_commit(
                &git,
                root(0)?,
                a.string(1, "commit")?,
                a.string(2, "work_item_id")?,
            ),
            null,
        ),
        "generation_record_interval_first_parent_members" => {
            let repo = root(0)?;
            frame(
                fspath_pair(a.raw(1, "older")?, a.raw(2, "newer")?).and_then(|(older, newer)| {
                    t::generation_record_interval_first_parent_members(&git, repo, older, newer)
                }),
                |v| Frame::Json(strings_value(v)),
            )
        }
        "head_sha_or_none" => {
            let repo = match a.raw(0, "repo_root")? {
                Value::Null => None,
                _ => Some(root(0)?),
            };
            match t::head_sha_or_none(&git, repo) {
                Some(sha) => Frame::Str(sha),
                None => Frame::Json(Value::Null),
            }
        }
        "claim_path" => {
            run_setup(&git, &a, root_str(0)?)?;
            let r = root(0)?;
            path_or_exception(&a, |id| t::claim_path(&git, r, id))?
        }
        "guard_path" => {
            run_setup(&git, &a, root_str(0)?)?;
            let r = root(0)?;
            path_or_exception(&a, |id| t::guard_path(&git, r, id))?
        }
        "guard_mutation_lock_path" => {
            run_setup(&git, &a, root_str(0)?)?;
            let r = root(0)?;
            path_or_exception(&a, |id| t::guard_mutation_lock_path(&git, r, id))?
        }
        "lifecycle_lock_path" => {
            run_setup(&git, &a, root_str(0)?)?;
            let r = root(0)?;
            path_or_exception(&a, |id| t::lifecycle_lock_path(&git, r, id))?
        }
        "amendment_witness_path" => {
            run_setup(&git, &a, root_str(0)?)?;
            let r = root(0)?;
            path_or_exception(&a, |id| t::amendment_witness_path(&git, r, id))?
        }
        "probe_worktrees" => {
            run_setup(&git, &a, root_str(0)?)?;
            let versions_only = a.opt(KW, "versions_only").and_then(Value::as_bool) == Some(true);
            frame(t::probe_worktrees(&git, root(0)?), |probe| {
                if !versions_only {
                    return Frame::Json(probe);
                }
                let rows = probe["worktrees"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|w| Value::Array(vec![w["version"].clone(), w["lagging"].clone()]));
                Frame::Json(Value::Array(rows.collect()))
            })
        }
        "working_tree_release_is_current" => frame(
            t::working_tree_release_is_current(a.raw(0, "worktree_root")?),
            bool_frame,
        ),
        "ownership_escape_hint" => {
            run_setup(&git, &a, root_str(0)?)?;
            let claim = subst(&git, a.raw(2, "claim")?, root_str(0)?)?;
            frame(
                t::ownership_escape_hint(
                    &git,
                    root(0)?,
                    a.raw(1, "work_item_id")?,
                    optional_claim(&claim),
                ),
                Frame::Str,
            )
        }
        "attach_ownership_evidence" => {
            run_setup(&git, &a, root_str(0)?)?;
            let mut exc = exception_of(&a, a.raw(1, "exc_spec")?)?;
            let claim = subst(&git, a.raw(3, "claim")?, root_str(0)?)?;
            let done = t::attach_ownership_evidence(
                &git,
                root(0)?,
                &mut exc,
                a.raw(2, "work_item_id")?,
                optional_claim(&claim),
            );
            let attached = match exc.attr("ownership_evidence") {
                Some(Attr::Json(v)) => v.clone(),
                _ => Value::Null,
            };
            let mut m = Map::new();
            m.insert("attached".into(), attached);
            if let Err(e) = done {
                m.insert(
                    "raised".into(),
                    Value::String(format!("{}: {}", e.class_name(), e.message())),
                );
            }
            Frame::Json(Value::Object(m))
        }
        "is_activated" => {
            run_setup(&git, &a, root_str(0)?)?;
            let head = a.optional_string(1, "head")?.unwrap_or("HEAD");
            frame(t::is_activated(&git, root(0)?, head), bool_frame)
        }
        "read_guard" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            frame(t::read_guard(&git, root(0)?, id), |v| {
                Frame::Json(v.unwrap_or(Value::Null))
            })
        }
        "publish_guard" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            let body = a.raw(2, "body")?;
            if matches!(body.get("lease_id"), Some(v) if !v.is_string()) {
                return bad("git.publish_guard: lease_id must be a string");
            }
            // The staged name is the counter 00000001, ... like the 3d cases.
            let fixed = crate::temp::FixedRootTemp::new(".");
            probe_frame(
                root_str(0)?,
                t::publish_guard(&git, &fixed, root(0)?, id, body),
            )
        }
        "lifecycle_lock_held" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            frame(t::lifecycle_lock_held(&git, root(0)?, id), bool_frame)
        }
        "read_amendment_witness_bytes" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            evidence_frame(t::read_amendment_witness_bytes(&git, root(0)?, id), |raw| {
                raw.map_or(Frame::Json(Value::Null), Frame::Bytes)
            })
        }
        "release_guard_path_locked" => {
            run_setup(&git, &a, root_str(0)?)?;
            probe_frame(
                root_str(0)?,
                t::release_guard_path_locked(
                    &git,
                    root(0)?,
                    a.raw(1, "work_item_id")?,
                    a.raw(2, "lease_id")?,
                ),
            )
        }
        "assert_lifecycle_lock_held" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            evidence_frame(t::assert_lifecycle_lock_held(&git, root(0)?, id), null)
        }
        "witness_sha256" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid!(a, 1);
            evidence_frame(t::witness_sha256(&git, root(0)?, id), Frame::Str)
        }
        "working_tree_diverges_from_commit" => {
            run_setup(&git, &a, root_str(0)?)?;
            let done =
                t::working_tree_diverges_from_commit(&git, root(0)?, a.raw(2, "surface_census")?);
            run_steps(&git, &a, root_str(0)?, "teardown")?;
            frame(done, bool_frame)
        }
        _ => return crate::git_transitions_5c_ops::dispatch(op, args, kwargs),
    };
    Ok(Some(f))
}

/// Both git revisions as `os.fsencode` takes them (the first non-str raises, as in `subprocess`).
fn fspath_pair<'a>(first: &'a Value, second: &'a Value) -> Result<(&'a str, &'a str), Error> {
    Ok((t::fspath_arg(first)?, t::fspath_arg(second)?))
}

/// A path-builder op: the work item id's `.encode()` first, then the builder.
fn path_or_exception(
    a: &Args<'_>,
    build: impl FnOnce(&str) -> Result<std::path::PathBuf, Error>,
) -> Result<Frame, BadRequest> {
    let id = match t::encode_arg(a.raw(1, "work_item_id")?) {
        Ok(s) => s,
        Err(e) => return Ok(exception_frame(e)),
    };
    Ok(frame(build(id), path_frame))
}
