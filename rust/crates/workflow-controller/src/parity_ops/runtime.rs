//! Operations of `runtime` and the lifecycle lock. The Python side is
//! `rust/parity/components/controller/adapters/runtime_wrappers.py`; both sides fix the random
//! part of a temporary name and show the modes below the working directory with a result.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use workflow_core::pyfmt::conv::PyInt;

use super::{text, Args, BadRequest, Op, Outcome};
use crate::lock::{self, Proc, ProcReadError, Unparseable};
use crate::runtime::{self, Raised};
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[
    ("lock.acquire", acquire),
    ("lock.acquire_twice", acquire_twice),
    ("lock.fdinfo_ids", fdinfo_ids),
    ("lock.lifecycle_lock_holders", |a| {
        let holders = lock::lifecycle_lock_holders(path(a, 0, "target_root")?);
        done(holders.map(|pids| Value::List(pids.into_iter().map(Value::int).collect())))
    }),
    ("lock.lock_entries", lock_entries),
    ("lock.mount_device", mount_device),
    ("lock.probe", probe),
    ("lock.probe_file", probe_file),
    ("lock.probe_lifecycle_lock", |a| {
        let answer = lock::probe_lifecycle_lock(path(a, 0, "target_root")?);
        done(answer.map(|answer| Value::Str(answer.to_owned())))
    }),
    ("lock.probe_patched", probe_patched),
    ("lock.resolve_git_dir", |a| {
        done(lock::resolve_git_dir(path(a, 0, "target_root")?).map(shown))
    }),
    ("runtime.append_jsonl", |a| {
        let (root, rel, obj) = write_args(a)?;
        tree(runtime::append_jsonl(root, rel, obj).map(shown))
    }),
    ("runtime.assert_contained", |a| {
        let (root, path) = (path(a, 0, "root")?, path(a, 1, "path")?);
        tree(runtime::assert_contained(root, path).map(|()| Value::None))
    }),
    ("runtime.best_effort", best_effort),
    ("runtime.copy_tree", copy_tree),
    ("runtime.create_json", |a| {
        let (root, rel, obj) = write_args(a)?;
        tree(runtime::create_json(root, rel, obj).map(shown))
    }),
    ("runtime.create_log_file", |a| {
        let (root, rel) = place(a)?;
        tree(runtime::create_log_file(root, rel).map(shown))
    }),
    ("runtime.ensure_runtime_root", |a| {
        tree(runtime::ensure_runtime_root(path(a, 0, "root")?, 4).map(shown))
    }),
    ("runtime.fill_log_file", |a| {
        let ((root, rel), data) = (place(a)?, data(a, 2)?);
        tree(runtime::fill_log_file(root, rel, data).map(shown))
    }),
    ("runtime.held", held),
    ("runtime.make_executable", |a| {
        let (root, rel) = place(a)?;
        tree(runtime::make_executable(root, rel).map(shown))
    }),
    ("runtime.open_lock_file", |a| {
        let (root, rel) = place(a)?;
        tree(runtime::open_lock_file(root, rel).map(|_| Value::None))
    }),
    ("runtime.read_json", |a| {
        done(runtime::read_json(path(a, 0, "path")?).map(|v| v.unwrap_or(Value::None)))
    }),
    ("runtime.read_owned_file", |a| {
        bytes(runtime::read_owned_file(path(a, 0, "path")?).map(Some))
    }),
    ("runtime.read_settings_bytes", |a| {
        bytes(runtime::read_settings_bytes(path(a, 0, "path")?))
    }),
    ("runtime.remove_file", |a| {
        let (root, rel) = place(a)?;
        tree(runtime::remove_file(root, rel).map(|()| Value::None))
    }),
    ("runtime.remove_tree", remove_tree),
    ("runtime.rename_exclusive", |a| {
        let (root, src, dst) = (path(a, 0, "root")?, path(a, 1, "src")?, path(a, 2, "dst")?);
        tree(runtime::rename_exclusive(root, src, dst).map(shown))
    }),
    ("runtime.replace_external_file", |a| {
        let (target, data, mode) = (path(a, 0, "target")?, data(a, 1)?, mode(a, 2)?);
        tree(runtime::replace_external_file(target, data, mode).map(|()| Value::None))
    }),
    ("runtime.resolve_runtime_root", resolve_runtime_root),
    ("runtime.restrict_to_owner", |a| {
        let (root, rel) = place(a)?;
        tree(runtime::restrict_to_owner(root, rel).map(shown))
    }),
    ("runtime.settings_target", |a| {
        done(runtime::settings_target(path(a, 0, "path")?).map(shown))
    }),
    ("runtime.signalable_group", |a| {
        let pgid = a.required(0, "pgid")?;
        Ok(Outcome::Value(Value::Bool(runtime::signalable_group(pgid))))
    }),
    ("runtime.write_bytes", |a| {
        let ((root, rel), data) = (place(a)?, data(a, 2)?);
        tree(runtime::write_bytes(root, rel, data).map(shown))
    }),
    ("runtime.write_carried_file", |a| {
        let (root, rel) = (path(a, 0, "root")?, text(a.required(1, "rel")?)?);
        let (data, mode) = (data(a, 2)?, mode(a, 3)?);
        tree(runtime::write_carried_file(root, rel, data, mode).map(|()| Value::None))
    }),
    ("runtime.write_json", |a| {
        let (root, rel, obj) = write_args(a)?;
        tree(runtime::write_json(root, rel, obj).map(shown))
    }),
    ("runtime.write_private_bytes", |a| {
        let ((root, rel), data) = (place(a)?, data(a, 2)?);
        tree(runtime::write_private_bytes(root, rel, data).map(shown))
    }),
    ("runtime.write_private_json_nofollow", |a| {
        let (root, rel, obj) = write_args(a)?;
        tree(runtime::write_private_json_nofollow(root, rel, obj).map(shown))
    }),
    ("runtime.write_settings_atomically", |a| {
        let (path, obj) = (path(a, 0, "path")?, a.required(1, "obj")?);
        tree(runtime::write_settings_atomically(path, obj).map(shown))
    }),
];

fn path<'a>(args: &'a Args, index: usize, name: &str) -> Result<&'a Path, BadRequest> {
    runtime::fix_token("0123456789abcdef");
    Ok(Path::new(text(args.required(index, name)?)?))
}

fn place(args: &Args) -> Result<(&Path, &Path), BadRequest> {
    Ok((path(args, 0, "root")?, path(args, 1, "rel")?))
}

fn write_args(args: &Args) -> Result<(&Path, &Path, &Value), BadRequest> {
    let (root, rel) = place(args)?;
    Ok((root, rel, args.required(2, "obj")?))
}

fn data(args: &Args, index: usize) -> Result<&[u8], BadRequest> {
    Ok(text(args.required(index, "data")?)?.as_bytes())
}

/// An octal mode, `"0o600"`.
fn mode(args: &Args, index: usize) -> Result<u32, BadRequest> {
    let mode = text(args.required(index, "mode")?)?;
    u32::from_str_radix(mode.trim_start_matches("0o"), 8).map_err(|e| BadRequest(e.to_string()))
}

fn shown(path: PathBuf) -> Value {
    Value::Str(path.to_string_lossy().into_owned())
}

fn list(items: impl IntoIterator<Item = String>) -> Value {
    Value::List(items.into_iter().map(Value::Str).collect())
}

fn raised(error: Raised) -> Outcome {
    match error {
        Raised::Refusal(e) => e.into(),
        other => Outcome::Exception {
            class: other.class_name().to_owned(),
            message: other.to_string(),
        },
    }
}

fn done(result: Result<Value, Raised>) -> Result<Outcome, BadRequest> {
    Ok(result.map_or_else(raised, Outcome::Value))
}

fn bytes(result: Result<Option<Vec<u8>>, Raised>) -> Result<Outcome, BadRequest> {
    Ok(match result {
        Ok(Some(bytes)) => Outcome::Bytes(bytes),
        Ok(None) => Outcome::Value(Value::None),
        Err(e) => raised(e),
    })
}

/// `[result, modes]`: `runtime_wrappers._modes`.
fn tree(result: Result<Value, Raised>) -> Result<Outcome, BadRequest> {
    done(result.map(|value| Value::List(vec![value, modes()])))
}

fn modes() -> Value {
    fn walk(directory: &Path, out: &mut Vec<(String, Value)>) {
        let mut entries: Vec<_> = std::fs::read_dir(directory)
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let (path, info) = (entry.path(), entry.metadata().unwrap());
            if info.is_symlink() || entry.file_name() == ".git" {
                continue;
            }
            // The group and world write bits depend on the umask and on the checkout.
            let mode = info.permissions().mode() & 0o7755;
            let name = path.strip_prefix(".").unwrap().to_string_lossy();
            out.push((name.into_owned(), Value::Str(format!("0o{mode:o}"))));
            if info.is_dir() {
                walk(&path, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(Path::new("."), &mut out);
    Value::Dict(out)
}

fn best_effort(args: &Args) -> Result<Outcome, BadRequest> {
    let (root, rel, obj) = write_args(args)?;
    let answers = [
        runtime::append_jsonl_best_effort(root, rel, obj),
        runtime::write_json_best_effort(root, rel, obj),
    ];
    tree(Ok(Value::List(answers.map(Value::Bool).to_vec())))
}

fn copy_tree(args: &Args) -> Result<Outcome, BadRequest> {
    let (root, src, rel) = (
        path(args, 0, "root")?,
        path(args, 1, "src")?,
        path(args, 2, "rel")?,
    );
    let Value::List(skipped) = args.required(3, "skipped")? else {
        return Err(BadRequest("skipped must be a list".to_owned()));
    };
    let mut asked = Vec::new();
    let copied = runtime::copy_tree(root, src, rel, &mut |rel, is_dir| {
        let rel = rel.to_string_lossy().into_owned();
        asked.push(format!("{rel} {}", if is_dir { "True" } else { "False" }));
        skipped.contains(&Value::Str(rel))
    });
    tree(copied.map(|dst| Value::List(vec![shown(dst), list(asked)])))
}

fn remove_tree(args: &Args) -> Result<Outcome, BadRequest> {
    let (root, rel) = place(args)?;
    let keep: Vec<&str> = match args.optional(2, "keep") {
        None => Vec::new(),
        Some(Value::List(names)) => names.iter().map(text).collect::<Result<_, _>>()?,
        Some(_) => return Err(BadRequest("keep must be a list".to_owned())),
    };
    tree(runtime::remove_tree(root, rel, &keep).map(|()| Value::None))
}

fn resolve_runtime_root(args: &Args) -> Result<Outcome, BadRequest> {
    let dir = match args.required(0, "runtime_dir")? {
        Value::None => None,
        dir => Some(Path::new(text(dir)?)),
    };
    let origin = path(args, 1, "origin")?;
    let kind = text(args.required(2, "kind")?)?;
    let Value::Dict(items) = args.required(3, "env")? else {
        return Err(BadRequest("env must be an object".to_owned()));
    };
    let env = items
        .iter()
        .map(|(key, value)| Ok((OsString::from(key), OsString::from(text(value)?))))
        .collect::<Result<_, BadRequest>>()?;
    done(
        runtime::resolve_runtime_root(dir, origin, kind, Some(&env))
            .map(|(root, row)| Value::List(vec![shown(root), Value::int(row)])),
    )
}

/// Whether another descriptor of the lock file can take the lock.
fn lock_state(lock_file: &Path) -> Value {
    let file = OpenOptions::new().read(true).open(lock_file).unwrap();
    Value::Str(
        if file.try_lock().is_ok() {
            "free"
        } else {
            "held"
        }
        .to_owned(),
    )
}

/// `[yielded path, state inside, state after]` of one of the three context managers.
fn held(args: &Args) -> Result<Outcome, BadRequest> {
    let (which, target) = (
        text(args.required(0, "which")?)?.to_owned(),
        path(args, 1, "path")?,
    );
    let lock_file = path(args, 2, "lock_file")?;
    let guard = match which.as_str() {
        "usage" => runtime::usage_lock(target),
        "builds" => runtime::builds_lock(target, runtime::BUILDS_LOCK_NAME),
        "settings" => runtime::settings_lock(target),
        _ => return Err(BadRequest(format!("no lock {which}"))),
    };
    tree(guard.map(|guard| {
        let (yielded, inside) = (shown(guard.path().to_owned()), lock_state(lock_file));
        drop(guard);
        Value::List(vec![yielded, inside, lock_state(lock_file)])
    }))
}

fn acquire(args: &Args) -> Result<Outcome, BadRequest> {
    let taken = lock::acquire_lifecycle_lock(path(args, 0, "target_root")?);
    done(taken.map(|mut held| {
        let open = held.fd().is_some();
        held.release();
        held.release();
        let states = [open, held.fd().is_some()].map(Value::Bool);
        let mut out = vec![shown(held.path().to_owned())];
        out.extend(states);
        Value::List(out)
    }))
}

fn acquire_twice(args: &Args) -> Result<Outcome, BadRequest> {
    let root = path(args, 0, "target_root")?;
    let first = lock::acquire_lifecycle_lock(root);
    let second = first.and_then(|held| {
        let second = lock::acquire_lifecycle_lock(root);
        drop(held);
        second
    });
    done(second.map(|held| shown(held.path().to_owned())))
}

fn unparseable(e: Unparseable) -> Outcome {
    Outcome::Exception {
        class: "_Unparseable".to_owned(),
        message: e.0,
    }
}

fn int(n: &PyInt) -> Value {
    Value::Int(format!("{}{}", if n.neg { "-" } else { "" }, n.digits))
}

fn device((major, minor): &(Option<PyInt>, Option<PyInt>)) -> Value {
    Value::List(
        [major, minor]
            .map(|n| n.as_ref().map_or(Value::None, int))
            .to_vec(),
    )
}

fn fdinfo_ids(args: &Args) -> Result<Outcome, BadRequest> {
    let ids = lock::fdinfo_ids(text(args.required(0, "fdinfo")?)?);
    Ok(ids.map_or_else(unparseable, |(mnt_id, ino)| {
        Outcome::Value(Value::List(vec![int(&mnt_id), int(&ino)]))
    }))
}

fn mount_device(args: &Args) -> Result<Outcome, BadRequest> {
    let mountinfo = text(args.required(0, "mountinfo")?)?;
    let Value::Int(id) = args.required(1, "mnt_id")? else {
        return Err(BadRequest("mnt_id must be an integer".to_owned()));
    };
    let id = PyInt::from_i64(id.parse().map_err(|_| BadRequest("mnt_id".to_owned()))?);
    let found = lock::mount_device(mountinfo, &id);
    Ok(found.map_or_else(unparseable, |found| Outcome::Value(device(&found))))
}

fn lock_entries(args: &Args) -> Result<Outcome, BadRequest> {
    let entries = lock::lock_entries(text(args.required(0, "locks")?)?);
    Ok(entries.map_or_else(unparseable, |entries| {
        let rows = entries.iter().map(|e| {
            let (place, ino) = match &e.file {
                None => (Value::None, Value::None),
                Some((place, ino)) => (device(place), int(ino)),
            };
            let kind = Value::Str(e.lock_type.clone());
            Value::List(vec![
                Value::Bool(e.is_waiter),
                kind,
                place,
                ino,
                int(&e.pid),
            ])
        });
        Outcome::Value(Value::List(rows.collect()))
    }))
}

fn answer((state, pids): (&str, Vec<i64>)) -> Value {
    let pids = pids.into_iter().map(Value::int).collect();
    Value::List(vec![Value::Str(state.to_owned()), Value::List(pids)])
}

/// The probe's answers before, while and after this process holds the lock: whether each is one of
/// the two that the pid namespace allows, `[free, held by us, free]`.
fn probe(args: &Args) -> Result<Outcome, BadRequest> {
    let root = path(args, 0, "target_root")?;
    let us = i64::from(std::process::id());
    let free = || -> Result<Value, Raised> {
        let holders = lock::lifecycle_lock_holders(root)?.is_empty();
        Ok(Value::Bool(
            holders && lock::probe_lifecycle_lock(root)? == expected_free(),
        ))
    };
    let run = || -> Result<Value, Raised> {
        let before = free()?;
        let mut held = lock::acquire_lifecycle_lock(root)?;
        let during = lock::probe_lifecycle_lock(root)? == lock::HELD
            && lock::lifecycle_lock_holders(root)? == [us];
        held.release();
        Ok(Value::List(vec![before, Value::Bool(during), free()?]))
    };
    done(run())
}

fn expected_free() -> &'static str {
    if lock::read_pid_namespace().as_deref() == Some(lock::INIT_PID_NAMESPACE) {
        lock::FREE
    } else {
        lock::UNKNOWN
    }
}

/// [`probe`] for a regular file, with the answer for a path that may be missing first.
fn probe_file(args: &Args) -> Result<Outcome, BadRequest> {
    let file = path(args, 0, "path")?;
    let is_free = || -> Result<Value, Raised> {
        let (state, pids) = lock::probe_file_lock(file)?;
        Ok(Value::Bool(state == expected_free() && pids.is_empty()))
    };
    let run = || -> Result<Value, Raised> {
        let before = is_free()?;
        let us = i64::from(std::process::id());
        let holder = runtime::open_lock_file(Path::new("."), file)?;
        holder.lock().unwrap();
        let during = lock::probe_file_lock(file)? == (lock::HELD, vec![us]);
        drop(holder);
        Ok(Value::List(vec![before, Value::Bool(during), is_free()?]))
    };
    done(run())
}

/// `/proc` as a case describes it: a text, or an errno for a file that cannot be read.
struct CaseProc<'a>(&'a Value);

impl Proc for CaseProc<'_> {
    fn read_text(&self, rel_path: &str) -> Result<String, ProcReadError> {
        let name = match rel_path {
            "self/mountinfo" => "mountinfo",
            "locks" => "locks",
            _ => "fdinfo",
        };
        match self.0.get(name) {
            Some(Value::Str(text)) => Ok(text.clone()),
            _ => Err(ProcReadError::Os),
        }
    }

    fn pid_namespace(&self) -> Option<String> {
        match self.0.get("namespace") {
            Some(Value::Str(text)) => Some(text.clone()),
            _ => None,
        }
    }
}

/// The probe's answer for each of a list of views.
fn probe_patched(args: &Args) -> Result<Outcome, BadRequest> {
    let directory = path(args, 0, "directory")?;
    let Value::List(views) = args.required(1, "views")? else {
        return Err(BadRequest("views must be a list".to_owned()));
    };
    let answers: Result<Vec<Value>, Raised> = views
        .iter()
        .map(|view| lock::probe_open_path(directory, true, &CaseProc(view)).map(answer))
        .collect();
    done(answers.map(Value::List))
}
