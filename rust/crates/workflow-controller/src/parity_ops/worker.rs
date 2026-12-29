//! Operations of `worker` and `anchor`. The Python side is
//! `rust/parity/components/controller/adapters/worker_wrappers.py`; its docstring says how a
//! `/proc` tree is written. The word `own` stands for this process's id or group, so that no real
//! number is in a result.

mod children;
pub(super) mod script;

use std::ffi::OsStr;
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::PyInt;
use workflow_core::sys_access;

use super::{text, Args, BadRequest, Op, Outcome};
use crate::value::Value;
use crate::worker::{self, int_of, int_text, int_value, ProcessAnswer, ProcessContext};
use crate::worker_stream::WorkerStream;
use crate::{anchor, runtime::Raised};

pub(super) const OPS: &[(&str, Op)] = &[("worker.batch", batch)];

type Answer = Result<Value, Raised>;
type Call = fn(&Args) -> Result<Answer, BadRequest>;

const CALLS: &[(&str, Call)] = &[
    ("constants", |_| Ok(Ok(constants()))),
    ("task_tokens", |a| {
        let tokens = worker::task_tokens(arg_text(a, 0)?);
        Ok(Ok(Value::List(tokens.into_iter().map(string).collect())))
    }),
    ("assert_not_user_only", |a| {
        let checked = worker::assert_not_user_only(arg_text(a, 0)?);
        Ok(checked.map(|()| Value::None).map_err(Raised::from))
    }),
    ("extract_fields", |a| {
        let parsed = Some(arg(a, 0)?).filter(|v| !matches!(v, Value::None));
        let fields = worker::extract_fields(parsed);
        let items = fields.into_iter().map(|(k, v)| (k.to_owned(), v));
        Ok(Ok(Value::Dict(items.collect())))
    }),
    ("worker_argv", worker_argv),
    ("task_line", |a| {
        let line = worker::task_line(arg_text(a, 0)?);
        Ok(line.map(Value::Str).map_err(Raised::from))
    }),
    ("quiescence", |a| {
        let mut stream = WorkerStream::new();
        let fed = stream.feed(arg_text(a, 0)?.as_bytes());
        Ok(fed.map_err(Raised::from).map(|()| {
            let seconds = worker::quiescence_confirm_seconds(&stream);
            Value::List(vec![Value::Bool(stream.quiescent()), Value::Float(seconds)])
        }))
    }),
    ("read_stream", |a| {
        in_tree(a, |root| {
            let read = worker::read_stream(&root.join(arg_text(a, 1)?));
            Ok(read.map(Value::Str).map_err(|e| shown(e, root)))
        })
    }),
    ("parse_stat", |a| {
        let stat = worker::parse_stat(arg_text(a, 0)?);
        Ok(Ok(stat.map_or(string("no answer"), |stat| {
            let ids = [&stat.pgrp, &stat.start_ticks, &stat.session, &stat.ppid];
            let mut fields = vec![Value::Str(stat.state.clone())];
            fields.extend(ids.map(int_value));
            Value::List(fields)
        })))
    }),
    ("machine_id", |a| {
        in_tree(a, |root| {
            let id = worker::machine_id(&root.join(arg_text(a, 1)?));
            Ok(Ok(id.map_or(Value::None, Value::Str)))
        })
    }),
    ("identity_alive", |a| {
        in_tree(a, |root| {
            let alive = worker::identity_alive(root, arg(a, 1)?, arg(a, 2)?);
            Ok(Ok(alive.map_or(Value::None, Value::Bool)))
        })
    }),
    ("proc_form", |a| {
        in_tree(a, |root| {
            let (pid, pgid, ticks) = numbers(a)?;
            let answer = worker::proc_form(root, &pid, &pgid, ticks.as_ref());
            Ok(answer
                .map(|answer| answer.map_or(Value::None, process_answer))
                .map_err(Raised::from))
        })
    }),
    ("process_test", |a| {
        in_tree(a, |root| {
            let (pid, pgid, ticks) = numbers(a)?;
            let answer = worker::process_test(root, &pid, &pgid, ticks.as_ref());
            Ok(answer.map(process_answer).map_err(Raised::from))
        })
    }),
    ("assess", assess),
    ("capture", capture),
    ("daemon_pattern", |a| {
        let pattern = anchor::daemon_pattern(&strings(arg(a, 0)?)?);
        Ok(Ok(pattern.map_or(Value::None, string)))
    }),
    ("cmdline", |a| {
        in_tree(a, |root| {
            let words = anchor::read_cmdline(root, &int_text(&number(arg(a, 1)?)?));
            Ok(Ok(Value::List(words.into_iter().map(Value::Str).collect())))
        })
    }),
    ("worker_gone", |a| {
        in_tree(a, |root| {
            let gone = anchor::worker_gone(
                root,
                true,
                &number(arg(a, 1)?)?,
                ticks(arg(a, 2)?)?.as_ref(),
            );
            Ok(Ok(Value::Bool(gone)))
        })
    }),
    ("tagged_process_alive", |a| {
        in_tree(a, |root| {
            let alive = anchor::tagged_process_alive(root, true, OsStr::new(arg_text(a, 1)?));
            Ok(alive.map(Value::Bool).map_err(Raised::from))
        })
    }),
    ("supervisor_attached", |a| {
        in_tree(a, |root| {
            let path = root.join(arg_text(a, 1)?);
            let _held = held(&path, arg(a, 2)?)?;
            Ok(Ok(Value::Bool(anchor::supervisor_attached(&path))))
        })
    }),
    ("orphaned", |a| {
        in_tree(a, |root| {
            let (pid, ticks) = (number(arg(a, 1)?)?, ticks(arg(a, 2)?)?);
            let (tag, path) = (OsStr::new(arg_text(a, 3)?), root.join(arg_text(a, 4)?));
            let _held = held(&path, arg(a, 5)?)?;
            let orphan = anchor::orphaned(root, true, &pid, ticks.as_ref(), tag, &path);
            Ok(orphan.map(Value::Bool).map_err(Raised::from))
        })
    }),
    ("anchor_arguments", |a| {
        let seconds = |at| match arg(a, at)? {
            Value::None => Ok(None),
            Value::Float(x) => Ok(Some(*x)),
            other => Err(BadRequest(format!("expected seconds, not {other:?}"))),
        };
        let small = |at| {
            let n = number(arg(a, at)?)?.to_i64();
            n.and_then(|n| i32::try_from(n).ok())
                .ok_or_else(|| BadRequest("expected a C int".to_owned()))
        };
        let words = anchor::command(
            small(0)?,
            small(1)?,
            ticks(arg(a, 2)?)?.as_ref(),
            arg_text(a, 3)?,
            Path::new(arg_text(a, 4)?),
            seconds(5)?,
            seconds(6)?,
        );
        // The program and what selects the anchor differ.
        let words = words[2..]
            .iter()
            .map(|word| string(&word.to_string_lossy()));
        Ok(Ok(Value::List(words.collect())))
    }),
];

/// Runs each `[name, arguments]` of the one argument.
fn batch(args: &Args) -> Result<Outcome, BadRequest> {
    let mut results = Vec::new();
    for call in list(arg(args, 0)?)? {
        let [name, arguments] = list(call)? else {
            return Err(BadRequest("expected [name, arguments]".to_owned()));
        };
        let name = text(name)?;
        let (_, function) = CALLS
            .iter()
            .chain(children::CALLS)
            .chain(script::CALLS)
            .find(|(known, _)| *known == name)
            .ok_or_else(|| BadRequest(format!("unknown call {name:?}")))?;
        let answer = function(&Args {
            args: list(arguments)?.to_vec(),
            kwargs: Vec::new(),
        })?;
        results.push(answer.unwrap_or_else(raised));
    }
    Ok(Outcome::Value(Value::List(results)))
}

fn raised(e: Raised) -> Value {
    let mut items = vec![
        ("exception".to_owned(), string(e.class_name())),
        ("message".to_owned(), Value::Str(e.to_string())),
    ];
    if let Raised::Refusal(e) = e {
        items.push(("evidence".to_owned(), Value::Dict(e.evidence)));
    }
    Value::Dict(items)
}

fn constants() -> Value {
    let strings = |items: &[&str]| Value::List(items.iter().map(|s| string(s)).collect());
    let mut commands = worker::USER_ONLY_COMMANDS;
    commands.sort_unstable();
    let daemons = worker::RECOGNISED_DAEMONS.map(|(kind, value)| strings(&[kind, value]));
    let items = [
        ("USER_ONLY_COMMANDS", strings(&commands)),
        (
            "WORKER_LIFECYCLE_NOTE",
            string(worker::WORKER_LIFECYCLE_NOTE),
        ),
        ("OWNERSHIP_VAR", string(worker::OWNERSHIP_VAR)),
        ("RECOGNISED_DAEMONS", Value::List(daemons.into())),
        ("CONTEXT_FIELDS", strings(&worker::CONTEXT_FIELDS)),
        (
            "_QUIESCENCE_CONFIRM_SECONDS",
            Value::Float(worker::QUIESCENCE_CONFIRM_SECONDS),
        ),
        (
            "_NOTIFICATION_CONFIRM_SECONDS",
            Value::Float(worker::NOTIFICATION_CONFIRM_SECONDS),
        ),
        (
            "outcomes",
            strings(&[
                worker::SUCCESS,
                worker::FAILURE,
                worker::AMBIGUOUS,
                worker::INTERRUPTED,
            ]),
        ),
        (
            "verdicts",
            strings(&[worker::ACTIVE, worker::INACTIVE, worker::UNVERIFIABLE]),
        ),
        (
            "answers",
            strings(&[worker::LIVE, worker::NOT_LIVE, worker::POSSIBLY_LIVE]),
        ),
        (
            "ANCHOR_POLL_SECONDS",
            Value::Float(anchor::ANCHOR_POLL_SECONDS),
        ),
        (
            "ANCHOR_ORPHAN_SECONDS",
            Value::Float(anchor::ANCHOR_ORPHAN_SECONDS),
        ),
    ];
    Value::Dict(items.map(|(name, value)| (name.to_owned(), value)).into())
}

fn worker_argv(a: &Args) -> Result<Answer, BadRequest> {
    let optional = |at| match arg(a, at)? {
        Value::None => Ok(None),
        value => text(value).map(Some),
    };
    let tools = match arg(a, 4)? {
        Value::None => Vec::new(),
        tools => strings(tools)?,
    };
    let argv = worker::worker_argv(
        arg_text(a, 0)?,
        arg_text(a, 1)?,
        optional(2)?,
        optional(3)?,
        &tools,
    );
    Ok(Ok(Value::List(argv.into_iter().map(Value::Str).collect())))
}

fn assess(a: &Args) -> Result<Answer, BadRequest> {
    in_tree(a, |root| {
        let mut recorded = arg(a, 1)?.clone();
        let own = own_group()?;
        if let Value::Dict(items) = &mut recorded {
            for (_, value) in items.iter_mut().filter(|(key, _)| key == "pgid") {
                if *value == string("own") {
                    *value = int_value(&own);
                }
            }
        }
        let current = arg(a, 2)?;
        let field = |name| match current.get(name) {
            Some(Value::Str(text)) => Some(text.clone()),
            _ => None,
        };
        let current = ProcessContext {
            boot_id: field("boot_id"),
            pid_namespace: field("pid_namespace"),
            hostname: field("hostname"),
            machine_id: field("machine_id"),
        };
        let assessment = worker::assess_in_context(root, &recorded, current);
        Ok(assessment
            .map(|assessment| hide(assessment.to_dict(), &int_value(&own)))
            .map_err(Raised::from))
    })
}

/// `value` with the group `own` in its `recorded` part shown as `own`.
fn hide(mut value: Value, own: &Value) -> Value {
    if let Value::Dict(items) = &mut value {
        for (key, item) in items {
            if key == "recorded" {
                *item = hide(item.clone(), own);
            } else if key == "pgid" && matches!(item, Value::Int(_)) && item == own {
                *item = string("own");
            }
        }
    }
    value
}

/// `[pid is right, pgid, start_ticks, the names, the context is the one read now]`.
fn capture(a: &Args) -> Result<Answer, BadRequest> {
    in_tree(a, |root| {
        let own = std::process::id();
        let pid = match arg(a, 1)? {
            Value::Str(word) if word == "own" => i64::from(own),
            other => number(other)?.to_i64().unwrap_or(-1),
        };
        let pid = i32::try_from(pid).map_err(|e| BadRequest(e.to_string()))?;
        let captured = worker::capture_worker_process(root, pid);
        let own_group = own_group()?;
        let same_context = captured.context == worker::read_process_context();
        let dict = captured.to_dict();
        let Value::Dict(items) = &dict else {
            unreachable!("a record is a dict")
        };
        let get = |name| dict.get(name).cloned().unwrap_or(Value::None);
        Ok(Ok(Value::List(vec![
            Value::Bool(get("pid") == Value::int(pid.into())),
            match get("pgid") {
                pgid if pgid == int_value(&own_group) => string("own"),
                pgid => pgid,
            },
            get("start_ticks"),
            Value::List(items.iter().map(|(name, _)| string(name)).collect()),
            Value::Bool(same_context),
        ])))
    })
}

fn process_answer(answer: ProcessAnswer) -> Value {
    let members = answer.members.iter().map(int_value).collect();
    Value::List(vec![
        string(answer.answer),
        string(answer.basis),
        Value::List(members),
    ])
}

/// `e` with the tree's own path left out.
fn shown(e: WorkflowError, root: &Path) -> Raised {
    let message = e.message().replace(&*root.to_string_lossy(), "TREE");
    WorkflowError::builtin(e.class(), message).into()
}

// ---- arguments ----

fn arg(a: &Args, at: usize) -> Result<&Value, BadRequest> {
    a.required(at, "of the call")
}

fn arg_text(a: &Args, at: usize) -> Result<&str, BadRequest> {
    text(arg(a, at)?)
}

fn string(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn list(value: &Value) -> Result<&[Value], BadRequest> {
    match value {
        Value::List(items) => Ok(items),
        other => Err(BadRequest(format!("expected a list, not {other:?}"))),
    }
}

fn strings(value: &Value) -> Result<Vec<&str>, BadRequest> {
    list(value)?.iter().map(text).collect()
}

fn number(value: &Value) -> Result<PyInt, BadRequest> {
    match value {
        Value::Str(word) if word == "own" => own_group(),
        other => int_of(other).ok_or_else(|| BadRequest(format!("not a number: {other:?}"))),
    }
}

fn ticks(value: &Value) -> Result<Option<PyInt>, BadRequest> {
    match value {
        Value::None => Ok(None),
        ticks => number(ticks).map(Some),
    }
}

fn numbers(a: &Args) -> Result<(PyInt, PyInt, Option<PyInt>), BadRequest> {
    Ok((number(arg(a, 1)?)?, number(arg(a, 2)?)?, ticks(arg(a, 3)?)?))
}

fn own_group() -> Result<PyInt, BadRequest> {
    let own = sys_access::group_of(0).map_err(failed)?;
    Ok(PyInt::from_i64(own.into()))
}

fn failed(e: impl std::fmt::Display) -> BadRequest {
    BadRequest(e.to_string())
}

/// The lock at `path`, held when the case says so.
fn held(path: &Path, hold: &Value) -> Result<Option<File>, BadRequest> {
    if !matches!(hold, Value::Bool(true)) {
        return Ok(None);
    }
    let file = File::open(path).map_err(failed)?;
    file.try_lock().map_err(failed)?;
    Ok(Some(file))
}

// ---- the tree ----

struct Tree {
    root: PathBuf,
    /// The directories whose mode was changed, to be opened for the removal.
    changed: Vec<PathBuf>,
}

impl Drop for Tree {
    fn drop(&mut self) {
        for path in self.changed.iter().rev() {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Build the tree that the first argument describes, call, and remove it.
fn in_tree(
    a: &Args,
    call: impl FnOnce(&Path) -> Result<Answer, BadRequest>,
) -> Result<Answer, BadRequest> {
    let mut tree = Tree::new()?;
    tree.add(arg(a, 0)?)?;
    call(&tree.root)
}

impl Tree {
    fn new() -> Result<Tree, BadRequest> {
        let root = std::env::current_dir().map_err(failed)?.join("tree");
        fs::create_dir(&root).map_err(failed)?;
        Ok(Tree {
            root,
            changed: Vec::new(),
        })
    }

    fn add(&mut self, entries: &Value) -> Result<(), BadRequest> {
        let own = std::process::id().to_string();
        for entry in list(entries)? {
            let [path, kind, data] = list(entry)? else {
                return Err(BadRequest("expected [path, kind, data]".to_owned()));
            };
            let path = self.root.join(text(path)?.replace("{own}", &own));
            let path: PathBuf = path.components().collect(); // `.` is the tree itself.
            let data = text(data)?;
            fs::create_dir_all(path.parent().unwrap_or(&self.root)).map_err(failed)?;
            match text(kind)? {
                "text" => fs::write(&path, data).map_err(failed)?,
                "own" => {
                    let session = sys_access::session_of(0).map_err(failed)?;
                    let data = data.replace("{own}", &own);
                    let data = data.replace("{session}", &session.to_string());
                    fs::write(&path, data).map_err(failed)?;
                }
                "hex" => fs::write(&path, bytes(data)?).map_err(failed)?,
                "dir" => fs::create_dir(&path).map_err(failed)?,
                "gone" => fs::remove_dir_all(&path).map_err(failed)?,
                "link" => std::os::unix::fs::symlink(data.replace("{own}", &own), &path)
                    .map_err(failed)?,
                "mode" => {
                    let mode = u32::from_str_radix(data, 8).map_err(failed)?;
                    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).map_err(failed)?;
                    self.changed.push(path);
                }
                other => return Err(BadRequest(format!("unknown kind {other}"))),
            }
        }
        Ok(())
    }
}

fn bytes(hex: &str) -> Result<Vec<u8>, BadRequest> {
    let pair = |at| {
        hex.get(at..at + 2)
            .and_then(|p| u8::from_str_radix(p, 16).ok())
    };
    (0..hex.len())
        .step_by(2)
        .map(|at| pair(at).ok_or_else(|| BadRequest("odd hexadecimal text".to_owned())))
        .collect()
}

/// A `/proc` folder of a scene that numbers the processes of this namespace: its `self` names this one.
pub(super) struct OwnNamespace(PathBuf);

impl OwnNamespace {
    pub(super) fn new(proc_root: &Path) -> Result<OwnNamespace, BadRequest> {
        let link = proc_root.join("self");
        std::os::unix::fs::symlink(std::process::id().to_string(), &link).map_err(failed)?;
        Ok(OwnNamespace(link))
    }
}

impl Drop for OwnNamespace {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
