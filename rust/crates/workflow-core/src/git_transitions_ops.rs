//! The parity shim's ops for step 5a (`git.<function>`): one op per ported
//! function of [`crate::git_transitions`], taking the JSON arguments of the
//! Python wrapper in `rust/parity/adapters/parity_wrappers.py` (`g5a_*`) and
//! returning the frame it would print.
//!
//! A path argument is a plain string; bytes are `{"b64": ...}`; a set result is
//! the sorted list, a tuple result a list.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Map, Value};

use crate::git::SystemGit;
use crate::git_state::{Scope, DEFAULT_STATE_PATH};
use crate::git_transitions as t;
use crate::parity_ops::{bad, frame, null, Args, BadRequest, Frame};
use crate::temp::SystemTempRoot;

fn strings_value<I: IntoIterator<Item = String>>(items: I) -> Value {
    Value::Array(items.into_iter().map(Value::String).collect())
}

/// A decoded value as Python's `py_call` frames it: a `str` is `#str`, anything else JSON.
fn value_frame(v: Value) -> Frame {
    match v {
        Value::String(s) => Frame::Str(s),
        other => Frame::Json(other),
    }
}

fn set_frame(set: BTreeSet<String>) -> Frame {
    Frame::Json(strings_value(set))
}

fn opt_str_frame(v: Option<String>) -> Frame {
    v.map_or(Frame::Json(Value::Null), Frame::Str)
}

/// `os.path.abspath`, for the driver ops whose Python wrapper makes the directory
/// absolute (the driver puts it on `sys.path` while its `cwd` is inside it).
fn abs(p: &Path) -> Result<std::path::PathBuf, BadRequest> {
    crate::temp::py_abspath(p).map_err(|e| BadRequest(format!("abspath: {e}")))
}

/// The index (`git ls-files -s`) and `HEAD` after a mutating call, for the `_probe` ops.
fn after_state(git: &SystemGit, root: &Path) -> Result<Value, crate::wferr::Error> {
    use crate::git::{run_text, GitEnv};
    let index = run_text(git, &["git", "ls-files", "-s"], root, GitEnv::Inherit)?;
    let head = run_text(git, &["git", "rev-parse", "HEAD"], root, GitEnv::Inherit)?;
    let mut m = Map::new();
    m.insert("index".into(), Value::String(index));
    m.insert(
        "head".into(),
        Value::String(crate::pyfmt::py_strip(&head).to_owned()),
    );
    Ok(Value::Object(m))
}

/// A list of strings argument as owned strings.
pub(crate) fn owned_strings(a: &Args<'_>, i: usize, name: &str) -> Result<Vec<String>, BadRequest> {
    Ok(a.strings(i, name)?.into_iter().map(str::to_owned).collect())
}

pub(crate) fn string_map(
    a: &Args<'_>,
    i: usize,
    name: &str,
) -> Result<Vec<(String, String)>, BadRequest> {
    match a.opt(i, name) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Object(m)) => m
            .iter()
            .map(|(k, v)| match v {
                Value::String(s) => Ok((k.clone(), s.clone())),
                _ => bad(format!("{}: {name} must hold strings", a.op)),
            })
            .collect(),
        Some(_) => bad(format!("{}: {name} must be an object or null", a.op)),
    }
}

/// Runs one 5a op. `Ok(None)` is an unknown op (the caller tries the next module).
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
    let temp = SystemTempRoot;
    let a = Args { op, args, kwargs };
    let root = |i| a.string(i, "repo_root").map(Path::new);
    // Keyword-only arguments are looked up by name only.
    const KW: usize = usize::MAX;
    let f = match name {
        "first_parent_commits_ordered" => {
            let head = a.optional_string(1, "head")?.unwrap_or("HEAD");
            frame(t::first_parent_commits_ordered(&git, root(0)?, head), |v| {
                Frame::Json(strings_value(v))
            })
        }
        "checkpoint_commit_claims_complete" => frame(
            t::checkpoint_commit_claims_complete(
                &git,
                root(0)?,
                a.string(1, "commit")?,
                a.string(2, "checkpoint_id")?,
                a.string(3, "work_item_id")?,
            ),
            |b| Frame::Json(Value::Bool(b)),
        ),
        "git_path_set" => {
            let argv = a.strings(0, "args")?;
            frame(t::git_path_set(&git, &argv, root(1)?), |set| {
                let mut out = Vec::new();
                for units in set {
                    let text: Option<String> = units.into_iter().map(char::from_u32).collect();
                    match text {
                        Some(s) => out.push(s),
                        None => {
                            return Frame::Exception(
                                "UnicodeEncodeError: surrogates not allowed (git.git_path_set op)"
                                    .into(),
                            )
                        }
                    }
                }
                Frame::Json(strings_value(out))
            })
        }
        "verify_committed_blob_sha256" => frame(
            t::verify_committed_blob_sha256(
                &git,
                root(0)?,
                a.string(1, "commit")?,
                a.string(2, "rel_path")?,
                a.string(3, "expected_sha256")?,
            ),
            null,
        ),
        "rollback_plan_approval_write" | "rollback_plan_approval_write_probe" => {
            let done = t::rollback_plan_approval_write(
                &git,
                root(0)?,
                a.string(1, "state_path")?,
                &a.bytes(2, "pre_write_bytes")?,
                a.boolean(KW, "commit_created")?,
            );
            if name.ends_with("_probe") {
                let repo = root(0)?;
                frame(done.and_then(|()| after_state(&git, repo)), Frame::Json)
            } else {
                frame(done, null)
            }
        }
        "verify_committed_plan_approval_state_blob" => frame(
            t::verify_committed_plan_approval_state_blob(
                &git,
                root(0)?,
                a.string(1, "commit")?,
                a.string(2, "expected_sha256")?,
                a.optional_string(KW, "state_path")?
                    .unwrap_or(DEFAULT_STATE_PATH),
            ),
            null,
        ),
        "materialize_plan_approval_state" => frame(
            t::materialize_plan_approval_state(
                &git,
                &temp,
                root(0)?,
                a.string(1, "commit")?,
                a.string(2, "expected_sha256")?,
                a.optional_string(KW, "state_path")?
                    .unwrap_or(DEFAULT_STATE_PATH),
            ),
            null,
        ),
        "git_identity" => frame(t::git_identity(&git, root(0)?), |(a, b, c)| {
            Frame::Json(strings_value([a, b, c]))
        }),
        "origination_reference_commits" => frame(
            t::origination_reference_commits(&git, root(0)?, a.string(1, "state_rel_path")?),
            |v| Frame::Json(strings_value(v)),
        ),
        "worktree_git_dir" => frame(t::worktree_git_dir(&git, root(0)?), Frame::Str),
        "committed_checkpoint_status" => frame(
            t::committed_checkpoint_status(
                &git,
                root(0)?,
                a.string(1, "work_item_id")?,
                a.string(2, "checkpoint_id")?,
                a.optional_string(KW, "state_rel_path")?,
            ),
            |v| value_frame(v.unwrap_or(Value::Null)),
        ),
        "registered_worktrees" => frame(t::registered_worktrees(&git, root(0)?), |v| {
            Frame::Json(Value::Array(v.into_iter().map(Value::Object).collect()))
        }),
        "workflow_release_version_key" => {
            frame(t::workflow_release_version_key(a.raw(0, "version")?), |v| {
                Frame::Json(v.map_or(Value::Null, Value::Array))
            })
        }
        "committed_blob" => frame(
            t::committed_blob(
                &git,
                root(0)?,
                a.string(1, "rev")?,
                a.string(2, "rel_path")?,
            ),
            |v| v.map_or(Frame::Json(Value::Null), Frame::Bytes),
        ),
        "rev_sha" => frame(
            t::rev_sha(&git, root(0)?, a.string(1, "rev")?),
            opt_str_frame,
        ),
        "symbolic_head_branch" => frame(t::symbolic_head_branch(&git, root(0)?), opt_str_frame),
        "find_probed_worktree" => frame(
            t::find_probed_worktree(
                &git,
                a.raw(0, "probe")?,
                a.raw(1, "root")?,
                a.raw(2, "git_dir")?,
            ),
            |v| value_frame(v.unwrap_or(Value::Null)),
        ),
        "dirty_paths" => frame(t::dirty_paths(&git, root(0)?), set_frame),
        "changed_paths_between" => frame(
            t::changed_paths_between(&git, root(0)?, a.string(1, "base")?, a.string(2, "head")?),
            set_frame,
        ),
        "activation_event_description" => {
            let event = match a.raw(1, "event")? {
                Value::Array(e) if e.len() == 3 => e,
                _ => return bad("git.activation_event_description: event must be a 3-list"),
            };
            let (Some(kind), Some(commit)) = (event[0].as_str(), event[2].as_str()) else {
                return bad("git.activation_event_description: kind and commit must be strings");
            };
            let dest = match &event[1] {
                Value::Null => None,
                Value::String(s) => Some(s.as_str()),
                _ => return bad("git.activation_event_description: destination must be str|null"),
            };
            frame(
                t::activation_event_description(&git, root(0)?, kind, dest, commit),
                |(on, text)| Frame::Json(Value::Array(vec![Value::Bool(on), Value::String(text)])),
            )
        }
        "ls_tree_at_commit" => frame(
            t::ls_tree_at_commit(
                &git,
                root(0)?,
                a.string(1, "commit")?,
                a.string(2, "prefix")?,
            ),
            |v| {
                Frame::Json(Value::Array(
                    v.into_iter()
                        .map(|e| {
                            let mut m = Map::new();
                            m.insert("path".into(), Value::String(e.path));
                            m.insert("mode".into(), Value::String(e.mode));
                            m.insert("blob".into(), Value::String(e.blob));
                            Value::Object(m)
                        })
                        .collect(),
                ))
            },
        ),
        "load_and_run_named_test" => frame(
            t::load_and_run_named_test(&python, &temp, &abs(root(0)?)?, a.string(1, "test_id")?),
            |(ok, detail)| Frame::Json(Value::Array(vec![Value::Bool(ok), detail])),
        ),
        "highest_missing_test_item" => {
            let plan = a
                .optional_string(KW, "plan_path")?
                .unwrap_or("docs/ai-workflow/WORKFLOW_V2_PLAN.md");
            frame(
                t::highest_missing_test_item(&git, root(0)?, a.string(1, "commit")?, plan),
                |digits| {
                    Frame::Json(serde_json::from_str(&digits).expect("canonical digits are JSON"))
                },
            )
        }
        "git_show_json_at_commit" => frame(
            t::git_show_json_at_commit(
                &git,
                root(0)?,
                a.string(1, "commit")?,
                a.string(2, "rel_path")?,
            ),
            |v| value_frame(v.unwrap_or(Value::Null)),
        ),
        "git_ls_tree_blobs" => frame(
            t::git_ls_tree_blobs(
                &git,
                a.string(0, "scratch_dir").map(Path::new)?,
                a.string(1, "commit")?,
            ),
            |m| {
                Frame::Json(Value::Object(
                    m.into_iter()
                        .map(|(path, (mode, blob))| {
                            (
                                path,
                                Value::Array(vec![Value::String(mode), Value::String(blob)]),
                            )
                        })
                        .collect(),
                ))
            },
        ),
        "run_named_test_in_scratch" => frame(
            t::run_named_test_in_scratch(
                &python,
                &temp,
                &abs(a.string(0, "scratch_dir").map(Path::new)?)?,
                a.string(1, "test_id")?,
            ),
            |(ok, detail)| Frame::Json(Value::Array(vec![Value::Bool(ok), detail])),
        ),
        "materialize_census" => {
            let census = match a.raw(2, "census")? {
                Value::Array(c) => c.as_slice(),
                _ => return bad("git.materialize_census: census must be a list"),
            };
            frame(
                t::materialize_census(
                    &git,
                    a.string(0, "scratch_dir").map(Path::new)?,
                    root(1)?,
                    census,
                ),
                null,
            )
        }
        "run_verifier_driver" => frame(
            t::run_verifier_driver(
                &python,
                &temp,
                a.string(0, "scratch_dir").map(Path::new)?,
                a.string(1, "driver_src")?,
                &string_map(&a, KW, "extra_env")?,
            ),
            value_frame,
        ),
        "bundle_generation_record_chain_tip" => frame(
            t::bundle_generation_record_chain_tip(
                &git,
                root(0)?,
                a.string(1, "commit")?,
                a.string(2, "value")?,
                &owned_strings(&a, 3, "candidates")?,
            ),
            |b| Frame::Json(Value::Bool(b)),
        ),
        "work_item_field_diff" => frame(
            t::work_item_field_diff(
                &git,
                root(0)?,
                a.string(1, "commit")?,
                a.string(2, "work_item_id")?,
            ),
            |keys| Frame::Json(Value::Array(keys)),
        ),
        "forbidden_state_mutation" => frame(
            t::forbidden_state_mutation(
                &git,
                root(0)?,
                a.string(1, "commit")?,
                a.string(2, "work_item_id")?,
            ),
            opt_str_frame,
        ),
        "verify_legacy_branch_reconciliation" => frame(
            t::verify_legacy_branch_reconciliation(
                &git,
                root(0)?,
                a.string(KW, "reviewed_content_commit")?,
                a.string(KW, "required_active_milestone_substring")?,
                a.optional_string(KW, "head")?.unwrap_or("HEAD"),
                a.optional_string(KW, "active_milestone_path")?
                    .unwrap_or("docs/ACTIVE_MILESTONE.md"),
            ),
            null,
        ),
        "discover_legacy_retirement_commit" => frame(
            t::discover_legacy_retirement_commit(
                &git,
                root(0)?,
                a.string(1, "work_item_id")?,
                a.optional_string(2, "head")?.unwrap_or("HEAD"),
            ),
            opt_str_frame,
        ),
        "commit_top_level_diff" => frame(
            t::commit_top_level_diff(&git, root(0)?, a.string(1, "commit")?),
            |(changed, before, after)| {
                Frame::Json(Value::Array(vec![Value::Array(changed), before, after]))
            },
        ),
        "assert_index_clean_apart_from_state" => {
            frame(t::assert_index_clean_apart_from_state(&git, root(0)?), null)
        }
        "stage_state_for_commit" | "stage_state_for_commit_probe" => {
            let scope = match a.raw(1, "scope")? {
                Value::String(s) => Scope::WorkItem(s.clone()),
                Value::Array(items) => Scope::TopLevel(
                    items
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect(),
                ),
                _ => return bad("git.stage_state_for_commit: scope must be a string or a list"),
            };
            let done = t::stage_state_for_commit(&git, root(0)?, &scope);
            if name.ends_with("_probe") {
                let repo = root(0)?;
                frame(done.and_then(|()| after_state(&git, repo)), Frame::Json)
            } else {
                frame(done, null)
            }
        }
        "head_sha" => frame(t::head_sha(&git, root(0)?), Frame::Str),
        "assert_staged_path_set_within" => frame(
            t::assert_staged_path_set_within(&git, root(0)?, a.raw(1, "expected_paths")?),
            null,
        ),
        "assert_committed_path_set_matches" => {
            // The Python wrapper passes `tuple(expected_paths)`, which raises before git runs.
            let expected = match crate::pyfmt::ops::py_iter(a.raw(2, "expected_paths")?) {
                Ok(items) => Value::Array(items),
                Err(e) => return Ok(Some(frame::<()>(Err(e.into()), null))),
            };
            frame(
                t::assert_committed_path_set_matches(
                    &git,
                    root(0)?,
                    a.string(1, "commit")?,
                    &expected,
                ),
                null,
            )
        }
        _ => return crate::git_transitions_5b_ops::dispatch(op, args, kwargs),
    };
    Ok(Some(f))
}
