//! The commands that write, and those that show the state of the runtime root: which program they
//! run as, where the root is, and the restart from a copy.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use workflow_core::clock::SystemClock;
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{oserror, py_join};

use super::{Failure, Invocation, Result};
use crate::errors::{ControllerError, ErrorKind};
use crate::identity::{
    read_exec_handoff, runtime_record, ControllerIdentity, EXEC_HANDOFF_ENV, SOURCE_KIND_UNPINNED,
};
use crate::job;
use crate::runtime::{self, evidence};
use crate::self_copy::{self, recorded_path, NotStarted, OwnProgram};
use crate::settings;
use crate::value::Value;

/// `verify-claude` and `verify-codex` write the runtime root, but never the settings file.
const LEAVE_SETTINGS: [&str; 2] = ["verify-claude", "verify-codex"];

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

/// A pinned program and where it works.
pub(super) struct Pinned<'a> {
    pub(super) program: &'a OwnProgram,
    pub(super) identity: &'a ControllerIdentity,
    pub(super) runtime_root: &'a Path,
}

impl Invocation<'_> {
    /// The rest of `_dispatch`, from `identity.pin()` on.
    pub(super) fn dispatch_pinned(&mut self) -> Result<u8> {
        let command = self.args.command();
        let program = OwnProgram::open(self.block)?;
        let identity = self_copy::identity(&program, &SystemClock)?;
        let restarts = restarts()?;
        // No thread runs yet.
        std::env::remove_var(EXEC_HANDOFF_ENV);

        let origin = identity.origin_source_root.as_deref();
        let origin = origin.unwrap_or(&identity.source_root);
        let named = self.args.path("runtime_dir");
        let kind = &identity.runtime_kind;
        let (root, row) = runtime::resolve_runtime_root(named.as_deref(), origin, kind, None)?;
        let reads_only = matches!(command, "inspect" | "explain" | "status");
        runtime::ensure_runtime_root(&root, row)?;

        let is_pinned = identity.source_kind != SOURCE_KIND_UNPINNED;
        if !is_pinned && !reads_only {
            return self.restart(&program, &root, restarts);
        }

        // Before the identity is written: `status` shows what was there.
        let found = pre_existing_state(&root, row)?;
        let record = identity_record(&program, &identity, restarts)?;
        runtime::write_json(&root, "identity.json", &record)?;
        let writes = !reads_only && !LEAVE_SETTINGS.contains(&command);
        self.apply_settings(writes, (!reads_only).then_some(root.as_path()))?;

        let pinned = Pinned {
            program: &program,
            identity: &identity,
            runtime_root: &root,
        };
        match command {
            "verify-claude" | "verify-codex" => self.verify(&pinned),
            "status" => self.status(&pinned, &found),
            "inspect" => self.inspect(&pinned),
            "explain" => self.explain(&pinned),
            "resume" => self.resume(&pinned),
            "milestone-binding" => self.milestone_binding(&pinned),
            "step" => self.step(&pinned),
            _ => self.run(&pinned),
        }
    }

    /// Goes on as a checked copy of this program, with the resolved places in front of the same
    /// arguments. It returns only when that fails.
    fn restart(&self, program: &OwnProgram, root: &Path, restarts: i64) -> Result<u8> {
        if restarts >= 1 {
            let message =
                "already re-execed once from an unpinned source and reached the unpinned \
                           branch again -- refusing a second exec rather than looping";
            let refusal = ControllerError::new(ErrorKind::SourceSnapshotError, message);
            return Err(refusal
                .with_evidence(evidence(vec![
                    ("raised_by", text("cli.main")),
                    ("exec_depth", Value::int(restarts)),
                ]))
                .into());
        }
        let allow_dirty = self.args.flag("allow_dirty_source");
        let copy = self_copy::materialise(program, root, allow_dirty, &SystemClock, &|_| {})?;
        let mut args: Vec<OsString> = vec!["--runtime-dir".into(), root.into()];
        if let Some(path) = self.args.path("settings") {
            args.push("--settings".into());
            args.push(settings::resolve_path(Some(&path), None, None)?.into());
        }
        let rest = without_option(self.argv, "--runtime-dir");
        args.extend(without_option(&rest, "--settings"));
        match self_copy::start(&copy, root, &args, restarts + 1, self.interrupts) {
            Ok(never) => match never {},
            Err(NotStarted::Raised(error)) => Err(error.into()),
            Err(NotStarted::Interrupted) => Err(Failure::Interrupted),
        }
    }
}

/// How often this process restarted already, by what its parent says. A number that cannot be read
/// counts as once, so that it never leads to one more restart.
fn restarts() -> Result<i64, WorkflowError> {
    let handoff = read_exec_handoff()?;
    Ok(
        match handoff.as_ref().map(|found| found.get("exec_depth")) {
            None | Some(None) => 0,
            Some(Some(Value::Int(depth))) => depth.parse().unwrap_or(1),
            Some(Some(_)) => 1,
        },
    )
}

/// `_strip_option`: `argv` without `option VALUE` and `option=VALUE`.
fn without_option(argv: &[OsString], option: &str) -> Vec<OsString> {
    let mut left = Vec::new();
    let mut words = argv.iter();
    while let Some(word) = words.next() {
        if word == OsStr::new(option) {
            words.next();
            continue;
        }
        let value = word.as_bytes().strip_prefix(option.as_bytes());
        if !value.is_some_and(|value| value.starts_with(b"=")) {
            left.push(word.clone());
        }
    }
    left
}

/// `_capture_pre_existing_state`, with the row of the ladder that gave the root.
fn pre_existing_state(root: &Path, row: i64) -> Result<Value> {
    let had_any = std::fs::read_dir(root)
        .map_err(|error| oserror(&error, Some(root), None))?
        .next()
        .is_some();
    let read = |name: &str| -> Result<Value> {
        let found = runtime::read_json(&py_join(root, Path::new(name)))?;
        Ok(found.unwrap_or(Value::None))
    };
    let (identity, handoff) = (read("identity.json")?, read("handoff.json")?);
    let jobs = job::job_file_paths(root).into_iter();
    let jobs = jobs.map(|path| text(path.file_stem().unwrap_or_default().to_string_lossy()));
    Ok(Value::Dict(evidence(vec![
        ("had_any_state", Value::Bool(had_any)),
        ("identity", identity),
        ("handoff", handoff),
        ("job_ids", Value::List(jobs.collect())),
        ("ladder_row", Value::int(row)),
    ])))
}

/// `_write_identity_record`. No interpreter runs a program: its own path stands in the place of one.
fn identity_record(
    program: &OwnProgram,
    identity: &ControllerIdentity,
    restarts: i64,
) -> Result<Value> {
    let optional = |value: &Option<String>| value.clone().map_or(Value::None, Value::Str);
    let path = |path: &Path| recorded_path(path, "the path of the program").map(Value::Str);
    let origin = identity.origin_source_root.as_deref();
    let origin = origin.map(path).transpose()?.unwrap_or(Value::None);
    let generation = identity.generation.clone().unwrap_or(Value::None);
    Ok(Value::Dict(evidence(vec![
        ("schema_version", Value::int(1)),
        ("generation", generation),
        ("source_root", path(&identity.source_root)?),
        ("origin_source_root", origin),
        ("source_kind", text(&identity.source_kind)),
        ("source_commit", optional(&identity.source_commit)),
        ("tree_digest", optional(&identity.tree_digest)),
        ("generation_source", optional(&identity.generation_source)),
        ("pinned_at", text(&identity.pinned_at)),
        ("controller_runtime", runtime_record(identity)),
        ("interpreter_executable", path(&program.path)?),
        ("interpreter_safe_path", Value::None),
        ("interpreter_sys_path", Value::List(Vec::new())),
        ("exec_depth", Value::int(restarts)),
    ])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_option_goes_in_both_spellings_and_nothing_else() {
        let words = |text: &str| -> Vec<OsString> { text.split(' ').map(Into::into).collect() };
        let argv = "--json --settings a --settings=b --settingsx c run --settings-y=1 --settings";
        assert_eq!(
            without_option(&words(argv), "--settings"),
            words("--json --settingsx c run --settings-y=1")
        );
        assert!(without_option(&[], "--settings").is_empty());
    }
}
