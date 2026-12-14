//! RT3 fixture runner for the command, pinned inputs, and I/O checkpoints.

use std::cell::Cell;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, FileTimes};
use std::io;
use std::os::unix::fs::{symlink, FileTypeExt, PermissionsExt};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::forge::{Environ, Forge, GhLocation, GhRunner, SystemEnviron};
use crate::git::{GitCommand, GitOutput, GitRunner, RunFailure, SpawnError, Timeout};
use crate::parity_ops::Frame;
use crate::pure_state_ops::BadArgs;
use crate::pyargparse::FormatEnv;
use crate::retention::{self, CommandOutput, ReportContext, ReportError};
use crate::temp::SystemTempRoot;
use crate::wferr::Error;

struct Fixture<'a>(&'a Value);

struct FixtureEnv<'a>(&'a Value);

impl Environ for FixtureEnv<'_> {
    fn get(&self, name: &str) -> Option<OsString> {
        match name {
            "PATH" if self.0["path"].is_string() => self.0["path"].as_str().map(OsString::from),
            "HOME" if self.0["home"].is_string() => self.0["home"].as_str().map(|path| {
                std::path::absolute(path)
                    .expect("fixture home")
                    .into_os_string()
            }),
            _ => SystemEnviron.get(name),
        }
    }
}

impl GitRunner for Fixture<'_> {
    fn run(&self, command: &GitCommand) -> Result<GitOutput, RunFailure> {
        let (key, default) = match command.args.as_slice() {
            [remote, get, origin]
                if remote == "remote" && get == "get-url" && origin == "origin" =>
            {
                ("origin", "https://github.com/owner/project.git\n")
            }
            [list, nul, dash, path] if list == "ls-files" && nul == "-z" && dash == "--" => (
                if path == ".ai-review" {
                    "tracked"
                } else {
                    "item_tracked"
                },
                "",
            ),
            other => panic!("unexpected fixture git command: {other:?}"),
        };
        let row = &self.0[key];
        if let Some(errno) = row["errno"].as_i64() {
            return Err(RunFailure::Spawn(SpawnError {
                errno: errno as i32,
                filename_repr: "'git'".into(),
            }));
        }
        let output =
            |value: &Value, fallback: &str| value.as_str().unwrap_or(fallback).as_bytes().to_vec();
        Ok(GitOutput {
            status: row["status"].as_i64().unwrap_or(0) as i32,
            stdout: output(&row["stdout"], default),
            stderr: output(&row["stderr"], ""),
        })
    }
}

impl GhRunner for Fixture<'_> {
    fn run(&self, argv: &[Value], timeout: Timeout) -> Result<String, Error> {
        assert_eq!(argv[0], "/fixture/gh");
        assert_eq!(timeout, Timeout::Int(30));
        if argv[1] == "repo" && argv[2] == "view" {
            return Ok(r#"{"isInOrganization":false}"#.into());
        }
        assert!(argv[1] == "pr" && argv[2] == "list");
        let commit = argv.windows(2).find(|pair| pair[0] == "--search").unwrap()[1]
            .as_str()
            .unwrap();
        let reply = &self.0["pulls"][commit];
        if let Some(class) = reply["error"].as_str() {
            return Err(if class == "RuntimeError" {
                Error::builtin("RuntimeError", "fixture refusal")
            } else {
                Error::workflow(class, "fixture refusal")
            });
        }
        Ok(if let Some(raw) = reply["raw"].as_str() {
            raw.into()
        } else if reply.is_array() {
            reply.to_string()
        } else {
            "[]".into()
        })
    }
}

fn action(step: &Value) -> io::Result<()> {
    if let Some(path) = step["mkdir"].as_str() {
        fs::create_dir_all(path)
    } else if let Some(path) = step["mtime"].as_str() {
        let time = UNIX_EPOCH + Duration::from_micros(step["us"].as_u64().expect("timestamp"));
        File::open(path)?.set_times(FileTimes::new().set_modified(time))
    } else if let Some(path) = step["symlink"].as_str() {
        symlink(step["to"].as_str().expect("link target"), path)
    } else if let Some(path) = step["link"].as_str() {
        fs::hard_link(step["from"].as_str().expect("link source"), path)
    } else if let Some(path) = step["rename"].as_str() {
        fs::rename(step["from"].as_str().expect("rename source"), path)
    } else if let Some(path) = step["write"].as_str() {
        fs::write(path, step["text"].as_str().expect("write content"))
    } else if let Some(path) = step["chmod"].as_str() {
        fs::set_permissions(
            path,
            fs::Permissions::from_mode(step["mode"].as_u64().expect("mode") as u32),
        )
    } else if let Some(path) = step["unlink"].as_str() {
        fs::remove_file(path)
    } else {
        panic!("unknown RT3 fixture action: {step}");
    }
}

pub(crate) fn dispatch(args: &[Value]) -> Result<Option<Frame>, BadArgs> {
    let spec = args.first().ok_or("missing RT3 fixture settings")?;
    let argv: Vec<_> = spec["argv"]
        .as_array()
        .ok_or("missing argv")?
        .iter()
        .map(|arg| arg.as_str().expect("argument").into())
        .collect();
    for step in spec["setup"].as_array().into_iter().flatten() {
        action(step).map_err(|error| format!("setup: {error}"))?;
    }
    let fifo = spec["fifo"].as_str();
    if let Some(path) = fifo {
        let status = Command::new("mkfifo")
            .arg("--")
            .arg(path)
            .status()
            .map_err(|error| format!("mkfifo: {error}"))?;
        if !status.success() {
            return Err(format!("mkfifo: {status}"));
        }
    }
    let _held = spec["lock"]
        .as_str()
        .map(|path| {
            let file = File::open(path)?;
            file.lock()?;
            Ok::<_, io::Error>(file)
        })
        .transpose()
        .map_err(|error| format!("fixture lock: {error}"))?;
    let fixture = Fixture(&spec["settings"]);
    let resolve = |_: &Path| {
        Ok(GhLocation {
            path: "/fixture/gh".into(),
            sha256: crate::pyfmt::digest::sha256_hex(b"fixture"),
        })
    };
    let context = ReportContext {
        forge: Forge {
            git: &fixture,
            temp: &SystemTempRoot,
            environ: &FixtureEnv(spec),
        },
        run: &fixture,
        resolve: Some(&resolve),
        platform_ok: retention::platform_ok() && spec["platform"] != false,
    };
    let env = FormatEnv {
        columns: spec["columns"].as_str().map(str::to_owned),
    };
    let run = || {
        retention::retention_command(
            &context,
            &argv,
            ".",
            spec["now"].as_i64().expect("pinned clock"),
            &env,
            false,
            spec["zstd"].as_str().map(OsStr::new),
        )
    };
    let out = if spec["fault"].is_object() {
        let fault = spec["fault"].clone();
        let count = Cell::new(0);
        let fired = std::rc::Rc::new(Cell::new(false));
        let flag = fired.clone();
        let out = retention::with_probe(
            Box::new(move |step| {
                if fault["point"] != step {
                    return Ok(());
                }
                count.set(count.get() + 1);
                if count.get() != fault["at"].as_u64().unwrap_or(1) {
                    return Ok(());
                }
                flag.set(true);
                for step in fault["actions"].as_array().into_iter().flatten() {
                    action(step)?;
                }
                match fault["errno"].as_i64() {
                    Some(errno) => Err(io::Error::from_raw_os_error(errno as i32)),
                    None => Ok(()),
                }
            }),
            run,
        );
        if !fired.get() {
            return Err(format!("fault not reached: {}", spec["fault"]));
        }
        out
    } else {
        run()
    };
    if let Some(path) = fifo {
        // Verify the special entry before removing it for the regular-file tree snapshot.
        let metadata =
            fs::symlink_metadata(path).map_err(|error| format!("fixture FIFO: {error}"))?;
        if !metadata.file_type().is_fifo() {
            return Err(format!("fixture FIFO changed type: {path}"));
        }
        fs::remove_file(path).map_err(|error| format!("fixture FIFO cleanup: {error}"))?;
    }
    let out = match out {
        Ok(out) => out,
        Err(ReportError::Python(error)) => CommandOutput {
            status: 1,
            stderr: crate::protocol_cli::traceback_text(&error),
            ..CommandOutput::default()
        },
        Err(ReportError::Refused(error)) => {
            return Err(format!("unhandled retention refusal: {error}"))
        }
    };
    let cwd = std::env::current_dir().map_err(|err| err.to_string())?;
    let cwd = cwd.to_str().ok_or("unrepresentable fixture path")?;
    Ok(Some(Frame::Json(json!({"status": out.status,
        "stdout": out.stdout.replace(cwd, "<CWD>"), "stderr": out.stderr.replace(cwd, "<CWD>")}))))
}
