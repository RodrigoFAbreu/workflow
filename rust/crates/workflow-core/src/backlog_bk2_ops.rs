//! Function parity entry points for the backlog IO seams.
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::backlog_io::{
    clear, file_snapshot, marker_lines, publish_mode, read_backlog, restore,
    run_declared_generator, snapshot, split_lines, write_atomic, Result, Snapshot,
};
use crate::errors::WorkflowError;
use crate::git::{GitRunner, RunFailure, SystemGit, Timeout};
use crate::parity_ops::{bad, Args, BadRequest, Frame};
use crate::pure_state::backlog_decl::{check_declaration_conflict, load_declaration, Declaration};
use crate::pyfmt::digest::sha256_hex;
use crate::temp::{FixedRootTemp, SystemTempRoot, TempRoot};

fn declaration(root: &Path) -> Result<Declaration> {
    load_declaration(root)?.ok_or_else(|| {
        WorkflowError::builtin("TypeError", "'NoneType' object is not subscriptable")
    })
}

fn saved_value(saved: Option<Snapshot>) -> Value {
    saved.map_or(Value::Null, |s| json!([s.data, s.mode]))
}

struct InjectRenameFailure<'a> {
    path: &'a Path,
    injection: Option<&'a str>,
}

impl TempRoot for InjectRenameFailure<'_> {
    fn root(&self) -> io::Result<PathBuf> {
        unreachable!("explicit directory")
    }

    fn make_dir(&self, _: &str) -> io::Result<PathBuf> {
        unreachable!("file seam")
    }

    fn make_file(&self, dir: Option<&Path>, prefix: &str, _: &str) -> io::Result<(PathBuf, File)> {
        let path =
            crate::temp::py_abspath(&dir.expect("directory").join(format!("{prefix}00000001")))?;
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        match self.injection {
            Some("unlink-temp") => std::fs::remove_file(&path)?,
            Some("readonly-fd") => {
                drop(file);
                let file = File::open(&path)?;
                return Ok((path, file));
            }
            _ => std::fs::create_dir(self.path)?,
        }
        Ok((path, file))
    }
}

fn file_op(args: &Args<'_>) -> std::result::Result<Result<Frame>, BadRequest> {
    let path = Path::new(args.string(1, "path")?);
    let shown = args.string(1, "path")?;
    let mode = args
        .opt(usize::MAX, "mode")
        .and_then(Value::as_u64)
        .map(|mode| mode as u32);
    let saved = args
        .opt(usize::MAX, "saved")
        .filter(|v| !v.is_null())
        .map(|value| Snapshot {
            data: value[0]
                .as_array()
                .expect("byte array")
                .iter()
                .map(|v| v.as_u64().expect("byte") as u8)
                .collect(),
            mode: value[1].as_u64().expect("mode") as u32,
        });
    let fixed = FixedRootTemp::new(".");
    let inject = args.opt(usize::MAX, "inject");
    let failure = InjectRenameFailure {
        path,
        injection: inject.and_then(Value::as_str),
    };
    let temp: &dyn TempRoot = if inject == Some(&Value::Bool(true)) || failure.injection.is_some() {
        &failure
    } else {
        &fixed
    };
    let report = || snapshot(path, shown).map(|s| Frame::Json(saved_value(s)));
    Ok(match args.string(0, "operation")? {
        "publish-mode" => publish_mode(path).map(|mode| Frame::Json(json!(mode))),
        "snapshot" => report(),
        "file-snapshot" => file_snapshot(path, args.bytes(usize::MAX, "raw")?)
            .map(|saved| Frame::Json(saved_value(Some(saved)))),
        "clear" => {
            clear(path);
            Ok(Frame::Json(Value::Null))
        }
        "write" => match write_atomic(temp, path, &args.bytes(usize::MAX, "raw")?, mode) {
            Err(error) if inject.is_some() => {
                let cwd = std::env::current_dir().expect("parity fixture cwd");
                Ok(Frame::Json(json!({
                    "class": error.class(),
                    "message": error.message().replace(&*cwd.to_string_lossy(), "<CWD>"),
                })))
            }
            result => result.and_then(|()| report()),
        },
        "restore" => restore(temp, path, saved.as_ref()).and_then(|()| report()),
        op => return bad(format!("unknown backlog file operation {op}")),
    })
}

pub fn dispatch(
    op: &str,
    argv: &[Value],
    kwargs: &Map<String, Value>,
) -> std::result::Result<Option<Frame>, BadRequest> {
    let args = Args {
        op,
        args: argv,
        kwargs,
    };
    let root = || {
        args.optional_string(0, "root")
            .map(|root| Path::new(root.unwrap_or(".")))
    };
    let result = match op {
        "bk2.declaration" => load_declaration(root()?).map(|d| {
            Frame::Json(d.map_or(
                Value::Null,
                |d| json!({"file": d.file, "roadmap": d.roadmap, "generator": d.generator}),
            ))
        }),
        "bk2.conflict" => {
            let root = root()?;
            let item = args.string(1, "item")?;
            declaration(root)
                .and_then(|d| check_declaration_conflict(root, &d, item))
                .map(|()| Frame::Json(Value::Null))
        }
        "bk2.read" => root().map(|root| {
            declaration(root)
                .and_then(|d| read_backlog(root, &d))
                .map(|(raw, data, lines)| Frame::Json(json!([raw, data, lines])))
        })?,
        "bk2.bytes" => {
            let raw = args.bytes(1, "raw")?;
            Ok(match args.string(0, "operation")? {
                "sha" => Frame::Str(sha256_hex(&raw)),
                "split" => Frame::Json(json!(split_lines(&raw))),
                "markers" => {
                    let markers = marker_lines(&raw);
                    Frame::Json(json!([markers.generator, markers.stamped, markers.lines]))
                }
                op => return bad(format!("unknown backlog byte operation {op}")),
            })
        }
        "bk2.file" => file_op(&args)?,
        "bk2.generator" => {
            let root = root()?;
            let timeout = args.opt(usize::MAX, "timeout") == Some(&Value::Bool(true));
            let parent_spawn_error =
                args.opt(usize::MAX, "parent_spawn_error") == Some(&Value::Bool(true));
            let child_spawn_error =
                args.opt(usize::MAX, "child_spawn_error") == Some(&Value::Bool(true));
            declaration(root)
                .and_then(|d| {
                    let (raw, _, _) = read_backlog(root, &d)?;
                    let runner = |program: &str, cmd: &crate::git::GitCommand| {
                        if timeout {
                            assert_eq!(cmd.timeout, Some(Timeout::Int(120)));
                            assert_eq!(
                                cmd.env_set,
                                [("WORKFLOW_BACKLOG_SHA256".into(), sha256_hex(&raw))]
                            );
                            Err(RunFailure::TimedOut)
                        } else if parent_spawn_error || child_spawn_error {
                            Err(crate::git::spawn_error(
                                std::path::Path::new(program),
                                cmd,
                                &std::io::Error::from_raw_os_error(24),
                            ))
                        } else {
                            SystemGit::with_program(program).run(cmd)
                        }
                    };
                    run_declared_generator(&runner, &SystemTempRoot, root, &d, &raw)
                })
                .map(|()| Frame::Json(Value::Null))
        }
        _ => return Ok(None),
    };
    Ok(Some(result.unwrap_or_else(|error| {
        Frame::Exception(error.frame_text())
    })))
}
