//! Operations of `version`, `buildinfo`, `identity` and `handoff`: one, which runs a script of
//! steps and calls. The Python side, with the form of a script and of its result, is
//! `rust/parity/components/controller/adapters/identity_wrappers.py`.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::path_text;

use super::{text, Args, BadRequest, Op, Outcome};
use crate::identity::{ControllerIdentity, Dict, RuntimeResolution};
use crate::runtime::Raised;
use crate::value::Value;
use crate::{buildinfo, handoff, identity, version};

pub(super) const OPS: &[(&str, Op)] = &[("identity.script", script)];

/// What a call gave: its value, or what it raised.
type Called = Result<Value, Raised>;

fn script(args: &Args) -> Result<Outcome, BadRequest> {
    let Value::List(steps) = args.required(0, "steps")? else {
        return Err(BadRequest("steps must be a list".to_owned()));
    };
    let mut out = Vec::new();
    for step in steps {
        let step = Step::new(step)?;
        if prepare(&step)? {
            continue;
        }
        let (tag, value) = match call(&step)? {
            Ok(value) => ("ok", value),
            Err(Raised::Refusal(e)) => (
                "refusal",
                dict(vec![
                    ("class", string(e.kind.class_name())),
                    ("code", string(e.kind.code())),
                    ("message", string(e.message)),
                    ("evidence", Value::Dict(e.evidence)),
                ]),
            ),
            Err(e) => ("exception", string(format!("{}: {e}", e.class_name()))),
        };
        out.push(Value::List(vec![string(step.name), string(tag), value]));
    }
    Ok(Outcome::Value(Value::List(out)))
}

/// `[name, argument, ...]`.
struct Step<'a> {
    name: &'a str,
    args: &'a [Value],
}

impl<'a> Step<'a> {
    fn new(step: &'a Value) -> Result<Self, BadRequest> {
        match step {
            Value::List(items) if !items.is_empty() => Ok(Step {
                name: text(&items[0])?,
                args: &items[1..],
            }),
            _ => Err(BadRequest("a step is [name, argument, ...]".to_owned())),
        }
    }

    fn at(&self, index: usize) -> Result<&'a Value, BadRequest> {
        let missing = || BadRequest(format!("{}: no argument {index}", self.name));
        self.args.get(index).ok_or_else(missing)
    }

    fn str(&self, index: usize) -> Result<&'a str, BadRequest> {
        text(self.at(index)?)
    }

    fn path(&self, index: usize) -> Result<&'a Path, BadRequest> {
        Ok(Path::new(self.str(index)?))
    }

    fn optional(&self, index: usize) -> Result<Option<&'a str>, BadRequest> {
        optional_text(self.at(index)?)
    }

    fn strings(&self, index: usize) -> Result<Vec<String>, BadRequest> {
        let Value::List(items) = self.at(index)? else {
            return Err(BadRequest(format!("{}: not a list", self.name)));
        };
        items
            .iter()
            .map(|item| Ok(text(item)?.to_owned()))
            .collect()
    }

    fn dict(&self, index: usize) -> Result<&'a Dict, BadRequest> {
        match self.at(index)? {
            Value::Dict(items) => Ok(items),
            _ => Err(BadRequest(format!("{}: not an object", self.name))),
        }
    }

    fn identity(&self, index: usize) -> Result<ControllerIdentity, BadRequest> {
        let fields = self.at(index)?;
        let field = |name: &str| fields.get(name).unwrap_or(&Value::None);
        let string = |name: &str| Ok::<_, BadRequest>(text(field(name))?.to_owned());
        let maybe = |name: &str| Ok(optional_text(field(name))?.map(ToOwned::to_owned));
        Ok(ControllerIdentity {
            generation: some(field("generation")),
            source_root: string("source_root")?.into(),
            origin_source_root: maybe("origin_source_root")?.map(PathBuf::from),
            source_kind: string("source_kind")?,
            source_commit: maybe("source_commit")?,
            tree_digest: maybe("tree_digest")?,
            generation_source: maybe("generation_source")?,
            pinned_at: string("pinned_at")?,
            runtime_kind: maybe("runtime_kind")?
                .unwrap_or_else(|| identity::RUNTIME_KIND_SOURCE.to_owned()),
            version: string("version")?,
            build: match field("build") {
                Value::Dict(build) => Some(build.clone()),
                _ => None,
            },
            runtime_reason: maybe("runtime_reason")?,
        })
    }
}

fn some(value: &Value) -> Option<Value> {
    (!matches!(value, Value::None)).then(|| value.clone())
}

fn optional_text(value: &Value) -> Result<Option<&str>, BadRequest> {
    match value {
        Value::None => Ok(None),
        value => text(value).map(Some),
    }
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn strings(items: &[&str]) -> Value {
    Value::List(items.iter().copied().map(string).collect())
}

fn maybe(value: Option<impl Into<String>>) -> Value {
    value.map_or(Value::None, string)
}

fn dict(items: Vec<(&str, Value)>) -> Value {
    Value::Dict(crate::runtime::evidence(items))
}

fn hex(text: &str) -> Result<Vec<u8>, BadRequest> {
    let byte = |i| u8::from_str_radix(&text[i..i + 2], 16);
    let bytes: Result<_, _> = (0..text.len()).step_by(2).map(byte).collect();
    bytes.map_err(|e| BadRequest(e.to_string()))
}

/// Runs a step that prepares something; whether it was one.
fn prepare(step: &Step) -> Result<bool, BadRequest> {
    let done = match step.name {
        "git" => {
            let args = step.args.iter().map(text).collect::<Result<Vec<_>, _>>()?;
            let done = Command::new("git")
                .args(&args)
                .envs(super::functional_run::NO_TIDYING)
                .output();
            done.and_then(|done| match done.status.success() {
                true => Ok(()),
                false => Err(std::io::Error::other(format!("git {args:?} failed"))),
            })
        }
        "write" => {
            let parent = step.path(0)?.parent().unwrap_or(Path::new("."));
            let made = std::fs::create_dir_all(parent);
            made.and(std::fs::write(step.path(0)?, step.str(1)?))
        }
        "write-hex" => {
            let name = OsString::from_vec(hex(step.str(1)?)?);
            let made = std::fs::create_dir_all(step.path(0)?);
            made.and(std::fs::write(step.path(0)?.join(name), hex(step.str(2)?)?))
        }
        "mkdir" => std::fs::create_dir_all(step.path(0)?),
        "remove" => {
            let path = step.path(0)?;
            if path.is_dir() && !path.is_symlink() {
                std::fs::remove_dir_all(path)
            } else {
                std::fs::remove_file(path)
            }
        }
        "symlink" => std::os::unix::fs::symlink(step.path(0)?, step.path(1)?),
        "env" => {
            // The shim has one thread, so nothing else reads the environment meanwhile.
            match step.optional(1)? {
                Some(value) => std::env::set_var(step.str(0)?, value),
                None => std::env::remove_var(step.str(0)?),
            }
            Ok(())
        }
        _ => return Ok(false),
    };
    done.map(|()| true)
        .map_err(|e| BadRequest(format!("{} {:?}: {e}", step.name, step.args)))
}

fn plain<T>(result: Result<T, WorkflowError>, value: impl Fn(T) -> Value) -> Called {
    result.map(value).map_err(Raised::from)
}

fn resolution(answer: RuntimeResolution) -> Value {
    Value::List(vec![
        string(answer.runtime_kind),
        string(path_text(&answer.code_root)),
        answer.build.map_or(Value::None, Value::Dict),
        maybe(answer.reason),
        string(answer.version),
    ])
}

fn handoff_fields(found: Option<handoff::Handoff>) -> Value {
    let Some(found) = found else {
        return Value::None;
    };
    Value::List(vec![
        found.from_generation,
        maybe(found.from_commit),
        found.to_generation,
        maybe(found.to_commit),
        string(path_text(&found.source_root)),
        maybe(found.from_version),
        maybe(found.to_version),
    ])
}

fn write_handoff_record(s: &Step) -> Result<Called, BadRequest> {
    let Value::List(fields) = s.at(1)? else {
        return Err(BadRequest("a handoff is a list".to_owned()));
    };
    let fields = Step {
        name: s.name,
        args: fields,
    };
    let field = |index| Ok::<_, BadRequest>(fields.optional(index)?.map(ToOwned::to_owned));
    let found = handoff::Handoff {
        from_generation: fields.at(0)?.clone(),
        from_commit: field(1)?,
        to_generation: fields.at(2)?.clone(),
        to_commit: field(3)?,
        source_root: fields.path(4)?.to_owned(),
        from_version: field(5)?,
        to_version: field(6)?,
    };
    Ok(handoff::write_handoff_record(
        s.path(0)?,
        &found,
        &s.strings(2)?,
        &s.strings(3)?,
        s.str(4)?,
        s.str(5)?,
    ))
}

fn constants() -> Value {
    Value::List(vec![
        strings(&identity::SNAPSHOT_DIRS),
        strings(&identity::SNAPSHOT_FILES),
        string(identity::SOURCE_PIN_NAME),
        string(identity::EXEC_HANDOFF_ENV),
        string(identity::SOURCE_KIND_COMMIT),
        string(identity::SOURCE_KIND_WORKTREE),
        string(identity::SOURCE_KIND_UNPINNED),
        string(identity::SOURCE_KIND_PACKAGE),
        string(identity::RUNTIME_KIND_SOURCE),
        string(identity::RUNTIME_KIND_PACKAGE),
        string(identity::RUNTIME_KIND_UNIDENTIFIED),
        string(identity::GENERATION_SOURCE_PACKAGE),
        string(identity::UNKNOWN_VERSION),
        string(version::DISTRIBUTION_NAME),
        string(version::NO_TAG_VERSION),
        string(buildinfo::BUILD_INFO_NAME),
        Value::int(buildinfo::BUILD_INFO_SCHEMA_VERSION),
        string(buildinfo::PACKAGE_NAME),
        strings(&buildinfo::BUILD_ORIGINS),
    ])
}

fn call(s: &Step) -> Result<Called, BadRequest> {
    let str = |value: String| string(value);
    let maybe = |value: Option<String>| maybe(value);
    Ok(match s.name {
        "version.parse_static_version" => {
            plain(version::parse_static_version(s.str(0)?, s.str(1)?), maybe)
        }
        "version.declares_dynamic_version" => plain(
            version::declares_dynamic_version(s.str(0)?, s.str(1)?),
            Value::Bool,
        ),
        "version.static_pyproject_version" => {
            plain(version::static_pyproject_version(s.path(0)?), maybe)
        }
        "version.tag_version" => plain(version::tag_version(s.path(0)?, s.str(1)?), str),
        "version.source_version" => plain(version::source_version(s.path(0)?), str),
        "version.local_build_version" => plain(version::local_build_version(s.path(0)?), str),
        "version.package_version" => plain(version::package_version(s.path(0)?), str),
        "buildinfo.tag_for_version" => plain(buildinfo::tag_for_version(s.str(0)?), str),
        "buildinfo.version_for_tag" => plain(buildinfo::version_for_tag(s.str(0)?), str),
        "buildinfo.compute_package_digest" => {
            plain(buildinfo::compute_package_digest(s.path(0)?), str)
        }
        "buildinfo.digest_of_file_hashes" => {
            let entries = s.dict(0)?.iter();
            let entries = entries
                .map(|(path, hash)| Ok((path.clone(), text(hash)?.to_owned())))
                .collect::<Result<Vec<_>, BadRequest>>()?;
            plain(buildinfo::digest_of_file_hashes(&entries), str)
        }
        "buildinfo.validate_build_info" => plain(
            buildinfo::validate_build_info(s.at(0)?, s.str(1)?),
            |info| Value::Dict(info.to_dict()),
        ),
        "identity.constants" => Ok(constants()),
        "identity.read_exec_handoff" => plain(identity::read_exec_handoff(), |found| {
            found.unwrap_or(Value::None)
        }),
        "identity.compute_tree_digest" => plain(identity::compute_tree_digest(s.path(0)?), str),
        "identity.is_dirty" => plain(identity::is_dirty(s.path(0)?), Value::Bool),
        "identity.parse_generation" => identity::parse_generation(s.str(0)?, s.str(1)?),
        "identity.read_generation" => identity::read_generation(s.path(0)?)
            .map(|(generation, source)| Value::List(vec![generation, string(source)])),
        "identity.source_probe_failure" => plain(identity::source_probe_failure(s.path(0)?), maybe),
        "identity.best_effort_version" => plain(identity::best_effort_version(s.path(0)?), str),
        "identity.resolve_runtime" => plain(identity::resolve_runtime(s.path(0)?), resolution),
        "identity.resolution" => Ok(resolution(s.identity(0)?.resolution())),
        "identity.package_commit" => plain(identity::package_commit(s.dict(0)?), |commit| commit),
        "identity.runtime_record" => Ok(identity::runtime_record(&s.identity(0)?)),
        "identity.describe_runtime" => plain(identity::describe_runtime(&s.identity(0)?), str),
        "identity.short" => Ok(maybe(identity::short(s.optional(0)?))),
        "identity.verify_snapshot_directory" => {
            identity::verify_snapshot_directory(s.path(0)?, s.str(1)?).map(Value::Bool)
        }
        "identity.read_package_generation" => identity::read_package_generation(s.path(0)?),
        "identity.snapshot_version" => {
            let (kind, origin) = (s.str(1)?, s.path(2)?);
            identity::snapshot_version(s.path(0)?, kind, origin, s.optional(3)?).map(str)
        }
        "identity.pinned_version" => identity::pinned_version(s.at(0)?, s.path(1)?).map(str),
        "identity.refuse_unverifiable_package" => {
            let allow = *s.at(2)? == Value::Bool(true);
            identity::refuse_unverifiable_package(s.path(0)?, s.dict(1)?, allow)
                .map(|()| Value::None)
        }
        "handoff.read_committed_version" => {
            plain(handoff::read_committed_version(s.path(0)?), maybe)
        }
        "handoff.detect" => handoff::detect(&s.identity(0)?, s.path(1)?).map(handoff_fields),
        "handoff.write_handoff_record" => return write_handoff_record(s),
        name => return Err(BadRequest(format!("no step or call {name}"))),
    })
}
