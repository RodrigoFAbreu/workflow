//! The parity shim's ops for step 5c (`git.<function>`): one op per ported function of
//! [`crate::git_transitions_5c`] and [`crate::git_transitions_5c_claims`], taking the JSON
//! arguments of the Python wrappers `g5c_*` in `rust/parity/adapters/parity_wrappers.py` and
//! returning the frame they would print.
//!
//! The setup steps, the claims listing and the exception frames are those of the 5b ops. The
//! scratch directories and temp files of the functions that make them come from a private
//! root whose names are the counter `00000001`, ... (the wrappers patch
//! `tempfile._get_candidate_names` the same way), and the root's path is shown as `<TMP>` in an
//! error text.

use std::cell::RefCell;
use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value};

use crate::constants::{
    DEFAULT_CONFIG_PATH, DEFAULT_STATE_PATH, PLAN_APPROVAL_JOURNAL_PATH, WORKTREE_IDENTITY_PATH,
};
use crate::git::{GitRunner, SystemGit};
use crate::git_state::sha256_hex;
use crate::git_transitions as t;
use crate::git_transitions_5b as b;
use crate::git_transitions_5b_ops::{
    claims_listing, evidence_frame, exception_frame, run_setup, subst, value_frame, KW,
};
use crate::git_transitions_5c as h;
use crate::git_transitions_5c_claims as c;
use crate::git_transitions_ops::{owned_strings, string_map};
use crate::parity_ops::{bad, frame, null, Args, BadRequest, Frame};
use crate::pure_state::literals::identity_reference_gap_authorization_literal;
use crate::pyfmt::os::{path_text, py_realpath};
use crate::temp::{FixedRootTemp, SystemTempRoot, TempRoot};
use crate::wferr::Error;

fn str_value(s: &str) -> Value {
    Value::String(s.to_owned())
}

fn pairs_value(pairs: Vec<(String, String)>) -> Value {
    Value::Object(
        pairs
            .into_iter()
            .map(|(k, v)| (k, Value::String(v)))
            .collect(),
    )
}

fn strings(items: impl IntoIterator<Item = String>) -> Value {
    Value::Array(items.into_iter().map(Value::String).collect())
}

fn held_value() -> Value {
    Value::Array(
        crate::state_io::held_primitives()
            .into_iter()
            .map(|(p, id)| Value::Array(vec![Value::String(p), Value::String(id)]))
            .collect(),
    )
}

fn object(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn text_arg<'a>(a: &'a Args<'_>, i: usize, name: &str) -> Result<&'a str, BadRequest> {
    a.string(i, name)
}

/// `git <args>` stdout in the repository, as the wrappers' `_g5c_head_state` reads it.
fn git_stdout(root: &str, args: &[&str]) -> String {
    std::process::Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn head_state(root: &str) -> Vec<(&'static str, Value)> {
    vec![
        (
            "index",
            Value::String(git_stdout(root, &["ls-files", "-s"])),
        ),
        (
            "head",
            Value::String(git_stdout(root, &["rev-parse", "HEAD"]).trim().to_owned()),
        ),
        (
            "message",
            Value::String(git_stdout(root, &["log", "-1", "--format=%B"])),
        ),
    ]
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|b| char::from(*b)).collect()
}

fn sorted_names(dir: &Path) -> Value {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|r| {
            r.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    strings(names)
}

fn identity_probe(root: &str) -> Vec<(&'static str, Value)> {
    let file = Path::new(root).join(WORKTREE_IDENTITY_PATH);
    let text = std::fs::read(&file).map_or(Value::Null, |b| Value::String(latin1(&b)));
    vec![
        ("file", text),
        (
            "runtime",
            sorted_names(file.parent().expect("has a parent")),
        ),
        ("held", held_value()),
    ]
}

fn gap_listing(root: &str) -> Value {
    let dir = Path::new(root)
        .join(".git")
        .join(crate::constants::IDENTITY_GAP_AUTHORIZATIONS_RELDIR);
    let mut out = Map::new();
    if let Ok(read) = std::fs::read_dir(&dir) {
        let mut names: Vec<String> = read
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        for name in names {
            let body = std::fs::read(dir.join(&name)).unwrap_or_default();
            out.insert(name, Value::String(latin1(&body)));
        }
    }
    Value::Object(out)
}

fn scrub(value: Value, root: &str) -> Value {
    match value {
        Value::String(s) => Value::String(s.replace(root, "<TMP>")),
        Value::Array(a) => Value::Array(a.into_iter().map(|v| scrub(v, root)).collect()),
        Value::Object(m) => {
            Value::Object(m.into_iter().map(|(k, v)| (k, scrub(v, root))).collect())
        }
        other => other,
    }
}

/// `_g5c_in_fixed_tmp`: `call` with a private root; answers `{result|raised, tmp}`.
pub(crate) fn in_fixed_tmp(
    call: impl FnOnce(&dyn TempRoot) -> Result<Value, Error>,
) -> Result<Frame, BadRequest> {
    let root = SystemTempRoot
        .make_dir("g5c-tmp-")
        .map_err(|e| BadRequest(format!("temp root: {e}")))?;
    let root_text = path_text(&root);
    let temp = FixedRootTemp::new(&root);
    let mut out = Map::new();
    match call(&temp) {
        Ok(v) => out.insert("result".into(), scrub(v, &root_text)),
        Err(e) => out.insert(
            "raised".into(),
            Value::String(
                format!("{}: {}", e.class_name(), e.message()).replace(&root_text, "<TMP>"),
            ),
        ),
    };
    out.insert("tmp".into(), sorted_names(&root));
    let _ = std::fs::remove_dir_all(&root);
    Ok(Frame::Json(Value::Object(out)))
}

fn files_listing(root: &Path) -> Value {
    fn walk(dir: &Path, top: &Path, out: &mut Vec<(String, String)>) {
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in read.filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.is_dir() {
                if dir == top && entry.file_name() == ".git" {
                    continue;
                }
                walk(&path, top, out);
            } else {
                let rel = path
                    .strip_prefix(top)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .into_owned();
                let body = std::fs::read(&path).unwrap_or_default();
                out.push((rel, sha256_hex(&body)));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    Value::Array(
        out.into_iter()
            .map(|(p, s)| Value::Array(vec![Value::String(p), Value::String(s)]))
            .collect(),
    )
}

/// `os.path.relpath(path, start)` for two absolute paths.
fn relpath(path: &Path, start: &Path) -> String {
    let parts = |p: &Path| -> Vec<std::ffi::OsString> {
        p.components()
            .filter_map(|c| match c {
                Component::Normal(n) => Some(n.to_os_string()),
                _ => None,
            })
            .collect()
    };
    let (a, s) = (parts(path), parts(start));
    let common = a.iter().zip(&s).take_while(|(x, y)| x == y).count();
    let mut out: Vec<String> = vec!["..".into(); s.len() - common];
    out.extend(a[common..].iter().map(|p| p.to_string_lossy().into_owned()));
    if out.is_empty() {
        ".".to_owned()
    } else {
        out.join("/")
    }
}

fn lock_body_error(body: Option<&Value>) -> Option<Error> {
    match body {
        Some(Value::Object(m)) => match m.get("raise") {
            Some(Value::String(msg)) if !msg.is_empty() => {
                Some(Error::builtin("RuntimeError", msg.clone()))
            }
            _ => None,
        },
        _ => None,
    }
}

fn identity_ctor(a: &Args<'_>) -> Result<(String, String, Option<PathBuf>), BadRequest> {
    Ok((
        text_arg(a, 1, "work_item_id")?.to_owned(),
        text_arg(a, 2, "now")?.to_owned(),
        a.optional_string(3, "path")?.map(PathBuf::from),
    ))
}

/// The evidence a gap case names: the evidence itself, or `{"from_scan": true, "patch": {...}}`.
fn gap_evidence(
    git: &dyn GitRunner,
    root: &Path,
    work_item_id: &str,
    checkpoint_id: Option<&str>,
    spec: &Value,
) -> Result<Value, BadRequest> {
    let from_scan =
        matches!(spec, Value::Object(m) if m.get("from_scan") == Some(&Value::Bool(true)));
    if !from_scan {
        return Ok(spec.clone());
    }
    let mut evidence =
        match b::scan_identity_reference(git, root, work_item_id, checkpoint_id, None) {
            Err(Error::Workflow(e)) if e.class() == "IdentityReferenceUndecidableError" => {
                match e.attr("evidence") {
                    Some(crate::errors::Attr::Json(v)) => v.clone(),
                    _ => return bad("gap evidence: the scan carried no evidence"),
                }
            }
            _ => return bad("gap evidence: the identity reference is not undecidable here"),
        };
    if let Some(Value::Object(patch)) = spec.get("patch") {
        let Value::Object(ev) = &mut evidence else {
            return bad("gap evidence: not an object");
        };
        for (k, v) in patch {
            if v.is_null() {
                ev.shift_remove(k);
            } else {
                ev.insert(k.clone(), v.clone());
            }
        }
    }
    Ok(evidence)
}

fn gap_literal(
    spec: &Value,
    work_item_id: &str,
    checkpoint_id: Option<&str>,
    evidence: &Value,
) -> Result<Result<Value, Error>, BadRequest> {
    let Value::Object(m) = spec else {
        return Ok(Ok(spec.clone()));
    };
    let Some(derive) = m.get("derive") else {
        return Ok(Ok(spec.clone()));
    };
    let wid = match derive {
        Value::String(s) => str_value(s),
        _ => str_value(work_item_id),
    };
    let cid = checkpoint_id.map_or(Value::Null, str_value);
    Ok(
        identity_reference_gap_authorization_literal(&wid, checkpoint_id.map(|_| &cid), evidence)
            .map(Value::String)
            .map_err(Error::from),
    )
}

/// Runs one 5c op. `Ok(None)` is an unknown op (the caller tries the next module).
pub fn dispatch(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadRequest> {
    let Some(name) = op.strip_prefix("git.") else {
        return crate::state_io_ops::dispatch(op, args, kwargs);
    };
    let git = SystemGit::default();
    let python = SystemGit::with_program(t::system_python_program());
    let a = Args { op, args, kwargs };
    let root_str = |i| a.string(i, "repo_root");
    let root = |i| root_str(i).map(Path::new);
    let head_arg = |i| a.optional_string(i, "head").map(|h| h.unwrap_or("HEAD"));
    let wid_str = |i| a.string(i, "work_item_id");
    let f = match name {
        "discover_trailer_commits" => {
            run_setup(&git, &a, root_str(0)?)?;
            let calls = RefCell::new(Vec::new());
            let mode = a.optional_string(6, "verify")?;
            let work_item_id = a.raw(2, "work_item_id")?;
            let mut checkpoint = |r: &Path, commit: &str, v: &str, _c: &[String]| {
                h::claims_complete(&git, r, commit, v, work_item_id)
            };
            let mut chain_tip = |r: &Path, commit: &str, v: &str, cands: &[String]| {
                t::bundle_generation_record_chain_tip(&git, r, commit, v, cands)
            };
            let mut spy = |r: &Path, commit: &str, v: &str, cands: &[String]| {
                let _ = r;
                calls.borrow_mut().push(Value::Array(vec![
                    str_value(commit),
                    str_value(v),
                    strings(cands.iter().cloned()),
                ]));
                Ok(match mode {
                    Some("true") => true,
                    Some("second") => cands.get(1).is_some_and(|s| s == commit),
                    _ => false,
                })
            };
            let verify: Option<h::Verify<'_>> = match mode {
                None => None,
                Some("checkpoint") => Some(&mut checkpoint),
                Some("chain_tip") => Some(&mut chain_tip),
                Some("true" | "false" | "second") => Some(&mut spy),
                Some(other) => return bad(format!("{op}: unknown verify mode {other}")),
            };
            let result = h::discover_trailer_commits(
                &git,
                root(0)?,
                text_arg(&a, 1, "trailer_key")?,
                work_item_id,
                text_arg(&a, 3, "base_commit")?,
                text_arg(&a, 4, "head")?,
                text_arg(&a, 5, "error_class")?,
                verify,
            );
            let spied = matches!(mode, Some("true" | "false" | "second"));
            frame(result, |pairs| {
                if spied {
                    Frame::Json(object(vec![
                        ("resolved", pairs_value(pairs)),
                        ("calls", Value::Array(calls.borrow().clone())),
                    ]))
                } else {
                    Frame::Json(pairs_value(pairs))
                }
            })
        }
        "discover_checkpoint_commits" => frame(
            h::discover_checkpoint_commits(
                &git,
                root(0)?,
                a.raw(1, "work_item_id")?,
                text_arg(&a, 2, "base_commit")?,
                head_arg(3)?,
            ),
            |p| Frame::Json(pairs_value(p)),
        ),
        "discover_approval_commits" => frame(
            h::discover_approval_commits(
                &git,
                root(0)?,
                text_arg(&a, 1, "trailer_key")?,
                a.raw(2, "work_item_id")?,
                text_arg(&a, 3, "base_commit")?,
                head_arg(4)?,
            ),
            |p| Frame::Json(pairs_value(p)),
        ),
        "discover_plan_approval_commit" | "discover_technical_approval_commit" => {
            let result = if name == "discover_plan_approval_commit" {
                h::discover_plan_approval_commit
            } else {
                h::discover_technical_approval_commit
            }(
                &git,
                root(0)?,
                a.raw(1, "work_item_id")?,
                a.raw(2, "review_content_id")?,
                text_arg(&a, 3, "base_commit")?,
                head_arg(4)?,
            );
            frame(result, |v| v.map_or(Frame::Json(Value::Null), Frame::Str))
        }
        "discover_bundle_generation_record_commits" | "discover_functional_checklist_commits" => {
            let result = if name == "discover_bundle_generation_record_commits" {
                h::discover_bundle_generation_record_commits
            } else {
                h::discover_functional_checklist_commits
            }(
                &git,
                root(0)?,
                a.raw(1, "work_item_id")?,
                text_arg(&a, 2, "base_commit")?,
                head_arg(3)?,
            );
            frame(result, |p| Frame::Json(pairs_value(p)))
        }
        "verify_checkpoint_completions" => frame(
            h::verify_checkpoint_completions(
                &git,
                a.raw(1, "work_item")?,
                root(0)?,
                text_arg(&a, 2, "base_commit")?,
                head_arg(3)?,
            ),
            null,
        ),
        "discover_state_writers" => frame(
            h::discover_state_writers(&git, root(0)?, text_arg(&a, 1, "commit")?),
            |d| {
                Frame::Json(object(vec![
                    (
                        "surface_census",
                        Value::Array(
                            d.surface_census
                                .iter()
                                .map(|e| {
                                    object(vec![
                                        ("path", str_value(&e.path)),
                                        ("mode", str_value(&e.mode)),
                                        ("blob", str_value(&e.blob)),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                    ("writers", strings(d.writers)),
                    ("publisher", Value::String(d.publisher)),
                    ("non_writers", strings(d.non_writers)),
                ]))
            },
        ),
        "discover_review_subject_declarations" => frame(
            h::discover_review_subject_declarations(&git, root(0)?, text_arg(&a, 1, "commit")?),
            |p| Frame::Json(pairs_value(p)),
        ),
        "verify_wfo_state_serialization" => frame(
            h::verify_wfo_state_serialization(&git, root(0)?, text_arg(&a, 1, "commit")?),
            value_frame,
        ),
        "reconciliation_evidence_ids_at_commit" => frame(
            h::reconciliation_evidence_ids_at_commit(
                &git,
                root(0)?,
                text_arg(&a, 1, "commit")?,
                a.raw(2, "work_item_id")?,
            ),
            |pairs| {
                Frame::Json(Value::Array(
                    pairs
                        .into_iter()
                        .map(|(k, v)| Value::Array(vec![k, Value::String(v)]))
                        .collect(),
                ))
            },
        ),
        "committed_item_view" => frame(
            h::committed_item_view(
                &git,
                Path::new(text_arg(&a, 0, "cwd")?),
                text_arg(&a, 1, "rev")?,
                a.raw(2, "work_item_id")?,
            ),
            |v| Frame::Json(v.unwrap_or(Value::Null)),
        ),
        "validate_bundle_generation_record_commit"
        | "validate_legacy_retirement_commit"
        | "validate_resume_implementation_commit" => {
            let validate = match name {
                "validate_bundle_generation_record_commit" => {
                    h::validate_bundle_generation_record_commit
                }
                "validate_legacy_retirement_commit" => h::validate_legacy_retirement_commit,
                _ => h::validate_resume_implementation_commit,
            };
            frame(
                validate(&git, root(0)?, text_arg(&a, 1, "commit")?, wid_str(2)?),
                null,
            )
        }
        "assert_generation_record_terminal_chain_continuity" => frame(
            h::assert_generation_record_terminal_chain_continuity(
                &git,
                root(0)?,
                wid_str(1)?,
                text_arg(&a, 2, "terminal_commit")?,
                a.optional_string(3, "last")?,
            ),
            null,
        ),
        "commit_pending_applying_review_feedback_entry" => {
            run_setup(&git, &a, root_str(0)?)?;
            let attribution = match a.opt(2, "attribution") {
                None | Some(Value::Null) => Vec::new(),
                Some(_) => owned_strings(&a, 2, "attribution")?,
            };
            let result = h::commit_pending_applying_review_feedback_entry(
                &git,
                root(0)?,
                wid_str(1)?,
                &attribution,
            );
            frame(result, |sha| {
                let mut m = vec![("result", sha.map_or(Value::Null, Value::String))];
                m.extend(head_state(root_str(0).unwrap_or(".")));
                Frame::Json(object(m))
            })
        }
        "rollback_plan_approval_transaction" => {
            run_setup(&git, &a, root_str(0)?)?;
            let state_path = a
                .optional_string(KW, "state_path")?
                .unwrap_or(DEFAULT_STATE_PATH);
            let path = a
                .optional_string(KW, "path")?
                .unwrap_or(PLAN_APPROVAL_JOURNAL_PATH);
            let result = h_rollback(&git, &a, root(0)?, state_path, path)?;
            frame(result, |()| {
                let runtime = Path::new(root_str(0).unwrap_or(".")).join(".ai-review/runtime");
                let mut m = vec![("runtime", sorted_names(&runtime))];
                m.extend(head_state(root_str(0).unwrap_or(".")));
                Frame::Json(object(m))
            })
        }
        "load_config" => {
            let config_path = a
                .optional_string(1, "config_path")?
                .unwrap_or(DEFAULT_CONFIG_PATH);
            frame(
                c::load_config(&git, root(0)?, Path::new(config_path)),
                value_frame,
            )
        }
        "scan_views" => {
            run_setup(&git, &a, ".")?;
            frame(
                c::scan_views(&git, a.raw(0, "probe")?, a.raw(1, "work_item_id")?),
                |v| Frame::Json(Value::Array(v)),
            )
        }
        "reservation_liveness" => {
            run_setup(&git, &a, root_str(0)?)?;
            let witness = subst(&git, a.raw(2, "witness")?, root_str(0)?)?;
            let probe = subst(&git, a.raw(3, "probe")?, root_str(0)?)?;
            frame(
                c::reservation_liveness(&git, &witness, &probe),
                |(state, detail)| {
                    Frame::Json(Value::Array(vec![
                        Value::String(state),
                        Value::String(detail),
                    ]))
                },
            )
        }
        "acceptance_cli_context" => {
            if let Some(dir) = a.optional_string(KW, "chdir")? {
                std::env::set_current_dir(dir).map_err(|e| BadRequest(format!("chdir: {e}")))?;
            }
            let cwd = std::env::current_dir().map_err(|e| BadRequest(format!("cwd: {e}")))?;
            let real = py_realpath(&cwd).map_err(|e| BadRequest(format!("realpath: {e}")))?;
            frame(
                c::acceptance_cli_context(&git, &cwd, a.raw(0, "work_item_id")?),
                |(repo_root, state)| {
                    Frame::Json(Value::Array(vec![
                        Value::String(relpath(&repo_root, &real)),
                        state,
                    ]))
                },
            )
        }
        "verify_pinned_worktree_clean" => {
            run_setup(&git, &a, ".")?;
            frame(
                h::verify_pinned_worktree_clean(
                    &git,
                    Path::new(text_arg(&a, 0, "scratch_dir")?),
                    text_arg(&a, 1, "commit")?,
                ),
                null,
            )
        }
        "materialize_pinned_worktree_at_commit" => {
            run_setup(&git, &a, root_str(0)?)?;
            let (r, commit) = (root(0)?, text_arg(&a, 1, "commit")?);
            in_fixed_tmp(|temp| {
                let scratch = h::materialize_pinned_worktree_at_commit(&git, temp, r, commit)?;
                let head = git_stdout(&path_text(&scratch), &["rev-parse", "HEAD"]);
                let hooks = sorted_names(&scratch.join(".git/hooks"));
                let listing = files_listing(&scratch);
                let shown = path_text(&scratch);
                let _ = std::fs::remove_dir_all(&scratch);
                Ok(object(vec![
                    ("scratch", Value::String(shown)),
                    ("files", listing),
                    ("head", Value::String(head.trim().to_owned())),
                    ("hooks", hooks),
                ]))
            })?
        }
        "execute_verifier_isolated" => {
            run_setup(&git, &a, root_str(0)?)?;
            let extra = string_map(&a, 4, "extra_env")?;
            let (r, commit) = (root(0)?, text_arg(&a, 1, "commit")?);
            let census = a.raw(2, "census")?;
            let conformance = text_arg(&a, 3, "conformance_name")?;
            in_fixed_tmp(|temp| {
                h::execute_verifier_isolated(
                    &git,
                    &python,
                    temp,
                    r,
                    commit,
                    census,
                    conformance,
                    &extra,
                )
            })?
        }
        "replay_completion_obligation" => {
            run_setup(&git, &a, root_str(0)?)?;
            let r = root(0)?;
            let (obligation, recorded) = (a.raw(1, "obligation_id")?, a.raw(2, "recorded")?);
            in_fixed_tmp(|temp| {
                h::replay_completion_obligation(&git, &python, temp, r, obligation, recorded)
            })?
        }
        "follow_import_name" => {
            let mut pending = owned_strings(&a, 4, "pending")?;
            let seen: std::collections::BTreeSet<String> =
                owned_strings(&a, 5, "seen")?.into_iter().collect();
            let result = h::follow_import_name(
                &git,
                root(0)?,
                text_arg(&a, 1, "commit")?,
                a.raw(2, "source_root")?,
                text_arg(&a, 3, "dotted_name")?,
                &mut pending,
                &seen,
            );
            frame(result, |()| Frame::Json(strings(pending.clone())))
        }
        "guard_mutation_lock" | "lifecycle_lock" | "identity_gap_lock" => {
            let id_arg = name != "identity_gap_lock";
            let body_index = if id_arg { 2 } else { 1 };
            run_setup(&git, &a, root_str(0)?)?;
            let body = a.opt(body_index, "body");
            let inside = RefCell::new(Value::Null);
            let held_inside = RefCell::new(Value::Null);
            let body_raised = RefCell::new(None::<String>);
            let id = if id_arg {
                match crate::git_transitions_5b::encode_arg(a.raw(1, "work_item_id")?) {
                    Ok(s) => Some(s),
                    Err(e) => return Ok(Some(exception_frame(e))),
                }
            } else {
                None
            };
            let work = || -> Result<(), Error> {
                *inside.borrow_mut() = held_value();
                if let Some(id) = id.filter(|_| name == "lifecycle_lock") {
                    *held_inside.borrow_mut() =
                        Value::Bool(b::lifecycle_lock_held(&git, root(0).map_err(bad_err)?, id)?);
                }
                if let Some(e) = lock_body_error(body) {
                    *body_raised.borrow_mut() = Some(e.message());
                    return Err(e);
                }
                Ok(())
            };
            let result = match (name, id) {
                ("guard_mutation_lock", Some(id)) => {
                    c::guard_mutation_lock(&git, root(0)?, id, work)
                }
                ("lifecycle_lock", Some(id)) => c::lifecycle_lock(&git, root(0)?, id, work),
                _ => c::identity_gap_lock(&git, root(0)?, work),
            };
            let raised = body_raised.borrow().clone();
            let result = match (result, &raised) {
                (Err(e), Some(msg)) if e.class_name() == "RuntimeError" && e.message() == *msg => {
                    Ok(())
                }
                (other, _) => other,
            };
            frame(result, |()| {
                // Only a completed lock reports the held-after probe (its git calls belong to
                // the success path, as in the Python wrapper).
                let held_after = match id {
                    Some(id) if name == "lifecycle_lock" => Value::Bool(
                        root(0)
                            .ok()
                            .and_then(|r| b::lifecycle_lock_held(&git, r, id).ok())
                            .unwrap_or(false),
                    ),
                    _ => Value::Null,
                };
                let mut m = vec![
                    ("inside", inside.borrow().clone()),
                    ("after", held_value()),
                    ("claims", claims_listing(root_str(0).unwrap_or("."))),
                ];
                if let Some(msg) = &raised {
                    m.push(("raised", Value::String(format!("RuntimeError: {msg}"))));
                }
                if name == "lifecycle_lock" {
                    m.push(("held_inside", held_inside.borrow().clone()));
                    m.push(("held_after", held_after));
                }
                if name == "identity_gap_lock" {
                    m.push((
                        "dir",
                        sorted_names(
                            &Path::new(root_str(0).unwrap_or(".")).join(".git/ai-workflow"),
                        ),
                    ));
                }
                Frame::Json(object(m))
            })
        }
        "resolve_claim" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = match crate::git_transitions_5b::encode_arg(a.raw(1, "work_item_id")?) {
                Ok(s) => s,
                Err(e) => return Ok(Some(exception_frame(e))),
            };
            frame(c::resolve_claim(&git, root(0)?, id), |v| {
                Frame::Json(v.unwrap_or(Value::Null))
            })
        }
        "observe_claim" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = match crate::git_transitions_5b::encode_arg(a.raw(1, "work_item_id")?) {
                Ok(s) => s,
                Err(e) => return Ok(Some(exception_frame(e))),
            };
            frame(
                c::observe_claim(&git, root(0)?, id),
                |(oid, claim, error, descriptor)| {
                    Frame::Json(Value::Array(vec![
                        Value::String(oid),
                        claim.unwrap_or(Value::Null),
                        error.map_or(Value::Null, Value::String),
                        descriptor.unwrap_or(Value::Null),
                    ]))
                },
            )
        }
        "write_worktree_identity" | "repair_worktree_identity" => {
            run_setup(&git, &a, root_str(0)?)?;
            let (id, now, path) = identity_ctor(&a)?;
            let path = path.unwrap_or_else(|| PathBuf::from(WORKTREE_IDENTITY_PATH));
            let temp = FixedRootTemp::new(".");
            let result = if name == "write_worktree_identity" {
                c::write_worktree_identity(&git, &temp, root(0)?, &id, &now, &path)
            } else {
                c::repair_worktree_identity(&git, &temp, root(0)?, &id, &now, &path)
            };
            frame(result, |doc| {
                let mut m = vec![("result", doc)];
                m.extend(identity_probe(root_str(0).unwrap_or(".")));
                Frame::Json(object(m))
            })
        }
        "establish_or_repair_identity" => {
            run_setup(&git, &a, root_str(0)?)?;
            let evidence = subst(&git, a.raw(3, "evidence")?, root_str(0)?)?;
            let temp = FixedRootTemp::new(".");
            frame(
                c::establish_or_repair_identity(
                    &git,
                    &temp,
                    root(0)?,
                    wid_str(1)?,
                    text_arg(&a, 2, "now")?,
                    &evidence,
                    text_arg(&a, 4, "operation")?,
                ),
                |()| Frame::Json(object(identity_probe(root_str(0).unwrap_or(".")))),
            )
        }
        "authorize_identity_reference_gap" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid_str(1)?;
            let cid = a.optional_string(2, "checkpoint_id")?;
            let evidence = gap_evidence(&git, root(0)?, id, cid, a.raw(5, "evidence")?)?;
            let literal = match gap_literal(a.raw(4, "user_authorization")?, id, cid, &evidence)? {
                Ok(l) => l,
                Err(e) => return Ok(Some(exception_frame(e))),
            };
            let temp = FixedRootTemp::new(".");
            let now = text_arg(&a, 3, "now")?;
            let mut done = c::authorize_identity_reference_gap(
                &git,
                &temp,
                root(0)?,
                id,
                cid,
                now,
                &literal,
                &evidence,
            );
            if a.opt(KW, "repeat") == Some(&Value::Bool(true)) {
                let repo_path = root(0)?;
                done = done.and_then(|first| {
                    let again = c::authorize_identity_reference_gap(
                        &git,
                        &temp,
                        repo_path,
                        id,
                        cid,
                        &format!("{now}-again"),
                        &literal,
                        &evidence,
                    )?;
                    Ok(Value::Array(vec![first, again]))
                });
            }
            frame(done, |record| {
                Frame::Json(object(vec![
                    ("result", record),
                    ("files", gap_listing(root_str(0).unwrap_or("."))),
                    ("held", held_value()),
                ]))
            })
        }
        "mark_identity_reference_gap_consumed" => {
            run_setup(&git, &a, root_str(0)?)?;
            let temp = FixedRootTemp::new(".");
            frame(
                c::mark_identity_reference_gap_consumed(
                    &git,
                    &temp,
                    root(0)?,
                    a.raw(1, "gap_oid")?,
                ),
                |()| {
                    Frame::Json(object(vec![
                        ("files", gap_listing(root_str(0).unwrap_or("."))),
                        ("held", held_value()),
                    ]))
                },
            )
        }
        "identity_reference_admits" => {
            run_setup(&git, &a, root_str(0)?)?;
            let id = wid_str(1)?;
            let cid = a.optional_string(2, "checkpoint_id")?;
            if let Some(Value::Object(pre)) = a.opt(4, "pre_authorize") {
                let evidence = gap_evidence(
                    &git,
                    root(0)?,
                    id,
                    cid,
                    &object(vec![("from_scan", Value::Bool(true))]),
                )?;
                let literal = match gap_literal(
                    &object(vec![("derive", Value::Bool(true))]),
                    id,
                    cid,
                    &evidence,
                )? {
                    Ok(l) => l,
                    Err(e) => return Ok(Some(exception_frame(e))),
                };
                let now = pre.get("now").and_then(Value::as_str).unwrap_or("");
                let temp = FixedRootTemp::new(".");
                if let Err(e) = c::authorize_identity_reference_gap(
                    &git,
                    &temp,
                    root(0)?,
                    id,
                    cid,
                    now,
                    &literal,
                    &evidence,
                ) {
                    return Ok(Some(exception_frame(e)));
                }
            }
            evidence_frame(
                c::identity_reference_admits(
                    &git,
                    root(0)?,
                    id,
                    cid,
                    a.optional_string(3, "state_rel_path")?,
                ),
                value_frame,
            )
        }
        _ => return crate::git_transitions_5d_ops::dispatch(op, args, kwargs),
    };
    Ok(Some(f))
}

fn bad_err(e: BadRequest) -> Error {
    Error::builtin("RuntimeError", e.0)
}

fn h_rollback(
    git: &dyn GitRunner,
    a: &Args<'_>,
    root: &Path,
    state_path: &str,
    path: &str,
) -> Result<Result<(), Error>, BadRequest> {
    Ok(c::rollback_plan_approval_transaction(
        git,
        root,
        a.string(1, "owner_token")?,
        Path::new(state_path),
        Path::new(path),
    ))
}
