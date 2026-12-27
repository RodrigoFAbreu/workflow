//! The operation of the carry of an apply role's files: `codex_carry.run`, a list of `[NAME, ARG, ...]`.
//! `rust/parity/components/controller/adapters/codex_carry_wrappers.py` is the Python side and describes
//! the values.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;

use workflow_core::errors::WorkflowError;
use workflow_core::git::{GitError, GitOutput, SpawnError};
use workflow_platform::process::Interrupts;

use super::contract::{dict, entries};
use super::functional::{field, items, number, optional, raw, string, strings, Failure};
use super::functional_run::{path, shell, shown};
use super::{text, Args, BadRequest, Op, Outcome};
use crate::codex_carry::{self as carry, CarrySet, CarryStop, OutPlan, Recovery, Runners, Sources};
use crate::codex_worker_sandbox::WorkerLayout;
use crate::codex_worker_tree::scrubbed_runner;
use crate::errors::{ControllerError, ErrorKind};
use crate::gitrepo::{git_environ, subprocess_runner, Runner, Work};
use crate::protocol::Digests;
use crate::review;
use crate::review_recorder::Stage;
use crate::runtime::Raised;
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("codex_carry.run", calls)];

enum Stop {
    Case(BadRequest),
    Carry(CarryStop),
}

impl From<BadRequest> for Stop {
    fn from(error: BadRequest) -> Self {
        Stop::Case(error)
    }
}

impl<E: Into<CarryStop>> From<E> for Stop {
    fn from(error: E) -> Self {
        Stop::Carry(error.into())
    }
}

type Answer<T = Value> = Result<T, Stop>;

fn script(text: &str) -> Result<Value, BadRequest> {
    shell(text).map_err(|error| match error {
        Failure::Case(error) => error,
        Failure::Review(_) => BadRequest("the script failed".to_owned()),
    })
}

fn refusal(class: &str, code: &str, message: String, evidence: Vec<(String, Value)>) -> Value {
    dict(vec![
        ("class", string(class)),
        ("code", string(code)),
        ("message", string(message)),
        ("evidence", Value::Dict(evidence)),
    ])
}

/// What a call gave: `ok`, `refused` or `raised`.
fn outcome(answer: Result<Value, CarryStop>) -> Value {
    use crate::codex_worker_tree::CodexTreeError;

    let (kind, value) = match answer {
        Ok(value) => ("ok", value),
        Err(CarryStop::Refused(error)) => {
            let code = carry::CarryError::CODE;
            (
                "refused",
                refusal(code, code, error.message, error.evidence),
            )
        }
        Err(CarryStop::NoClone(error)) => {
            let code = CodexTreeError::CODE;
            (
                "refused",
                refusal(code, code, error.message, error.evidence),
            )
        }
        Err(CarryStop::Raised(Raised::Refusal(error))) => {
            let (class, code) = (error.kind.class_name(), error.kind.code());
            (
                "refused",
                refusal(class, code, error.message, error.evidence),
            )
        }
        Err(CarryStop::Raised(error)) => {
            ("raised", string(format!("{}: {error}", error.class_name())))
        }
        Err(CarryStop::Interrupted) => ("raised", string("KeyboardInterrupt: ")),
    };
    dict(vec![(kind, value)])
}

/// The commands that a call ran, and the faults of the case.
struct Watched<'a> {
    faults: Vec<(&'a Value, Cell<i64>)>,
    asked: RefCell<Vec<Value>>,
}

impl<'a> Watched<'a> {
    fn new(options: &'a Value) -> Result<Self, BadRequest> {
        let faults = match field(options, "faults") {
            Value::None => &[],
            faults => items(faults)?,
        };
        Ok(Watched {
            faults: faults.iter().map(|fault| (fault, Cell::new(0))).collect(),
            asked: RefCell::default(),
        })
    }

    fn run(&self, kind: &str, real: &Runner, argv: &[OsString]) -> Result<GitOutput, GitError> {
        let words = argv.iter().map(shown);
        let words = [string(kind)].into_iter().chain(words);
        self.asked.borrow_mut().push(Value::List(words.collect()));
        let command: Vec<_> = argv.iter().map(|arg| arg.to_string_lossy()).collect();
        let command = format!("{kind} {}", command.join(" "));
        for (fault, seen) in &self.faults {
            let when = field(fault, "when");
            if !matches!(when, Value::Str(when) if command.contains(when)) {
                continue;
            }
            seen.set(seen.get() + 1);
            if seen.get() != number(field(fault, "nth")).unwrap_or(1) {
                continue;
            }
            if let Value::Str(before) = field(fault, "before") {
                script(before).unwrap_or_else(|_| panic!("the script failed: {before}"));
            }
            if field(fault, "missing").truthy() {
                return Err(GitError::Spawn(SpawnError {
                    errno: SpawnError::ENOENT,
                    filename_repr: "'git'".to_owned(),
                }));
            }
            if let Ok(status) = number(field(fault, "exit")) {
                let output = |key: &str| match field(fault, key) {
                    Value::Str(text) => text.clone().into_bytes(),
                    _ => Vec::new(),
                };
                return Ok(GitOutput {
                    status: status as i32,
                    stdout: output("stdout"),
                    stderr: output("stderr"),
                });
            }
        }
        real(argv)
    }

    /// Calls `call` with the runners of a carry, watched when the case wants that.
    fn with<T>(
        &self,
        options: &Value,
        layout: &WorkerLayout,
        call: impl FnOnce(&Runners) -> T,
    ) -> T {
        let real = subprocess_runner(Some(git_environ(Work::Read)), None);
        let clone = scrubbed_runner(&layout.base());
        let quiet = scrubbed_runner(&layout.base());
        let managed = |argv: &[OsString]| self.run("managed", &real, argv);
        let is_watched =
            *field(options, "faults") != Value::None || field(options, "commands").truthy();
        call(&Runners {
            managed: is_watched.then_some(&managed),
            clone: &|argv| self.run("clone", &clone, argv),
            quiet: &|argv| self.run("quiet", &quiet, argv),
        })
    }
}

/// What the calls of a scene keep under a name.
#[derive(Default)]
struct Kept {
    sets: HashMap<String, CarrySet>,
    blocks: HashMap<String, Value>,
    plans: HashMap<String, OutPlan>,
}

fn find<'a, T>(kept: &'a HashMap<String, T>, name: &Value) -> Result<&'a T, BadRequest> {
    let name = text(name)?;
    let missing = || BadRequest(format!("nothing is kept as {name}"));
    kept.get(name).ok_or_else(missing)
}

fn sources(value: &Value) -> Result<Option<Sources>, BadRequest> {
    match value {
        Value::None => Ok(None),
        Value::Dict(items) => {
            let sources = items
                .iter()
                .map(|(key, data)| Ok((key.clone(), raw(data)?)));
            sources.collect::<Result<_, _>>().map(Some)
        }
        other => Err(BadRequest(format!("expected sources, not {other:?}"))),
    }
}

fn digests(options: &Value) -> Result<Option<Digests>, BadRequest> {
    match field(options, "digests") {
        Value::None => Ok(None),
        digests => Ok(Some(entries(digests)?.into_iter().collect())),
    }
}

fn shown_set(set: &CarrySet) -> Value {
    let stage = match set.stage {
        Stage::Plan => "plan",
        Stage::Implementation => "implementation",
    };
    let members: Vec<&str> = set.members().collect();
    dict(vec![
        ("role", string(set.role.as_str())),
        ("stage", string(stage)),
        ("work_item_id", string(set.work_item_id.as_str())),
        ("members", strings(&members)),
        ("named", strings(&set.named)),
        ("item_root", string(set.item_root.as_str())),
        ("derived_names", strings(&set.derived_names)),
        ("derived_prefixes", strings(&set.derived_prefixes)),
    ])
}

fn shown_plan(plan: &OutPlan) -> Value {
    let write = |write: &carry::Write| {
        Value::List(vec![
            string(write.rel.as_str()),
            write.sha256.clone(),
            write.mode.clone(),
        ])
    };
    let state = plan.state.as_ref().map(|state| {
        dict(vec![
            ("before", state.before.clone()),
            ("after", state.after.clone()),
        ])
    });
    dict(vec![
        (
            "writes",
            Value::List(plan.writes.iter().map(write).collect()),
        ),
        ("state", state.unwrap_or(Value::None)),
    ])
}

fn shown_outcome(outcome: carry::Outcome) -> Vec<(&'static str, Value)> {
    vec![
        ("written", strings(&outcome.written)),
        ("state_written", Value::Bool(outcome.state_written)),
    ]
}

/// The exception of a callback that the case names: `{"error": CLASS, "text": TEXT}`.
fn failure(fault: &Value) -> Raised {
    let message = match field(fault, "text") {
        Value::Str(text) => text.as_str(),
        _ => "",
    };
    match field(fault, "error") {
        Value::Str(class) if class == "OSError" => {
            WorkflowError::builtin("OSError", message).into()
        }
        Value::Str(class) if class == "GitOperationError" => {
            ControllerError::new(ErrorKind::GitOperationError, message).into()
        }
        _ => WorkflowError::builtin("RuntimeError", message).into(),
    }
}

/// Sets or deletes the field of a block at a path of keys.
fn edit(value: &mut Value, keys: &[Value], new: Option<&Value>) -> Result<(), BadRequest> {
    let bad = || BadRequest("the block has no such field".to_owned());
    let (key, below) = keys.split_first().ok_or_else(bad)?;
    let key = text(key)?;
    let Value::Dict(fields) = value else {
        return Err(bad());
    };
    let at = fields.iter().position(|(name, _)| name == key);
    match (at, new) {
        (Some(at), _) if !below.is_empty() => edit(&mut fields[at].1, below, new)?,
        (Some(at), Some(new)) => fields[at].1 = new.clone(),
        (Some(at), None) => drop(fields.remove(at)),
        (None, Some(new)) if below.is_empty() => fields.push((key.to_owned(), new.clone())),
        _ => return Err(bad()),
    }
    Ok(())
}

/// The calls that change a block: the answer has what the call gave, the block after it and each block
/// that was to be stored.
fn with_block(name: &str, args: &[Value], kept: &mut Kept) -> Result<Value, BadRequest> {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let (key, options) = (text(any(0))?, any(1));
    let of = |name: &str| field(options, name);
    let mut block = find(&kept.blocks, any(0))?.clone();
    let stored = RefCell::new(Vec::new());
    let mut persist = |block: &Value| -> review::Result<()> {
        let mut entry = vec![("block", block.clone())];
        let is_now = |value: &Value| *field(value, "stage") == *field(block, "stage");
        let hook = of("on_persist");
        if is_now(hook) {
            if let Value::Str(text) = field(hook, "run") {
                let printed = script(text).unwrap_or_else(|_| panic!("the script failed: {text}"));
                entry.push(("printed", printed));
            }
        }
        stored.borrow_mut().push(dict(entry));
        if is_now(hook) && *field(hook, "error") != Value::None {
            return Err(failure(hook).into());
        }
        Ok(())
    };
    let interrupts = Interrupts::never();
    let watched = Watched::new(options)?;
    let place = |name: &str| match of(name) {
        Value::None => Ok(PathBuf::new()),
        value => path(value),
    };
    let root = place("root")?;
    let layout = WorkerLayout::new(&place("runtime")?, "job1");
    let digests = digests(options)?;
    let given = match name {
        "mark_worker_ran" => carry::mark_worker_ran(&mut block, &mut persist).map(|()| Value::None),
        "carry_in" => {
            let set = find(&kept.sets, of("set"))?;
            let prepared = watched.with(options, &layout, |runners| {
                carry::carry_in_with(
                    &root,
                    &layout,
                    set,
                    &mut block,
                    &mut persist,
                    runners,
                    &interrupts,
                )
            });
            prepared.map(|prepared| {
                dict(vec![
                    ("path", shown(&prepared.path)),
                    ("branch", string(prepared.branch)),
                    ("base", string(prepared.base)),
                ])
            })
        }
        "write_out" => {
            let set = find(&kept.sets, of("set"))?;
            let plan = find(&kept.plans, of("plan"))?;
            let written = carry::write_out(
                &root,
                &layout,
                set,
                &mut block,
                plan,
                &mut persist,
                digests.as_ref(),
                &interrupts,
            );
            written.map(|outcome| dict(shown_outcome(outcome)))
        }
        "recover" => {
            let set = find(&kept.sets, of("set"))?;
            let stage = field(&block, "stage").clone();
            let before_write = || {
                let hook = of("before_write");
                if let Value::Str(text) = field(hook, "run") {
                    let _ = script(text).unwrap_or_else(|_| panic!("the script failed: {text}"));
                }
                match field(hook, "error") {
                    Value::None => Ok(()),
                    _ => Err(CarryStop::Raised(failure(hook))),
                }
            };
            let done = watched.with(options, &layout, |runners| {
                carry::recover_with(
                    &root,
                    &layout,
                    set,
                    &mut block,
                    of("worker_started").truthy(),
                    &mut persist,
                    digests.as_ref(),
                    before_write,
                    runners,
                    &interrupts,
                )
            });
            done.map(|recovery| match recovery {
                Recovery::NotStarted => {
                    dict(vec![("action", string("not_started")), ("stage", stage)])
                }
                Recovery::Done => dict(vec![("action", string("done")), ("stage", stage)]),
                Recovery::CarriedOut(outcome) => {
                    let mut items =
                        vec![("action", string("carried_out")), ("stage", string("done"))];
                    items.extend(shown_outcome(outcome));
                    dict(items)
                }
            })
        }
        other => return Err(BadRequest(format!("no call {other}"))),
    };
    let mut answer = vec![
        ("result", outcome(given)),
        ("block", block.clone()),
        ("stored", Value::List(stored.take())),
    ];
    if field(options, "commands").truthy() {
        answer.push(("commands", Value::List(watched.asked.take())));
    }
    kept.blocks.insert(key.to_owned(), block);
    Ok(dict(answer))
}

fn constants() -> Value {
    let roles = carry::ROLES.map(|(name, stage)| {
        let stage = match stage {
            Stage::Plan => "plan",
            Stage::Implementation => "implementation",
        };
        (name, string(stage))
    });
    dict(vec![
        ("ROLES", dict(roles.into())),
        ("CAUSES", strings(&carry::CAUSES.map(carry::Cause::name))),
        ("STAGES_IN_ORDER", strings(&carry::STAGES_IN_ORDER)),
        ("STATE_PATH", string(carry::STATE_PATH)),
        ("ITEM_ROOT", string(carry::ITEM_ROOT)),
        ("IN_DIRS", strings(&carry::IN_DIRS)),
        ("ITEM_ROOT_DERIVED", strings(&carry::ITEM_ROOT_DERIVED)),
        (
            "ITEM_ROOT_DERIVED_PREFIXES",
            strings(&carry::ITEM_ROOT_DERIVED_PREFIXES),
        ),
    ])
}

fn call(name: &str, args: &[Value], kept: &mut Kept) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let interrupts = Interrupts::never();
    Ok(match name {
        "sh" => script(text(any(0))?)?,
        "constants" => constants(),
        "workflow_names" => {
            let names = carry::workflow_names(sources(any(0))?.as_ref());
            dict(vec![
                ("prefixes", strings(&names.staging_prefixes)),
                ("changes_file", optional(names.changes_file)),
                ("baseline_folder", optional(names.baseline_folder)),
            ])
        }
        "verified_sources" => match carry::verified_sources(&path(any(0))?)? {
            None => Value::None,
            Some(sources) => {
                let shown = |(key, data): (String, Vec<u8>)| {
                    Value::List(vec![string(key), string(String::from_utf8_lossy(&data))])
                };
                Value::List(sources.into_iter().map(shown).collect())
            }
        },
        "compute" => {
            let options = any(4);
            let root = path(any(1))?;
            let sources = match field(options, "verified").truthy() {
                true => carry::verified_sources(&root)?,
                false => sources(field(options, "sources"))?,
            };
            let set = carry::compute(&root, text(any(2))?, text(any(3))?, sources.as_ref())?;
            let shown = shown_set(&set);
            kept.sets.insert(text(any(0))?.to_owned(), set);
            shown
        }
        "is_derived" => {
            let set = find(&kept.sets, any(0))?;
            let paths = items(any(1))?.iter();
            let shown = paths.map(|path| Ok(Value::Bool(set.is_derived(text(path)?))));
            Value::List(shown.collect::<Result<_, BadRequest>>()?)
        }
        "check_dirty" => {
            let set = find(&kept.sets, any(1))?;
            strings(&carry::check_dirty(&path(any(0))?, set, None, &interrupts)?)
        }
        "commit_pending" => {
            let options = any(3);
            let watched = Watched::new(options)?;
            let layout = WorkerLayout::new("/".as_ref(), "job1");
            let (root, wid) = (path(any(0))?, text(any(1))?);
            let (head, digests) = (text(any(2))?, digests(options)?);
            string(watched.with(options, &layout, |runners| {
                let digests = digests.as_ref();
                carry::commit_pending_with(&root, wid, head, digests, runners.managed, &interrupts)
            })?)
        }
        "read_member" => {
            let found = carry::read_member(&path(any(0))?, path(any(1))?)?;
            let member = found.map(|member| {
                let data = String::from_utf8_lossy(&member.data).into_owned();
                Value::List(vec![string(data), Value::int(member.mode.into())])
            });
            member.unwrap_or(Value::None)
        }
        "collect_in" => {
            let (root, set) = (path(any(0))?, find(&kept.sets, any(1))?);
            let runtime = match any(2) {
                Value::None => None,
                runtime => Some(path(runtime)?),
            };
            let carried = carry::collect_in(&root, set, None, runtime.as_deref(), &interrupts)?;
            let shown = |file: &carry::Carried| {
                Value::List(vec![
                    shown(&file.rel),
                    string(file.digest.as_str()),
                    Value::int(file.member.mode.into()),
                ])
            };
            Value::List(carried.files.iter().map(shown).collect())
        }
        "start_block" => {
            let set = find(&kept.sets, any(1))?;
            let block = carry::start_block(set, text(any(2))?, text(any(3))?);
            kept.blocks.insert(text(any(0))?.to_owned(), block.clone());
            block
        }
        "copy_block" => {
            let block = find(&kept.blocks, any(1))?.clone();
            kept.blocks.insert(text(any(0))?.to_owned(), block);
            Value::None
        }
        "edit_block" => {
            let name = text(any(0))?;
            let mut block = find(&kept.blocks, any(0))?.clone();
            for change in items(any(1))? {
                match items(change)? {
                    [keys] => edit(&mut block, items(keys)?, None)?,
                    [keys, new] => edit(&mut block, items(keys)?, Some(new))?,
                    _ => return Err(BadRequest("a change is [KEYS, VALUE]".to_owned()).into()),
                }
            }
            kept.blocks.insert(name.to_owned(), block);
            Value::None
        }
        "check_out" => {
            let options = any(1);
            let block = find(&kept.blocks, any(0))?;
            let set = find(&kept.sets, field(options, "set"))?;
            let root = path(field(options, "root"))?;
            let layout = WorkerLayout::new(&path(field(options, "runtime"))?, "job1");
            let watched = Watched::new(options)?;
            let plan = watched.with(options, &layout, |runners| {
                carry::check_out_with(&root, &layout, set, block, runners, &interrupts)
            })?;
            let mut shown = shown_plan(&plan);
            if let (true, Value::Dict(items)) = (field(options, "commands").truthy(), &mut shown) {
                items.push(("commands".to_owned(), Value::List(watched.asked.take())));
            }
            if let Value::Str(name) = field(options, "keep") {
                kept.plans.insert(name.clone(), plan);
            }
            shown
        }
        "managed_entry" => carry::managed_entry(&path(any(0))?, text(any(1))?)?,
        "not_written" => {
            let block = find(&kept.blocks, any(0))?;
            strings(&carry::not_written(block, &path(any(1))?)?)
        }
        "remove_carry" => {
            let layout = WorkerLayout::new(&path(any(0))?, "job1");
            optional(carry::remove_carry(&layout))
        }
        other => with_block(other, args, kept)?,
    })
}

/// Makes each call and lists the outcomes.
fn calls(args: &Args) -> Result<Outcome, BadRequest> {
    let mut kept = Kept::default();
    let mut answers = Vec::new();
    for request in items(args.required(0, "requests")?)? {
        let [name, args @ ..] = items(request)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        answers.push(match call(text(name)?, args, &mut kept) {
            Ok(value) => outcome(Ok(value)),
            Err(Stop::Carry(stop)) => outcome(Err(stop)),
            Err(Stop::Case(error)) => return Err(error),
        });
    }
    Ok(Outcome::Value(Value::List(answers)))
}
