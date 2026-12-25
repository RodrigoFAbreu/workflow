//! The parity shim's operations for `install` and `child_env`.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::path_text;
use workflow_platform::process::Interrupts;
use workflow_pyvalue::value::Value;

use crate::child_env::child_env;
use crate::install::{self, Drift, InstallError, Origin, Status, UpdatePlan};
use crate::parity_advice::advised;
use crate::parity_compatibility::{bytes_path, dict, list, optional, owned_list, str};
use crate::parity_ops::{Args, BadRequest, Op, Outcome};
use crate::parity_release::{
    exception, fields, installation_of, of_installation, refusal, release_failure,
};
use crate::parity_report::refused;
use crate::parity_source::encoded;
use crate::release::{sha256, Release};

const NOW: &str = "2000-01-02T00:00:00Z";

type Checked<T> = Result<T, BadRequest>;

pub(crate) const OPS: &[(&str, Op)] = &[
    ("install.run", run),
    ("install.constants", |_| {
        Ok(Outcome::Value(dict([
            ("CLAUDE_END_MARKER", str(install::CLAUDE_END_MARKER)),
            ("RECORD_PATH", str(install::RECORD_PATH)),
            ("RECORD_TMP_PATH", str(install::RECORD_TMP_PATH)),
            ("OUTSIDE_DETAIL", str(install::OUTSIDE_DETAIL)),
            ("GIT_DETAIL", str(install::GIT_DETAIL)),
            ("UNKNOWN_GIT_DETAIL", str(install::UNKNOWN_GIT_DETAIL)),
        ])))
    }),
    ("install.child_env", |args| {
        let env = child_env(&bytes_path(text(args.required(0, "target")?)?));
        let path = env.get(OsStr::new("PATH"));
        Ok(Outcome::Value(match path {
            Some(path) => str(&path_text(Path::new(path))),
            None => Value::None,
        }))
    }),
];

fn text(value: &Value) -> Checked<&str> {
    match value {
        Value::Str(text) => Ok(text),
        _ => Err(BadRequest("expected a string".to_owned())),
    }
}

/// `call.get(key)`, `None` for a missing key.
fn of<'a>(call: &'a Value, key: &str) -> &'a Value {
    call.get(key).unwrap_or(&Value::None)
}

fn run(args: &Args) -> Checked<Outcome> {
    let Value::List(calls) = args.required(0, "calls")? else {
        return Err(BadRequest("calls must be a list".to_owned()));
    };
    let results = calls.iter().map(one);
    let results = results.collect::<Checked<_>>()?;
    Ok(Outcome::Value(Value::List(results)))
}

fn one(call: &Value) -> Checked<Value> {
    let error = match answer(call)? {
        Ok(value) => return Ok(encoded(Outcome::Value(value))),
        Err(error) => error,
    };
    let target = target(call)?;
    let command = match text(of(call, "do"))? {
        "plan" => "update",
        done => done,
    };
    let said = advised(&error, command, &target);
    let findings = match of(call, "report") {
        Value::Bool(true) => {
            Some(refused(&target, &error).map_err(|e| BadRequest(e.frame_text()))?)
        }
        _ => None,
    };
    let Value::Dict(mut found) = encoded(failure(error)) else {
        return Err(BadRequest("an outcome is an object".to_owned()));
    };
    found.push(("step".to_owned(), said));
    found.extend(findings.map(|findings| ("findings".to_owned(), findings)));
    Ok(Value::Dict(found))
}

fn target(call: &Value) -> Checked<std::path::PathBuf> {
    match of(call, "target") {
        Value::None => Ok("t".into()),
        target => text(target).map(bytes_path),
    }
}

fn shell(script: &str) -> Checked<Value> {
    let done = Command::new("sh").args(["-c", script]).output();
    let done = done.map_err(|e| BadRequest(e.to_string()))?;
    if !done.status.success() {
        return Err(BadRequest(format!("failed: {script}")));
    }
    let printed = String::from_utf8(done.stdout).map_err(|e| BadRequest(e.to_string()))?;
    Ok(Value::Str(printed))
}

fn latin1(text: &str) -> Vec<u8> {
    text.chars().map(|c| c as u8).collect()
}

fn shown(bytes: &[u8]) -> Value {
    Value::Str(bytes.iter().map(|b| char::from(*b)).collect())
}

fn merged((bytes, action): (Vec<u8>, &str)) -> Value {
    Value::List(vec![shown(&bytes), str(action)])
}

fn answer(call: &Value) -> Checked<Result<Value, InstallError>> {
    let target = &target(call)?;
    let done = text(of(call, "do"))?;
    let data = || text(of(call, "data")).map(latin1);
    Ok(match done {
        "sh" => return shell(text(of(call, "script"))?).map(Ok),
        "uninstall" => install::uninstall(target, &Interrupts::never()).map(|r| owned_list(&r)),
        "merge_gitignore" => install::merge_gitignore(target, &data()?).map(merged),
        "merge_claude_md" => install::merge_claude_md(target, &data()?).map(merged),
        "write" => installation_of(of(call, "fields"))?
            .write(target)
            .map(|path| str(&path_text(&path)))
            .map_err(InstallError::from),
        "managed_claude_section" => Ok(shown(&install::managed_claude_section(&data()?))),
        "record_head" => install::record_head(of(call, "version"), of(call, "profile"))
            .map(Value::Str)
            .map_err(InstallError::from),
        "status" if *of(call, "release") == Value::None => {
            install::status(target, None).and_then(status)
        }
        _ => {
            let release = match Release::new(&bytes_path(text(of(call, "release"))?)) {
                Ok(release) => release,
                Err(error) => return Ok(Err(error.into())),
            };
            with_release(call, done, target, &release)?
        }
    })
}

fn with_release(
    call: &Value,
    done: &str,
    target: &Path,
    release: &Release,
) -> Checked<Result<Value, InstallError>> {
    let from = Origin {
        release,
        source: of(call, "source"),
    };
    let profile = match of(call, "profile") {
        Value::None => None,
        profile => Some(text(profile)?),
    };
    let force = *of(call, "force") == Value::Bool(true);
    let now = match of(call, "now") {
        Value::None => NOW,
        now => text(now)?,
    };
    let now = Some(now);
    let never = Interrupts::never();
    let plan = || install::plan_update(target, from, profile, force, now, &never);
    Ok(match done {
        "bootstrap" => {
            let profile = profile.unwrap_or("full");
            install::bootstrap(target, from, profile, force, now, &never).map(|r| fields(&r))
        }
        "update" => install::update(target, from, profile, force, now, &never)
            .map(|(record, changes)| Value::List(vec![fields(&record), owned_list(&changes)])),
        "plan" => plan().map(|p| shown_plan(&p)),
        "apply" => {
            let other = Release::new(&bytes_path(text(of(call, "other"))?));
            let applied = plan().and_then(|plan| install::apply_update(&plan, &other?, &never));
            applied.map(|r| fields(&r))
        }
        "drift" => install::drift(target, release)
            .map(|found| Value::List(found.iter().map(|d| drift(d, true)).collect())),
        "verify" => install::verify(target, release).map(|r| owned_list(&r)),
        "status" => install::status(target, Some(release)).and_then(status),
        _ => return Err(BadRequest(format!("unknown call {done:?}"))),
    })
}

fn drift(found: &Drift, with_text: bool) -> Value {
    if with_text {
        return list(&[&found.path, found.kind, &found.detail, &found.to_string()]);
    }
    dict([
        ("path", str(&found.path)),
        ("kind", str(found.kind)),
        ("detail", str(&found.detail)),
    ])
}

fn status(found: Status) -> Result<Value, InstallError> {
    let rendered = found.render()?;
    let shown = dict([
        ("managed", Value::Bool(found.managed)),
        ("workflow_version", found.workflow_version),
        ("profile", found.profile),
        ("problems", owned_list(&found.problems)),
        ("verified", Value::Bool(found.verified)),
    ]);
    Ok(Value::List(vec![shown, Value::Str(rendered)]))
}

fn shown_plan(plan: &UpdatePlan) -> Value {
    let writes = plan.writes.iter().map(|w| {
        Value::List(vec![
            str(&w.path),
            optional(w.data.as_deref().map(sha256).as_deref()),
            Value::Bool(w.executable),
            Value::Bool(w.mode_only()),
        ])
    });
    let left = plan.left_alone.iter().map(|l| list(&[&l.path, l.reason]));
    dict([
        ("profile", plan.profile.clone()),
        ("changes", owned_list(&plan.changes)),
        ("removals", owned_list(&plan.removals)),
        ("writes", Value::List(writes.collect())),
        ("left_alone", Value::List(left.collect())),
        ("overwrites", owned_list(&plan.overwrites)),
        ("current", fields(&plan.current)),
        ("updated", fields(&plan.updated)),
    ])
}

fn failure(error: InstallError) -> Outcome {
    let plain = |class: &'static str, message| refusal(class, message, Vec::new());
    let listed = |found: Vec<Drift>| Value::List(found.iter().map(|d| drift(d, false)).collect());
    match error {
        InstallError::Install(m) => plain("InstallError", m),
        InstallError::AlreadyManaged(m) => plain("AlreadyManagedError", m),
        InstallError::NotManaged(m) => plain("NotManagedError", m),
        InstallError::TargetNotFound(m) => plain("TargetNotFoundError", m),
        InstallError::NotAGitRepository(m) => plain("NotAGitRepositoryError", m),
        InstallError::UnknownProfile(m) => plain("UnknownProfileError", m),
        InstallError::Collision {
            message,
            collisions,
        } => refusal(
            "CollisionError",
            message,
            vec![("collisions", listed(collisions))],
        ),
        InstallError::Drift { message, drifted } => {
            refusal("DriftError", message, vec![("drifted", listed(drifted))])
        }
        InstallError::Installation(error) => of_installation(Err(error)),
        InstallError::Release(error) => release_failure(error),
        InstallError::Python(error) => exception(&error),
        InstallError::Interrupted => {
            exception(&WorkflowError::builtin("KeyboardInterrupt", String::new()))
        }
    }
}
