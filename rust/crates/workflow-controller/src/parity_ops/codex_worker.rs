//! The operations of the sandbox and of the clone of a Codex worker: `codex_worker_sandbox.run` and
//! `codex_worker_tree.run`, each a list of `[NAME, ARG, ...]`.
//! `rust/parity/components/controller/adapters/codex_worker_wrappers.py` is the Python side and
//! describes the values.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::Path;

use workflow_core::git::{GitError, GitOutput, SpawnError};
use workflow_core::pyfmt::splitlines;
use workflow_platform::process::Interrupts;

use super::codex_sandbox::{build, of_layout, readable_roots, shown_text, with_targets};
use super::contract::{dict, list};
use super::functional::{answered, field, items, number, optional, raw, string, strings, Answer};
use super::functional_run::{all_shown, path, shell, shown};
use super::{text, Args, BadRequest, Op, Outcome};
use crate::codex_worker_sandbox::{self as ws, Worker, WorkerLayout};
use crate::codex_worker_tree::{self as tree, Runners, TreeError};
use crate::functional_review::ReviewError;
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[
    ("codex_worker_sandbox.run", sandbox_calls),
    ("codex_worker_tree.run", tree_calls),
];

/// The digests that the calls of a scene keep under a name.
type Kept = HashMap<String, Value>;

fn layout(value: &Value) -> Result<WorkerLayout, BadRequest> {
    let [root, job] = items(value)? else {
        return Err(BadRequest("a layout has two parts".to_owned()));
    };
    Ok(WorkerLayout::new(&path(root)?, path(job)?))
}

/// A digest: the name of one that was kept, or the digest itself.
fn digest<'a>(value: &'a Value, kept: &'a Kept) -> Result<&'a Value, BadRequest> {
    let Value::Str(name) = value else {
        return Ok(value);
    };
    let missing = || BadRequest(format!("nothing is kept as {name}"));
    kept.get(name).ok_or_else(missing)
}

fn sandbox_call(name: &str, args: &[Value], kept: &mut Kept) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let done = |()| Value::None;
    Ok(match name {
        "sh" => shell(text(any(0))?)?,
        "constants" => {
            let expected = ws::PROBE_EXPECTED.map(|(name, want)| (name, string(want)));
            let either = ws::PROBE_INFORMATIONAL.map(|name| (name, strings(&["REFUSED", "WROTE"])));
            let mut banned = ws::BANNED_FLAGS;
            banned.sort_unstable();
            let timeout = Value::int(ws::LISTING_TIMEOUT.as_secs() as i64);
            dict(vec![
                ("PROFILE", string(ws::PROFILE)),
                ("LISTING_TIMEOUT", timeout),
                ("BANNED_FLAGS", strings(&banned)),
                ("PROBE_EXPECTED", dict(expected.to_vec())),
                ("PROBE_INFORMATIONAL", dict(either.to_vec())),
            ])
        }
        "readable_roots" => readable_roots::<Worker>(any(0))?,
        "build" => build::<Worker>(any(0))?,
        "probe_command" => {
            let marker = text(any(1))?;
            with_targets(any(0), |targets| {
                Ok(shown_text(&ws::probe_command(targets, marker)?))
            })?
        }
        "judge" => strings(&ws::judge(&String::from_utf8_lossy(&raw(any(0))?))),
        "check_worktree" => ws::check_worktree(&path(any(0))?).map(done)?,
        "nested_git_entries" => all_shown(&ws::nested_git_entries(&path(any(0))?)?),
        "check_nested" => ws::check_nested(&path(any(0))?).map(done)?,
        "guard_digest" => {
            let taken = ws::guard_digest(&path(any(1))?, any(2).truthy())?;
            kept.insert(text(any(0))?.to_owned(), taken.clone());
            taken
        }
        "guard_digest_like" => ws::guard_digest_like(&path(any(0))?, digest(any(1), kept)?)?,
        "check_guard" => ws::check_guard(digest(any(0), kept)?, digest(any(1), kept)?).map(done)?,
        "layout" => {
            let layout = layout(any(0))?;
            dict(vec![
                ("base", shown(layout.base())),
                ("worktree", shown(layout.worktree())),
                ("home", shown(layout.home())),
                ("codex_home", shown(layout.codex_home())),
                ("last_message", shown(layout.last_message())),
                ("bin", shown(layout.bin())),
                ("scratch", shown(layout.scratch())),
                ("scratch_tmp", shown(layout.scratch_tmp())),
                ("fake_logs", shown(layout.fake_logs())),
                ("rel", shown(layout.rel(&["a", "b"]))),
            ])
        }
        _ => of_layout(name, &layout(any(0))?, args.get(1..).unwrap_or_default())?,
    })
}

fn sandbox_calls(args: &Args) -> Result<Outcome, BadRequest> {
    let mut kept = Kept::new();
    let mut answers = Vec::new();
    for request in items(args.required(0, "requests")?)? {
        let [name, args @ ..] = items(request)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        let answer = answered(sandbox_call(text(name)?, args, &mut kept))?;
        answers.push(dict(vec![answer]));
    }
    Ok(Outcome::Value(Value::List(answers)))
}

fn shown_prepared(prepared: &tree::Prepared) -> Answer {
    let Value::Dict(mut block) = prepared.to_value() else {
        return Err(BadRequest("a block is a table".to_owned()).into());
    };
    let now = ws::guard_digest_like(&prepared.path, &prepared.guard)?;
    // Which files a new `.git` has depends on Git.
    for (key, value) in &mut block {
        if let (true, Value::Dict(guard)) = (key == "guard", value) {
            for (key, value) in guard {
                if key == "entries" {
                    let config = value.get("config").and_then(|record| match record {
                        Value::Str(record) => record.split(' ').next(),
                        _ => None,
                    });
                    *value = dict(vec![
                        ("config", optional(config)),
                        ("same_now", Value::Bool(prepared.guard == now)),
                    ]);
                }
            }
        }
    }
    Ok(Value::Dict(block))
}

/// What a call of the clone gives, with `CodexTreeError` for its refusals.
fn tree_answer<T>(
    result: tree::Result<T>,
    show: impl FnOnce(T) -> Answer,
) -> Result<(&'static str, Value), BadRequest> {
    let raised = |error: ReviewError| answered(Err(error.into()));
    match result {
        Ok(value) => answered(show(value)),
        Err(TreeError::Refused(error)) => {
            let code = tree::CodexTreeError::CODE;
            let refusal = dict(vec![
                ("class", string(code)),
                ("code", string(code)),
                ("message", string(error.message)),
                ("evidence", Value::Dict(error.evidence)),
            ]);
            Ok(("refused", refusal))
        }
        Err(TreeError::Raised(error)) => raised(ReviewError::Raised(error)),
        Err(TreeError::Interrupted) => raised(ReviewError::Interrupted),
    }
}

fn tree_call(name: &str, args: &[Value]) -> Result<(&'static str, Value), BadRequest> {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let interrupts = Interrupts::never();
    match name {
        "sh" => return answered(shell(text(any(0))?)),
        "constants" => {
            let causes = tree::CAUSES.map(tree::Cause::name);
            let shown = dict(vec![
                ("CAUSES", strings(&causes)),
                ("WORKER_AUTHOR_NAME", string(tree::WORKER_AUTHOR_NAME)),
                ("WORKER_AUTHOR_EMAIL", string(tree::WORKER_AUTHOR_EMAIL)),
            ]);
            return Ok(("ok", shown));
        }
        "environment" => {
            let runner = tree::scrubbed_runner(&path(any(0))?);
            let done = runner(&["/usr/bin/env".into()]);
            let done = done.map_err(|error| BadRequest(error.to_string()))?;
            let output = String::from_utf8_lossy(&done.stdout);
            let mut lines = splitlines(&output, false);
            lines.sort_unstable();
            return Ok(("ok", strings(&lines)));
        }
        "managed_hooks" => {
            let runner = tree::scrubbed_runner(Path::new("/"));
            let hooks = tree::managed_hooks(&path(any(0))?, Some(&runner));
            let hooks = hooks.map_err(|error| BadRequest(error.to_string()))?;
            return Ok(("ok", strings(&hooks)));
        }
        "runtime_is_inside" => {
            let inside = tree::runtime_is_inside(&path(any(0))?, &path(any(1))?);
            return tree_answer(inside.map_err(TreeError::from), |is| Ok(Value::Bool(is)));
        }
        _ => {}
    }
    let (root, layout) = (path(any(0))?, layout(any(1))?);
    if name == "managed_dirty" {
        return tree_answer(tree::managed_dirty(&root, &layout, &interrupts), |dirty| {
            Ok(dict(vec![
                ("tracked_changes", strings(&dirty.tracked_changes)),
                ("untracked", strings(&dirty.untracked)),
            ]))
        });
    }
    let (base, given) = (text(any(2))?, any(3));
    let allowed = match field(given, "allow_dirty") {
        Value::None => None,
        allowed => Some(list(allowed)?),
    };
    let options = tree::Options {
        read_only: field(given, "read_only").truthy(),
        allow_dirty: allowed.as_deref(),
        workflow_metadata: field(given, "workflow_metadata").truthy(),
    };
    match name {
        "check_managed" => {
            let branch = tree::check_managed(&root, &layout, base, &options, &interrupts);
            tree_answer(branch, |branch| Ok(string(branch)))
        }
        "prepare" => {
            let prepared = tree::prepare(&root, &layout, base, &options, &interrupts);
            tree_answer(prepared, |prepared| shown_prepared(&prepared))
        }
        "commands" => {
            let asked = RefCell::new(Vec::new());
            let record = |kind: &'static str, argv: &[OsString]| {
                let argv = std::iter::once(string(kind)).chain(argv.iter().map(shown));
                asked.borrow_mut().push(Value::List(argv.collect()));
            };
            let own = tree::scrubbed_runner(&layout.base());
            let how = any(4);
            let fails_at = match field(how, "at") {
                Value::None => None,
                at => Some(number(at)?),
            };
            let ends = |argv: &[OsString]| {
                let is_clone = |argv: &&Value| matches!(argv, Value::List(argv) if argv.first() == Some(&string("plain")));
                let done = asked.borrow().iter().filter(is_clone).count() as i64;
                if fails_at != Some(done) {
                    return own(argv);
                }
                match field(how, "stderr") {
                    Value::Str(stderr) => Ok(GitOutput {
                        status: 3,
                        stdout: Vec::new(),
                        stderr: stderr.clone().into_bytes(),
                    }),
                    _ => Err(GitError::Spawn(SpawnError {
                        errno: SpawnError::ENOENT,
                        filename_repr: "'git'".to_owned(),
                    })),
                }
            };
            let quiet = tree::scrubbed_runner(&layout.base());
            let runners = Runners {
                managed: &|argv: &[OsString]| {
                    record("without locks", argv);
                    quiet(argv)
                },
                clone: &|argv: &[OsString]| {
                    record("plain", argv);
                    ends(argv)
                },
            };
            let done = tree::prepare_with(&root, &layout, base, &options, &runners, &interrupts);
            tree_answer(done, |_| Ok(Value::List(asked.take())))
        }
        other => Err(BadRequest(format!("no call {other}"))),
    }
}

fn tree_calls(args: &Args) -> Result<Outcome, BadRequest> {
    let mut answers = Vec::new();
    for request in items(args.required(0, "requests")?)? {
        let [name, args @ ..] = items(request)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        answers.push(dict(vec![tree_call(text(name)?, args)?]));
    }
    Ok(Outcome::Value(Value::List(answers)))
}
