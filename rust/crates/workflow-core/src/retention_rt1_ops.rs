//! RT1 function cases. All forge responses are fixture data.

use std::ffi::OsString;
use std::fs::{File, FileTimes, OpenOptions};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use crate::forge::{Environ, Forge, GhLocation, GhRunner, SystemEnviron};
use crate::git::{GitCommand, GitOutput, GitRunner, RunFailure, SpawnError, SystemGit, Timeout};
use crate::parity_ops::Frame;
use crate::pure_state_ops::{BadArgs, Call};
use crate::pyargparse::FormatEnv;
use crate::retention::{self, ReportContext, ReportError, ReportOptions};
use crate::temp::SystemTempRoot;
use crate::wferr::Error;

struct Fixture<'a>(&'a Value);

impl Environ for Fixture<'_> {
    fn get(&self, name: &str) -> Option<OsString> {
        if name == "HOME" {
            if let Some(home) = self.0["home"].as_str() {
                return Some(home.into());
            }
        }
        SystemEnviron.get(name)
    }
}

impl GitRunner for Fixture<'_> {
    fn run(&self, command: &GitCommand) -> Result<GitOutput, RunFailure> {
        let origin = command.args == ["remote", "get-url", "origin"];
        assert!(origin || command.args == ["ls-files", "-z", "--", ".ai-review"]);
        if self.0["real_git"] == true {
            return SystemGit::default().run(command);
        }
        let answer = &self.0[if origin { "origin" } else { "tracked" }];
        if let Some(errno) = answer["errno"].as_i64() {
            return Err(RunFailure::Spawn(SpawnError {
                errno: errno as i32,
                filename_repr: "'git'".into(),
            }));
        }
        let stdout = answer["stdout"].as_str().unwrap_or(if origin {
            "https://github.com/owner/project.git\n"
        } else {
            ""
        });
        let stderr = answer["stderr"].as_str().unwrap_or("");
        let bytes = |s: &str| {
            if origin {
                s.as_bytes().to_vec()
            } else {
                s.chars().map(|c| u8::try_from(c).unwrap()).collect()
            }
        };
        Ok(GitOutput {
            status: answer["status"].as_i64().unwrap_or(0) as i32,
            stdout: bytes(stdout),
            stderr: bytes(stderr),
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

#[derive(Default)]
struct Cleanup(Vec<PathBuf>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn setup(value: Option<&Value>) -> Result<Cleanup, BadArgs> {
    let mut cleanup = Cleanup::default();
    for step in value.and_then(Value::as_array).into_iter().flatten() {
        let result = if let Some(path) = step["fifo"].as_str() {
            Command::new("mkfifo")
                .arg(path)
                .status()
                .and_then(|status| {
                    if status.success() {
                        Ok(())
                    } else {
                        Err(std::io::Error::other("mkfifo failed"))
                    }
                })
                .map(|()| cleanup.0.push(path.into()))
        } else if let Some(path) = step["socket"].as_str() {
            match UnixListener::bind(path) {
                Ok(_) => {
                    cleanup.0.push(path.into());
                    Ok(())
                }
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => Ok(()),
                Err(error) => Err(error),
            }
        } else if let Some(path) = step["sparse"].as_str() {
            OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(path)
                .and_then(|file| {
                    cleanup.0.push(path.into());
                    file.set_len(step["size"].as_u64().unwrap())
                })
        } else if let Some(path) = step["link_bytes"].as_str() {
            let path = PathBuf::from(OsString::from_vec(
                path.chars().map(|c| u8::try_from(c).unwrap()).collect(),
            ));
            std::fs::hard_link(step["from"].as_str().unwrap(), &path).map(|_| cleanup.0.push(path))
        } else if let Some(path) = step["mtime"].as_str() {
            let micros = step["us"].as_i64().unwrap();
            let delta = Duration::from_micros(micros.unsigned_abs());
            let stamp = if micros >= 0 {
                UNIX_EPOCH + delta
            } else {
                UNIX_EPOCH - delta
            };
            File::open(path).and_then(|file| file.set_times(FileTimes::new().set_modified(stamp)))
        } else {
            crate::gate_policy_history_ops::run_steps(Some(&json!([step])))?;
            Ok(())
        };
        result.map_err(|error| format!("setup: {step}: {error}"))?;
    }
    Ok(cleanup)
}

fn exception(class: &str, message: impl std::fmt::Display) -> Frame {
    Frame::Exception(format!("{class}: {message}"))
}

fn frame(result: Result<Value, ReportError>) -> Frame {
    match result {
        Ok(Value::String(value)) => Frame::Str(value),
        Ok(value) => Frame::Json(value),
        Err(ReportError::Refused(error)) => exception("RetentionError", error),
        Err(ReportError::Python(error)) => exception(error.class_name(), error.message()),
    }
}

pub fn dispatch(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadArgs> {
    let Some(op) = op.strip_prefix("rt1.") else {
        return Ok(None);
    };
    let a = Call { args, kwargs };
    let _cleanup = setup(kwargs.get("setup"))?;
    let fixture = Fixture(kwargs.get("settings").unwrap_or(&Value::Null));
    let _controls = retention::walk::fixture_controls(
        fixture.0["sorted_walk"] == true,
        fixture.0["missing_proc"] == true,
    );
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
            environ: &fixture,
        },
        run: &fixture,
        resolve: Some(&resolve),
        platform_ok: kwargs.get("platform") != Some(&Value::Bool(false))
            && retention::platform_ok()
            && fixture.0["unsupported_rust"] != true,
    };
    let now = || {
        kwargs
            .get("now")
            .and_then(Value::as_i64)
            .ok_or("now must be UTC microseconds")
    };
    let ttl = kwargs
        .get("ttl")
        .and_then(Value::as_i64)
        .unwrap_or(retention::DEFAULT_TTL_DAYS);
    let path = |idx, name| a.string(Some(idx), name).map(Path::new);
    let f =
        match op {
            "report" => {
                let borrowed = kwargs
                    .get("borrowed")
                    .and_then(Value::as_str)
                    .map(File::open)
                    .transpose()
                    .map_err(|error| format!("opening borrowed descriptor: {error}"))?;
                frame(retention::build_report(
                    &context,
                    path(0, "repo")?,
                    &ReportOptions {
                        archive_root: path(1, "archive")?,
                        ttl_days: ttl,
                        now: now()?,
                        review_root: borrowed.as_ref(),
                    },
                ))
            }
            "main" => {
                let argv = a
                    .value(Some(0), "argv")?
                    .as_array()
                    .ok_or("argv must be a list")?
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .map(str::to_owned)
                            .ok_or("argv items must be strings")
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                frame(
                retention::report_command(
                    &context,
                    &argv,
                    ".",
                    now()?,
                    &FormatEnv {
                    columns: kwargs.get("columns").and_then(Value::as_str).map(str::to_owned),
                },
                    false,
                )
                .map(
                    |out| json!({"status": out.status, "stdout": out.stdout, "stderr": out.stderr}),
                ),
            )
            }
            "anchor" => frame(Ok(json!(retention::anchor(a.value(Some(0), "item")?)))),
            "load" => frame(retention::load_state(path(0, "repo")?)),
            "tracked" => frame(
                retention::tracked_counts(&fixture, path(0, "repo")?).map(|counts| json!(counts)),
            ),
            "query" => frame(
                retention::query(&context, path(0, "repo")?, a.string(Some(1), "commit")?)
                    .map_err(Into::into),
            ),
            "archive" => {
                let mut errors = retention::ReadErrors::new();
                let fact = retention::archive_fact_with_timestamp(
                    path(0, "path")?,
                    now()?,
                    ttl,
                    &mut errors,
                    kwargs.get("timestamp").and_then(Value::as_f64),
                );
                frame(
                    fact.map(|fact| {
                        let errors: std::collections::BTreeMap<_, _> =
                            errors.into_values().collect();
                        json!({"fact": fact, "errors": errors})
                    })
                    .map_err(Into::into),
                )
            }
            "iso" => Frame::Str(retention::iso(
                a.value(Some(0), "now")?
                    .as_i64()
                    .ok_or("UTC microseconds")?,
            )),
            "sizes" => {
                let values = a
                    .value(Some(0), "sizes")?
                    .as_array()
                    .ok_or("sizes must be an array")?;
                let sizes = values
                    .iter()
                    .map(|n| n.as_f64().map(retention::size).ok_or("invalid size"))
                    .collect::<Result<Vec<_>, _>>()?;
                frame(Ok(json!(sizes)))
            }
            "text" => Frame::Str(retention::render_text(a.value(Some(0), "report")?)),
            _ => return Ok(None),
        };
    Ok(Some(f))
}
