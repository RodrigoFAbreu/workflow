//! The operation of the bounded run of a reviewer, of what is read after it, and of the Claude
//! reviewer: `review_run.run`, a list of `[NAME, ARG, ...]`.
//! `rust/parity/components/controller/adapters/review_run_wrappers.py` is the Python side and
//! describes the values.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use workflow_platform::process::Interrupts;

use super::contract::{dict, list};
use super::functional::{answered, field, items, number, optional, raw, string, strings, Answer};
use super::functional_run::{all_shown, path, shell, shown, shown_environment};
use super::{text, Args, BadRequest, Op, Outcome};
use crate::functional_review as fr;
use crate::gitrepo::Environment;
use crate::pynum::Num;
use crate::review::functional::check_settings;
use crate::review::{self, AttemptContext, AttemptError, Bounds, JobLayout, Reasoning};
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("review_run.run", calls)];

pub(super) fn seconds(value: &Value) -> Result<Duration, BadRequest> {
    let number = Num::from_value(value).and_then(|number| number.to_f64().ok());
    number
        .and_then(|number| Duration::try_from_secs_f64(number).ok())
        .ok_or_else(|| BadRequest(format!("expected seconds, not {value:?}")))
}

fn texts(value: &Value) -> Result<Vec<OsString>, BadRequest> {
    let texts = items(value)?.iter();
    texts.map(|item| Ok(path(item)?.into_os_string())).collect()
}

pub(super) fn environment(value: &Value) -> Result<Environment, BadRequest> {
    let Value::Dict(items) = value else {
        return Err(BadRequest("expected an environment".to_owned()));
    };
    let of = |(name, value): &(String, Value)| Ok((name.into(), path(value)?.into_os_string()));
    items.iter().map(of).collect()
}

/// `{"runtime_root": PATH, "job_id": TEXT}`, or null for the value of the scene.
pub(super) fn layout(value: &Value) -> Result<JobLayout, BadRequest> {
    let job_id = path(field(value, "job_id"))?.into_os_string();
    Ok(JobLayout::new(&path(field(value, "runtime_root"))?, job_id))
}

fn shown_reasoning(reasoning: Reasoning) -> Value {
    reasoning.unwrap_or_else(|failed| dict(vec![("failed", string(failed.text))]))
}

fn or_none(value: Option<Value>) -> Value {
    value.unwrap_or(Value::None)
}

fn shown_run(run: &review::RunResult) -> Vec<(&'static str, Value)> {
    let output = |bytes: &[u8]| string(String::from_utf8_lossy(bytes));
    vec![
        (
            "exit_code",
            run.exit_code
                .map_or(Value::None, |code| Value::int(code.into())),
        ),
        ("timed_out", Value::Bool(run.timed_out)),
        ("stdout", output(&run.stdout)),
        ("stderr", output(&run.stderr)),
        ("leads_its_group", Value::Bool(run.pid == run.pgid)),
    ]
}

fn attempt(name: &str, given: &Value) -> Answer {
    let layout = layout(given)?;
    let binary = path(field(given, "binary"))?;
    let env = match field(given, "env") {
        // Without the ownership tag: no case looks for it in `/proc`.
        Value::None => {
            let mut env = review::claude_environment(&layout, &binary, "", &Environment::new());
            env.remove(std::ffi::OsStr::new(crate::worker::OWNERSHIP_VAR));
            env
        }
        env => environment(env)?,
    };
    let interrupts = Interrupts::never();
    let ctx = AttemptContext {
        layout: &layout,
        binary: &binary,
        env: &env,
        model: text(field(given, "model"))?,
        effort: text(field(given, "effort"))?,
        timeout: seconds(field(given, "timeout"))?,
        system_dir: &path(field(given, "system_dir"))?,
        compose: None,
        interrupts: &interrupts,
    };
    let prompt = text(field(given, "prompt"))?;
    let mut spawned = 0;
    let mut on_spawn = |pid: i32, pgid: i32| {
        spawned += i64::from(pid == pgid);
        Ok(())
    };
    let done = if name == "claude_attempt" {
        review::claude_attempt(&ctx, prompt, Some(&mut on_spawn))
    } else {
        let tools = list(field(given, "tools"))?;
        let run = review::ClaudeRun {
            command: &texts(field(given, "command"))?,
            cwd: &path(field(given, "cwd"))?,
            tools: &tools.iter().map(String::as_str).collect::<Vec<_>>(),
            keep_verdict: field(given, "keep_verdict").truthy(),
        };
        review::claude_run(&ctx, &run, prompt, Some(&mut on_spawn))
    };
    let spawned = Value::int(spawned);
    let done = match done {
        Ok(done) => done,
        Err(AttemptError { error, paid }) => {
            let paid = paid.map_or(Value::None, |paid| {
                Value::List(vec![or_none(paid.figures), shown_reasoning(paid.reasoning)])
            });
            let (kind, value) = answered(Err(error.into()))?;
            return Ok(dict(vec![
                ("spawned", spawned),
                ("failed", dict(vec![(kind, value)])),
                ("paid", paid),
            ]));
        }
    };
    let readings = |readings: Option<Vec<Value>>| readings.map_or(Value::None, Value::List);
    let mut out = vec![("spawned", spawned)];
    out.extend(
        shown_run(&done.run)
            .into_iter()
            .filter(|(key, _)| *key != "stdout"),
    );
    out.extend([
        ("verdict", string(done.verdict)),
        ("limit_error", Value::Bool(done.limit_error)),
        ("limit_detail", optional(done.limit_detail)),
        ("subagents", Value::List(done.subagents)),
        ("readings", readings(done.readings)),
        ("failure", optional(done.failure)),
        ("first_readings", readings(done.first_readings)),
        ("figures", or_none(done.figures)),
        ("reasoning", shown_reasoning(done.reasoning)),
    ]);
    Ok(dict(out))
}

fn run(given: &Value) -> Answer {
    let env = environment(field(given, "env"))?;
    let stdin = match field(given, "stdin") {
        Value::None => None,
        value => Some(text(value)?),
    };
    let bounds = Bounds {
        cwd: &path(field(given, "cwd"))?,
        env: &env,
        timeout: seconds(field(given, "timeout"))?,
        stdin_text: stdin,
    };
    let command = texts(field(given, "command"))?;
    let interrupts = Interrupts::never();
    let done = match field(given, "until_id") {
        Value::None => review::run_bounded(&command, &bounds, None, &interrupts)?,
        id => {
            let id = number(id)?;
            let mut accepts = |output: &[u8]| review::answered(output, id);
            review::run_conversation(&command, &bounds, &mut accepts, &interrupts)?
        }
    };
    Ok(dict(shown_run(&done)))
}

/// The settings check of a sandbox that has only its places.
fn settings(given: &Value) -> Answer {
    let of = |key: &str| path(field(given, key));
    let sandbox = fr::Sandbox {
        runtime_root: of("base")?,
        job_id: "job".to_owned(),
        work_item_id: "item-1".to_owned(),
        base: of("base")?,
        candidate: fr::Candidate {
            repo_root: of("base")?,
            head: String::new(),
            branch: String::new(),
            manifest: Default::default(),
            root_gitignore: String::new(),
            checklist_blob: String::new(),
        },
        writable: list(field(given, "writable"))?,
        refused: Vec::new(),
        git_state: Default::default(),
        refs: Default::default(),
        tmp: of("tmp")?,
        operator_home: of("operator_home")?,
        account_file: of("account_file")?,
    };
    match field(given, "derived") {
        Value::None => match field(given, "write") {
            Value::None => review::check_functional_settings(&sandbox)?,
            _ => return Ok(sandbox.settings()?),
        },
        derived => check_settings(&sandbox, || Ok(derived.clone()))?,
    }
    Ok(Value::None)
}

fn constants() -> Value {
    dict(vec![
        (
            "CLAUDE_PINNED_VERSION",
            string(review::CLAUDE_PINNED_VERSION),
        ),
        ("CLAUDE_DEFAULT_MODEL", string(review::CLAUDE_DEFAULT_MODEL)),
        (
            "CLAUDE_DEFAULT_EFFORT",
            string(review::CLAUDE_DEFAULT_EFFORT),
        ),
        ("CLAUDE_EFFORTS", strings(&review::CLAUDE_EFFORTS)),
        ("CLAUDE_TOOLS", strings(&review::CLAUDE_TOOLS)),
        (
            "CLAUDE_CREDENTIAL_FILE",
            string(review::CLAUDE_CREDENTIAL_FILE),
        ),
        (
            "CLAUDE_FIXED_ENV",
            dict(
                review::CLAUDE_FIXED_ENV
                    .map(|(name, value)| (name, string(value)))
                    .into(),
            ),
        ),
        (
            "CLAUDE_STATE_ENTRIES",
            sorted(&review::CLAUDE_STATE_ENTRIES),
        ),
        (
            "CLAUDE_STARTUP_LOADED",
            sorted(&review::CLAUDE_STARTUP_LOADED),
        ),
        (
            "CLAUDE_SYSTEM_LAYER_DIR",
            string(review::CLAUDE_SYSTEM_LAYER_DIR),
        ),
        (
            "CLAUDE_SYSTEM_LAYER_ENTRIES",
            strings(&review::CLAUDE_SYSTEM_LAYER_ENTRIES),
        ),
        (
            "CLAUDE_FORBIDDEN_HOME_ENTRIES",
            strings(&review::CLAUDE_FORBIDDEN_HOME_ENTRIES),
        ),
        ("LIMIT_ERRORS", sorted(&review::LIMIT_ERRORS)),
    ])
}

fn sorted(names: &[&str]) -> Value {
    let mut names = names.to_vec();
    names.sort_unstable();
    strings(&names)
}

fn call(name: &str, args: &[Value]) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let arg = |index: usize| text(any(index));
    let given = |index: usize| Some(any(index)).filter(|value| !matches!(value, Value::None));
    Ok(match name {
        "sh" => shell(arg(0)?)?,
        "constants" => constants(),
        "run" => run(any(0))?,
        "answered" => Value::Bool(review::answered(&raw(any(0))?, number(any(1))?)),
        "is_limit_error" => Value::Bool(review::is_limit_error(any(0))),
        "scan_rollouts" => {
            let scan = review::scan_rollouts(&path(any(0))?)?;
            dict(vec![
                ("limit", Value::Bool(scan.limit)),
                ("limit_detail", optional(scan.limit_detail)),
                ("limit_error", Value::Bool(scan.limit_error)),
                ("subagents", Value::List(scan.subagents)),
                ("rollouts", Value::List(scan.rollouts)),
            ])
        }
        "end_readings" => {
            let home = path(any(1))?;
            Value::List(match arg(0)? {
                "codex" => review::codex_end_readings(&home)?,
                _ => review::claude_end_readings(&home),
            })
        }
        "claude_argv" => {
            let argv = review::claude_argv(&path(any(0))?, arg(1)?, arg(2)?);
            all_shown(&argv?)
        }
        "check_claude_argv" => {
            review::check_claude_argv(&texts(any(0))?, arg(1)?, arg(2)?)?;
            Value::None
        }
        "claude_environment" => shown_environment(&review::claude_environment(
            &layout(any(0))?,
            &path(any(1))?,
            arg(2)?,
            &environment(any(3))?,
        )),
        "build_claude_home" => string(review::build_claude_home(&layout(any(0))?, &path(any(1))?)?),
        "check_claude_home" => {
            review::check_claude_home(&layout(any(0))?)?;
            Value::None
        }
        "check_claude_outside_layers" => {
            review::check_claude_outside_layers(&path(any(0))?)?;
            Value::None
        }
        "parse_claude_stream" => {
            let stream = review::parse_claude_stream(&raw(any(0))?);
            dict(vec![
                ("init", or_none(stream.init)),
                ("result", or_none(stream.result)),
                ("rate_limits", Value::List(stream.rate_limits)),
            ])
        }
        "check_claude_init" => {
            let tools = match given(2) {
                None => review::CLAUDE_TOOLS.map(str::to_owned).into(),
                Some(tools) => list(tools)?,
            };
            let tools: Vec<&str> = tools.iter().map(String::as_str).collect();
            review::check_claude_init(any(0), arg(1)?, &tools)?;
            Value::None
        }
        "claude_attempt" | "claude_run" => attempt(name, any(0))?,
        "result_reasoning" => shown_reasoning(review::result_reasoning(given(0))),
        "result_figures" => or_none(review::result_figures(given(0))?),
        "add_figures" => or_none(review::add_figures(given(0).cloned(), given(1))?),
        "functional_argv" => {
            let argv = review::functional_argv(&path(any(0))?, arg(1)?, arg(2)?, &texts(any(3))?);
            all_shown(&argv?)
        }
        "check_functional_argv" => {
            let (command, flags) = (texts(any(0))?, texts(any(3))?);
            review::check_functional_argv(&command, arg(1)?, arg(2)?, &flags)?;
            Value::None
        }
        "check_functional_settings" => settings(any(0))?,
        "file_url_path" => shown(review::file_url_path(arg(0)?)?),
        "sessions_in" => all_shown(&review::sessions_in(Path::new(&path(any(0))?))),
        other => return Err(BadRequest(format!("no call {other}")).into()),
    })
}

fn calls(args: &Args) -> Result<Outcome, BadRequest> {
    let mut answers = Vec::new();
    for request in items(args.required(0, "requests")?)? {
        let [name, args @ ..] = items(request)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        answers.push(dict(vec![answered(call(text(name)?, args))?]));
    }
    Ok(Outcome::Value(Value::List(answers)))
}
