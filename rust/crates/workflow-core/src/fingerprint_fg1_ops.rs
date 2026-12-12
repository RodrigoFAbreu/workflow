//! The parity shim's ops for slice FG1 (`fg1.<function>`): one op per function of
//! [`crate::fingerprint_finalize`], taking the JSON arguments of the Python wrappers in
//! `rust/parity/adapters/wrappers/fg1.py` and answering the frame they print.
//!
//! - `setup` (a keyword) lists the step 2c-alpha steps ([`crate::fingerprint_git_ops`]) run in the
//!   repository before the call; `race` lists steps run once, just before the call's first
//!   `git rev-parse --show-toplevel` (the writers' `current_worktree_root_and_head`, between the
//!   first `review_content_id` and its recompute): the Python wrapper runs them from a patched
//!   `current_worktree_root_and_head`.
//! - `current_worktree_root_and_head` answers the root `/parity/worktree` on both sides (its git
//!   call still runs; the wrapper patches the function, the op the `--show-toplevel` output), so a
//!   written manifest and its `bundle_id` do not depend on the run's temporary directory.
//! - The temporary manifest is `.MANIFEST.md.tmp-4242` on both sides (`os.getpid()` is patched in
//!   the wrapper); the closing check's scratch directory is `.fg1-tmp/tmp00000001` under the
//!   working directory (`tempfile` patched; [`FixedRootTemp`] here), removed afterwards; the
//!   quarantine of a withdrawal is `current.rejected-<counter>` (`uuid` patched; [`SequenceIds`]).
//! - A pair is answered as a list, a set as a sorted list, a finalizer's outcome as an object.

use std::cell::Cell;
use std::path::Path;

use serde_json::{Map, Value};

use crate::fingerprint_finalize as ff;
use crate::fingerprint_git_ops::{dict_arg, impl_class_arg, prefix_arg, run_steps, set_arg};
use crate::git::{GitCommand, GitOutput, GitRunner, RunFailure, SystemGit};
use crate::ids::SequenceIds;
use crate::parity_ops::{bad, frame, Args, BadRequest, Frame};
use crate::temp::FixedRootTemp;
use crate::wferr::Error;

const KW: usize = usize::MAX;
/// What `os.getpid()` answers in the wrapper.
pub const PARITY_PID: u32 = 4242;
/// What `current_worktree_root_and_head` answers as the root on both sides: the run's working
/// directory is a fresh temporary path, and `worktree_root:` is hashed into `bundle_id`.
pub const PARITY_WORKTREE_ROOT: &str = "/parity/worktree";
/// The scratch root of the closing check, relative to the working directory.
const TMP_ROOT: &str = ".fg1-tmp";

macro_rules! tri {
    ($r:expr) => {
        match $r {
            Ok(v) => v,
            Err(e) => return Ok(Some(exception(e))),
        }
    };
}

fn exception(e: impl Into<Error>) -> Frame {
    frame::<()>(Err(e.into()), |()| Frame::Json(Value::Null))
}

fn pair(p: (String, String)) -> Frame {
    Frame::Json(Value::Array(vec![p.0.into(), p.1.into()]))
}

fn outcome(o: ff::Outcome) -> Frame {
    Frame::Json(Value::Object(
        o.into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect::<Map<_, _>>(),
    ))
}

/// The real git, with the `race` steps run once before the first `rev-parse --show-toplevel`,
/// whose answer (when git succeeds) is [`PARITY_WORKTREE_ROOT`].
struct RaceGit<'a> {
    inner: SystemGit,
    op: &'a str,
    steps: &'a [Value],
    root: &'a Path,
    fired: Cell<bool>,
    failed: Cell<Option<String>>,
}

impl GitRunner for RaceGit<'_> {
    fn run(&self, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
        if cmd.args != ["rev-parse", "--show-toplevel"] {
            return self.inner.run(cmd);
        }
        if !self.fired.get() {
            self.fired.set(true);
            if let Err(BadRequest(m)) = run_steps(self.op, self.steps, self.root) {
                self.failed.set(Some(m));
            }
        }
        let mut out = self.inner.run(cmd)?;
        if out.status == 0 {
            out.stdout = format!("{PARITY_WORKTREE_ROOT}\n").into_bytes();
        }
        Ok(out)
    }
}

fn steps<'a>(a: &Args<'a>, name: &str) -> Result<&'a [Value], BadRequest> {
    match a.opt(KW, name) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(s)) => Ok(s),
        Some(_) => bad(format!("{}: {name} must be a list", a.op)),
    }
}

fn flag(a: &Args<'_>, name: &str) -> Result<bool, BadRequest> {
    match a.opt(KW, name) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => bad(format!("{}: {name} must be a bool", a.op)),
    }
}

fn opt_value<'a>(a: &Args<'a>, name: &str) -> Option<&'a Value> {
    match a.opt(KW, name) {
        None | Some(Value::Null) => None,
        Some(v) => Some(v),
    }
}

/// The closing check's scratch root: made before the call, removed after it (when empty).
fn with_tmp<T>(f: impl FnOnce(&FixedRootTemp) -> T) -> Result<T, BadRequest> {
    std::fs::create_dir_all(TMP_ROOT).map_err(|e| BadRequest(format!("tmp root: {e}")))?;
    let abs = crate::temp::py_abspath(Path::new(TMP_ROOT))
        .map_err(|e| BadRequest(format!("tmp root: {e}")))?;
    let out = f(&FixedRootTemp::new(abs));
    let _ = std::fs::remove_dir(TMP_ROOT);
    Ok(out)
}

pub fn dispatch(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadRequest> {
    let Some(name) = op.strip_prefix("fg1.") else {
        return Ok(None);
    };
    let a = Args { op, args, kwargs };
    let root = Path::new(a.string(0, "repo_root")?);
    run_steps(op, steps(&a, "setup")?, root)?;
    let git = RaceGit {
        inner: SystemGit::default(),
        op,
        steps: steps(&a, "race")?,
        root,
        fired: Cell::new(false),
        failed: Cell::new(None),
    };
    let f = match name {
        "write_manifest_with_verified_identifiers" => {
            // a Python caller builds the set and the two mappings before the call
            let class = crate::fingerprint_git::PlanClassification {
                protected: tri!(set_arg(&a, 6, "protected")?),
                excluded_paths: tri!(dict_arg(&a, 7, "excluded_paths")?),
                excluded_prefixes: tri!(prefix_arg(&a, 8, "excluded_prefixes")?),
            };
            let pin_dir = a.optional_string(KW, "pin_dir")?;
            frame(
                ff::write_manifest_with_verified_identifiers(
                    &git,
                    root,
                    Path::new(a.string(1, "bundle_dir")?),
                    a.raw(2, "base")?,
                    a.string(3, "work_item_type")?,
                    a.string(4, "work_item_id")?,
                    a.raw(5, "plan_revision")?,
                    &class,
                    flag(&a, "allow_rebind")?,
                    pin_dir.map(Path::new),
                    PARITY_PID,
                ),
                pair,
            )
        }
        "write_manifest_with_verified_identifiers_for_work_item" => {
            let bundle_dir = a.optional_string(KW, "bundle_dir")?;
            let pin_dir = a.optional_string(KW, "pin_dir")?;
            frame(
                ff::write_manifest_with_verified_identifiers_for_work_item(
                    &git,
                    root,
                    a.string(1, "work_item_id")?,
                    opt_value(&a, "base"),
                    flag(&a, "allow_rebind")?,
                    bundle_dir.map(Path::new),
                    pin_dir.map(Path::new),
                    PARITY_PID,
                ),
                pair,
            )
        }
        "write_manifest_with_verified_identifiers_implementation_stage" => {
            let class = tri!(impl_class_arg(&a, 6)?);
            let null = Value::Null;
            frame(
                ff::write_manifest_with_verified_identifiers_implementation_stage(
                    &git,
                    root,
                    Path::new(a.string(1, "bundle_dir")?),
                    a.raw(2, "base")?,
                    a.raw(3, "head")?,
                    a.raw(4, "work_item_type")?,
                    a.string(5, "work_item_id")?,
                    &class,
                    flag(&a, "allow_rebind")?,
                    opt_value(&a, "implementation_revision").unwrap_or(&null),
                    opt_value(&a, "reviewed_implementation_head").unwrap_or(&null),
                    PARITY_PID,
                ),
                pair,
            )
        }
        "write_manifest_with_verified_identifiers_implementation_stage_for_work_item" => {
            let head = Value::String("HEAD".into());
            frame(
                ff::write_manifest_with_verified_identifiers_implementation_stage_for_work_item(
                    &git,
                    root,
                    a.string(1, "work_item_id")?,
                    a.raw(2, "base")?,
                    a.opt(KW, "head").unwrap_or(&head),
                    flag(&a, "allow_rebind")?,
                    PARITY_PID,
                ),
                pair,
            )
        }
        "_closing_bundle_generation_check" => {
            let pin_dir = a.optional_string(KW, "pin_dir")?;
            let bundle_dir = Path::new(a.string(1, "bundle_dir")?);
            let archive = Path::new(a.string(2, "archive_path")?);
            let stage = a.string(3, "stage")?;
            let work_item_id = a.optional_string(4, "work_item_id")?;
            with_tmp(|temp| {
                frame(
                    ff::closing_bundle_generation_check(
                        &git,
                        root,
                        bundle_dir,
                        archive,
                        stage,
                        work_item_id,
                        pin_dir.map(Path::new),
                        temp,
                    ),
                    |(id, detail)| {
                        Frame::Json(Value::Array(vec![
                            id.map_or(Value::Null, Value::String),
                            detail.map_or(Value::Null, Value::String),
                        ]))
                    },
                )
            })?
        }
        "finalize_bundle_generation" => {
            let bundle_dir = Path::new(a.string(1, "bundle_dir")?);
            let archive = Path::new(a.string(2, "archive_path")?);
            let stage = a.string(3, "stage")?;
            let work_item_id = a.optional_string(4, "work_item_id")?;
            let ids = SequenceIds::new();
            with_tmp(|temp| {
                frame(
                    ff::finalize_bundle_generation(
                        &git,
                        root,
                        bundle_dir,
                        archive,
                        stage,
                        work_item_id,
                        temp,
                        &ids,
                    ),
                    outcome,
                )
            })?
        }
        "finalize_staged_plan_bundle_generation" => {
            let work_item_id = a.string(1, "work_item_id")?;
            let token = a.raw(2, "token")?;
            with_tmp(|temp| {
                frame(
                    ff::finalize_staged_plan_bundle_generation(
                        &git,
                        root,
                        work_item_id,
                        token,
                        temp,
                    ),
                    outcome,
                )
            })?
        }
        "_consumed_plan_review_content_ids_of" => frame(
            ff::consumed_plan_review_content_ids_of(&git, root, a.string(1, "work_item_id")?),
            |mut ids| {
                ids.sort();
                Frame::Json(Value::Array(ids.into_iter().map(Value::String).collect()))
            },
        ),
        _ => return bad(format!("unknown op {op:?}")),
    };
    if let Some(m) = git.failed.take() {
        return bad(format!("race: {m}"));
    }
    Ok(Some(f))
}
