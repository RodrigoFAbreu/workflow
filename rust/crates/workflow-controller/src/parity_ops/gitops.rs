//! Operations of the Git boundary: one, `gitrepo.call`, whose first argument names the function.
//! `rust/parity/components/controller/adapters/gitops_wrappers.py` is its Python side.

use std::path::Path;

use workflow_core::git::Timeout;

use super::{text, Args, BadRequest, Op, Outcome};
use crate::gitrepo::{self, GitRepoError, HeadState, Runner};
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("gitrepo.call", call)];

impl From<GitRepoError> for Outcome {
    fn from(error: GitRepoError) -> Self {
        match error {
            GitRepoError::Refused(error) => error.into(),
            GitRepoError::Raised(error) => Outcome::Exception {
                class: error.class_name().to_owned(),
                message: error.message(),
            },
        }
    }
}

/// How each result type is written.
trait Shown {
    fn shown(self) -> Value;
}

impl Shown for () {
    fn shown(self) -> Value {
        Value::None
    }
}

impl Shown for Value {
    fn shown(self) -> Value {
        self
    }
}

impl Shown for bool {
    fn shown(self) -> Value {
        Value::Bool(self)
    }
}

impl Shown for u64 {
    fn shown(self) -> Value {
        Value::Int(self.to_string())
    }
}

impl Shown for usize {
    fn shown(self) -> Value {
        Value::Int(self.to_string())
    }
}

impl Shown for &str {
    fn shown(self) -> Value {
        Value::Str(self.to_owned())
    }
}

impl Shown for String {
    fn shown(self) -> Value {
        Value::Str(self)
    }
}

impl Shown for HeadState {
    fn shown(self) -> Value {
        let detached = self.detached();
        Value::Dict(vec![
            ("branch".to_owned(), self.branch.shown()),
            ("commit".to_owned(), self.commit.shown()),
            ("detached".to_owned(), detached.shown()),
        ])
    }
}

impl<T: Shown> Shown for Option<T> {
    fn shown(self) -> Value {
        self.map_or(Value::None, Shown::shown)
    }
}

impl<T: Shown> Shown for Vec<T> {
    fn shown(self) -> Value {
        Value::List(self.into_iter().map(Shown::shown).collect())
    }
}

impl<A: Shown, B: Shown> Shown for (A, B) {
    fn shown(self) -> Value {
        Value::List(vec![self.0.shown(), self.1.shown()])
    }
}

impl<A: Shown, B: Shown, C: Shown> Shown for (A, B, C) {
    fn shown(self) -> Value {
        Value::List(vec![self.0.shown(), self.1.shown(), self.2.shown()])
    }
}

impl<A: Shown, B: Shown, C: Shown, D: Shown> Shown for (A, B, C, D) {
    fn shown(self) -> Value {
        let (a, b, c, d) = self;
        Value::List(vec![a.shown(), b.shown(), c.shown(), d.shown()])
    }
}

type Res<T> = Result<T, GitRepoError>;

fn value<T: Shown>(result: Res<T>) -> Outcome {
    result.map_or_else(Outcome::from, |found| Outcome::Value(found.shown()))
}

/// A result that is a dict in Python.
fn dict<T: Shown>(result: Res<Vec<(String, T)>>) -> Outcome {
    let shown = |items: Vec<(String, T)>| {
        let items = items.into_iter().map(|(key, item)| (key, item.shown()));
        Outcome::Value(Value::Dict(items.collect()))
    };
    result.map_or_else(Outcome::from, shown)
}

fn bytes(result: Res<Option<Vec<u8>>>) -> Outcome {
    result.map_or_else(Outcome::from, |found| {
        found.map_or(Outcome::Value(Value::None), Outcome::Bytes)
    })
}

fn list(value: &Value) -> Result<Vec<String>, BadRequest> {
    match value {
        Value::List(items) => items
            .iter()
            .map(|item| Ok(text(item)?.to_owned()))
            .collect(),
        other => Err(BadRequest(format!("expected a list, not {other:?}"))),
    }
}

/// The value of a keyword argument, `None` when it is absent or null.
fn option<'a>(args: &'a Args, name: &str) -> Option<&'a Value> {
    args.optional(usize::MAX, name)
        .filter(|value| !matches!(value, Value::None))
}

pub(super) fn seconds(value: &Value) -> Result<Timeout, BadRequest> {
    match value {
        Value::Float(seconds) => Some(Timeout::Float(*seconds)),
        Value::Int(digits) => digits.parse().map(Timeout::Int).ok(),
        _ => None,
    }
    .ok_or_else(|| BadRequest("timeout must be a number".to_owned()))
}

fn call(args: &Args) -> Result<Outcome, BadRequest> {
    let name = text(args.required(0, "name")?)?;
    // The arguments after the function's name.
    let any = |index: usize| args.required(index + 1, "argument");
    let arg = |index: usize| text(any(index)?);
    let maybe = |index: usize| match any(index)? {
        Value::None => Ok(None),
        given => text(given).map(Some),
    };

    if let Some(timeout) = option(args, "timeout") {
        gitrepo::set_process_timeout_seconds(Some(seconds(timeout)?));
    }
    let custom = match option(args, "env") {
        None => None,
        Some(Value::Dict(items)) => {
            let mut env = gitrepo::git_environ(gitrepo::Work::Read);
            for (name, value) in items {
                env.insert(name.into(), text(value)?.into());
            }
            Some(gitrepo::subprocess_runner(Some(env), None))
        }
        Some(_) => return Err(BadRequest("env must be an object".to_owned())),
    };
    let runner = custom.as_ref().map(|runner| runner as &Runner);
    let quiet = matches!(option(args, "no_optional_locks"), Some(Value::Bool(true)));

    match name {
        "constants" => return Ok(constants()),
        "parse_trailers" => return Ok(value(gitrepo::parse_trailers(arg(0)?))),
        "status_path" => return Ok(Outcome::Value(gitrepo::status_path(arg(0)?).shown())),
        "check_landing_refspec" => return Ok(value(gitrepo::check_landing_refspec(arg(0)?))),
        _ => {}
    }
    let root = Path::new(arg(0)?);
    Ok(match name {
        "head_state" => value(gitrepo::head_state(root, runner, quiet)),
        "ref_commit" => value(gitrepo::ref_commit(root, arg(1)?, runner, quiet)),
        "tag_commit" => value(gitrepo::tag_commit(root, arg(1)?, runner)),
        "is_ancestor" => value(gitrepo::is_ancestor(root, arg(1)?, arg(2)?, runner)),
        "ahead_behind" => value(gitrepo::ahead_behind(root, arg(1)?, arg(2)?, runner)),
        "merge_base" => value(gitrepo::merge_base(root, arg(1)?, arg(2)?, runner)),
        "first_parent_log" => value(gitrepo::first_parent_log(root, arg(1)?, arg(2)?, runner)),
        "first_parent_subjects" => value(gitrepo::first_parent_subjects(
            root,
            maybe(1)?,
            arg(2)?,
            runner,
        )),
        "tracked_changes" => value(gitrepo::tracked_changes(root, runner, quiet)),
        "tracked_change_paths" => value(gitrepo::tracked_change_paths(root, runner, quiet)),
        "untracked_files" => value(gitrepo::untracked_files(root, runner, quiet)),
        "intent_to_add_paths" => value(gitrepo::intent_to_add_paths(root, runner, quiet)),
        "add_intent_to_add" => value(gitrepo::add_intent_to_add(root, &list(any(1)?)?, runner)),
        "tracked_change_digests" => value(gitrepo::tracked_change_digests(root, runner)),
        "commit_parents" => value(gitrepo::commit_parents(root, arg(1)?, runner)),
        "tree_of" => value(gitrepo::tree_of(root, arg(1)?, runner)),
        "commit_subject" => value(gitrepo::commit_subject(root, arg(1)?, runner)),
        "commit_identity" => value(gitrepo::commit_identity(root, arg(1)?, runner)),
        "git_version" => value(gitrepo::git_version(root, runner)),
        "merge_drivers" => value(gitrepo::merge_drivers(root, runner)),
        "merge_tree" => value(gitrepo::merge_tree(root, arg(1)?, arg(2)?, runner)),
        "common_dir" => {
            value(gitrepo::common_dir(root, runner).map(|path| path.to_string_lossy().into_owned()))
        }
        "head_tree_has" => value(gitrepo::head_tree_has(root, arg(1)?, runner)),
        "remote_url" => value(gitrepo::remote_url(root, arg(1)?, runner)),
        "ls_remote" => dict(gitrepo::ls_remote(root, arg(1)?, &list(any(2)?)?, runner)),
        "ls_remote_tags" => dict(gitrepo::ls_remote_tags(root, arg(1)?, runner)),
        "show" => bytes(gitrepo::show(root, arg(1)?, arg(2)?, runner)),
        "commit_trailers" => value(gitrepo::commit_trailers(root, arg(1)?, runner)),
        "commit_message" => bytes(gitrepo::commit_message(root, arg(1)?, runner).map(Some)),
        "tag_message" => bytes(gitrepo::tag_message(root, arg(1)?, runner)),
        "remote_tag_message" => bytes(gitrepo::remote_tag_message(root, arg(1)?, arg(2)?, runner)),
        "worktree_branches" => dict(gitrepo::worktree_branches(root, runner)),
        "fetch" => value(gitrepo::fetch(root, arg(1)?, &list(any(2)?)?, runner)),
        "fetch_branch" => value(gitrepo::fetch_branch(root, arg(1)?, arg(2)?, runner)),
        "create_and_switch" => value(gitrepo::create_and_switch(root, arg(1)?, runner)),
        "switch_at_head" => value(gitrepo::switch_at_head(root, arg(1)?, runner)),
        "switch" => value(gitrepo::switch(root, arg(1)?, runner)),
        "fast_forward" => value(gitrepo::fast_forward(root, arg(1)?, arg(2)?, runner)),
        "config_probe" => {
            let given = list(any(1)?)?;
            let given: Vec<&str> = given.iter().map(String::as_str).collect();
            value(gitrepo::config_probe(root, &given, runner))
        }
        "checkout_branch_at" => value(gitrepo::checkout_branch_at(root, arg(1)?, arg(2)?, runner)),
        "landing_fetch" => value(gitrepo::landing_fetch(
            root,
            Path::new(arg(1)?),
            arg(2)?,
            arg(3)?,
            runner,
        )),
        "landing_merge" => value(gitrepo::landing_merge(root, arg(1)?, runner)),
        "landing_delete_ref" => value(gitrepo::landing_delete_ref(root, arg(1)?, runner)),
        "diff_name_status" => value(gitrepo::diff_name_status(root, arg(1)?, maybe(2)?, runner)),
        "clone_refs" => value(gitrepo::clone_refs(root, runner)),
        "head_symref" => value(gitrepo::head_symref(root, runner)),
        "strict_descendant" => value(gitrepo::strict_descendant(root, arg(1)?, arg(2)?, runner)),
        "range_commits" => {
            let Value::Int(limit) = any(3)? else {
                return Err(BadRequest("limit must be an integer".to_owned()));
            };
            let limit = limit.parse().map_err(|_| BadRequest("limit".to_owned()))?;
            value(gitrepo::range_commits(
                root,
                arg(1)?,
                arg(2)?,
                limit,
                runner,
            ))
        }
        "commit_touches_submodule" => value(gitrepo::commit_touches_submodule(
            root,
            arg(1)?,
            arg(2)?,
            runner,
        )),
        "diff_raw" => value(gitrepo::diff_raw(root, arg(1)?, arg(2)?, runner)),
        "filter_disabling_config" => value(gitrepo::filter_disabling_config(root, runner)),
        "status_counts" => {
            let config = option(args, "config").map_or(Ok(Vec::new()), list)?;
            value(gitrepo::status_counts(root, &config, runner))
        }
        "push_branch" => value(gitrepo::push_branch(root, arg(1)?, arg(2)?, runner)),
        "create_annotated_tag" => {
            let tagger = option(args, "tagger").map(list).transpose()?;
            let tagger = match tagger.as_deref() {
                None => None,
                Some([name, email]) => Some((name.as_str(), email.as_str())),
                Some(_) => return Err(BadRequest("tagger must be a pair".to_owned())),
            };
            value(gitrepo::create_annotated_tag(
                root,
                arg(1)?,
                arg(2)?,
                arg(3)?,
                tagger,
                runner,
            ))
        }
        "remote_tag_commit" => value(gitrepo::remote_tag_commit(root, arg(1)?, arg(2)?, runner)),
        "push_tag" => value(gitrepo::push_tag(root, arg(1)?, arg(2)?, runner)),
        "merge_trunk" => value(gitrepo::merge_trunk(root, arg(1)?, arg(2)?, runner)),
        _ => return Err(BadRequest(format!("no function {name}"))),
    })
}

/// The option sets that callers and tests read.
fn constants() -> Outcome {
    let shown = |items: &[&'static str]| items.to_vec().shown();
    let items = [
        (
            "DEFAULT_TIMEOUT_SECONDS",
            gitrepo::timeout_seconds().py_str().shown(),
        ),
        ("QUIET_READ_OPTIONS", shown(gitrepo::QUIET_READ_OPTIONS)),
        ("DELETED_MARKER", gitrepo::DELETED_MARKER.shown()),
        ("LANDING_CONFIG", shown(gitrepo::LANDING_CONFIG)),
        ("LANDING_FETCH_CONFIG", shown(gitrepo::LANDING_FETCH_CONFIG)),
        ("LANDING_REF_PREFIX", gitrepo::LANDING_REF_PREFIX.shown()),
        ("NO_COMMIT_GRAPH", shown(gitrepo::NO_COMMIT_GRAPH)),
    ];
    let items = items.map(|(name, value)| (name.to_owned(), value));
    Outcome::Value(Value::Dict(items.into()))
}
