//! The standalone Python call sites of prepare-ai-review.sh (slice G1).

use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use serde_json::{Map, Value};

use crate::errors::is_a;
use crate::fingerprint::artifacts_path_for_work_item;
use crate::fingerprint_changes::{write_changes_since_review, ChangesDirs};
use crate::fingerprint_git::{load_plan_stage_classification, resolve_plan_stage_metadata};
use crate::fingerprint_manifest::read_manifest_identifiers;
use crate::fingerprint_staging::{
    refresh_files_copy_from_pin, seed_plan_review_inputs, PlanStageFields,
};
use crate::git::{self, GitEnv, GitRunner, SystemGit};
use crate::git_transitions_5f::{
    implementation_provenance_interval_reachable, verify_implementation_provenance_interval,
};
use crate::pure_state::plan_checks::{
    assert_plan_artifact_declaration_coverage, assert_plan_checkpoint_anchors,
    assert_plan_governing_version_sweep,
};
use crate::pyfmt::conv::{py_getitem, py_int_from_str};
use crate::pyfmt::ops::{py_get, py_sorted, py_subscript};
use crate::pyfmt::os::{
    oserror, py_is_file, py_join, py_realpath, read_text, read_text_replace, unlink_missing_ok,
    write_bytes, ReadTextFail,
};
use crate::pyfmt::setorder::{frozenset_of, OrderedSet};
use crate::pyfmt::{py_eq, py_repr_str, py_repr_value, py_str_value, py_truthy};
use crate::wferr::Error;

type Result<T> = std::result::Result<T, Error>;

/// The generator helpers can write filesystem bytes directly to stdout.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Output {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub status: i32,
}

impl Output {
    fn stdout(text: impl Into<Vec<u8>>) -> Self {
        Self {
            stdout: text.into(),
            ..Self::default()
        }
    }

    fn stderr(text: impl Into<Vec<u8>>, status: i32) -> Self {
        Self {
            stderr: text.into(),
            status,
            ..Self::default()
        }
    }

    fn exception(error: Error) -> Self {
        let class = error.class_name();
        let module = crate::exception_table::EXCEPTION_CLASSES
            .iter()
            .chain(crate::exception_table::BUILTIN_EXCEPTION_CLASSES)
            .find(|(name, _, _)| *name == class)
            .map(|(_, _, module)| *module);
        let class = match module {
            None | Some("builtins") => class.to_owned(),
            Some(module) => format!("{module}.{class}"),
        };
        let message = error.message();
        let last = if message.is_empty() {
            class
        } else {
            format!("{class}: {message}")
        };
        Self::stderr(format!("Traceback (most recent call last):\n{last}\n"), 1)
    }
}

/// Dispatch the positional arguments. Like the snippets' argv indexing, extra arguments
/// are ignored and missing arguments raise. There is no option parsing at this boundary.
pub fn run(args: &[OsString]) -> Output {
    let Some((name, args)) = args.split_first() else {
        return Output::stderr("workflow generator: missing helper name\n", 2);
    };
    let git = SystemGit::default();
    let result = match name.to_str() {
        Some("plan-preflight") => plan_preflight(&git, args),
        Some("plan-check-pin") => plan_check_pin(&git, args),
        Some("implementation-guard") => implementation_guard(&git, args),
        Some("plan-seed-inputs") => plan_seed_inputs(args),
        Some("plan-refresh-pin") => plan_refresh_pin(&git, args),
        Some("plan-amendment-diff") => plan_amendment_diff(&git, args),
        Some("plan-changes") => plan_changes(&git, args),
        Some("implementation-changes") => implementation_changes(&git, args),
        Some("token") => token(),
        Some("realpath") => realpath(args),
        _ => return Output::stderr(format!("workflow generator: unknown helper {name:?}\n"), 2),
    };
    result.unwrap_or_else(Output::exception)
}

fn arg(args: &[OsString], index: usize) -> Result<&OsStr> {
    args.get(index)
        .map(OsString::as_os_str)
        .ok_or_else(|| Error::builtin("IndexError", "list index out of range"))
}

fn text_arg(args: &[OsString], index: usize) -> Result<&str> {
    let value = arg(args, index)?;
    value.to_str().ok_or_else(|| {
        Error::builtin(
            "ValueError",
            format!("generator argument {} is not UTF-8: {value:?}", index + 1),
        )
    })
}

fn path_arg(args: &[OsString], index: usize) -> Result<&Path> {
    Ok(Path::new(arg(args, index)?))
}

fn read_state(root: &Path) -> Result<Value> {
    let path = py_join(root, Path::new("docs/ai-workflow/WORKFLOW_STATE.json"));
    let text = read_text(&path).map_err(|error| match error {
        ReadTextFail::Os(error) => Error::from(error.exception(&path)),
        ReadTextFail::Decode(error) => Error::from(error),
    })?;
    Ok(crate::pyjson::loads(&text)?)
}

fn item_of<'a>(state: &'a Value, item: &str) -> Result<&'a Value> {
    let Some(items) = py_get(state, "work_items")? else {
        return Ok(&Value::Null);
    };
    Ok(py_get(items, item)?.unwrap_or(&Value::Null))
}

fn plan_preflight(git: &dyn GitRunner, args: &[OsString]) -> Result<Output> {
    let item = arg(args, 0)?;
    let base = arg(args, 1)?;
    let root = path_arg(args, 2)?;
    let Some(item) = item.to_str() else {
        // A surrogateescaped byte cannot match the work-item slug grammar.
        // Python's message is the ID itself, written with surrogateescape.
        let mut output = b"error::InvalidWorkItemIdError: ".to_vec();
        output.extend(item.as_bytes());
        output.push(b'\n');
        return Ok(Output::stdout(output));
    };
    let metadata = match resolve_plan_stage_metadata(git, root, item, None) {
        Ok(metadata) => metadata,
        Err(error) if error.is_parity_domain_refusal() => return Err(error),
        Err(error) => {
            return Ok(Output::stdout(format!(
                "error::{}: {}\n",
                error.class_name(),
                error.message()
            )))
        }
    };
    if metadata.base_commit.as_str().map(OsStr::new) != Some(base) {
        return Ok(Output::stdout(format!(
            "mismatch_base::{}\n",
            py_str_value(&metadata.base_commit)
        )));
    }
    let state = read_state(root)?;
    let mirror = py_get(item_of(&state, item)?, "plan_revision")?.unwrap_or(&Value::Null);
    if !py_eq(mirror, &metadata.plan_revision) {
        return Ok(Output::stdout(format!(
            "mismatch_revision::{}::{}\n",
            py_str_value(mirror),
            py_str_value(&metadata.plan_revision)
        )));
    }
    Ok(Output::stdout("ok\n"))
}

fn plan_check_pin(git: &dyn GitRunner, args: &[OsString]) -> Result<Output> {
    let root = path_arg(args, 0)?;
    let item = text_arg(args, 1)?;
    let pin = py_join(root, path_arg(args, 2)?);
    let result = assert_plan_checkpoint_anchors(git, root, item, None, Some(&pin), true)
        .and_then(|()| assert_plan_governing_version_sweep(git, root, item, None, Some(&pin), true))
        .and_then(|()| {
            assert_plan_artifact_declaration_coverage(git, root, item, None, Some(&pin), true)
        });
    match result {
        Ok(()) => Ok(Output::default()),
        Err(error)
            if [
                "AmendmentAnchorCoverageError",
                "AmendmentAnchorMalformedError",
                "AmendmentCheckpointIdShapeError",
                "AmendmentPostRegistryMalformedError",
                "PlanGoverningVersionSweepError",
                "PlanArtifactDeclarationCoverageError",
            ]
            .iter()
            .any(|class| is_a(error.class_name(), class)) =>
        {
            Ok(Output::stderr(
                format!("error: {}: {}\n", error.class_name(), error.message()),
                1,
            ))
        }
        Err(error) => Err(error),
    }
}

fn mismatch(reason: String) -> Output {
    Output::stdout(format!("status: mismatch\nreason: {reason}\n"))
}

fn implementation_guard(git: &dyn GitRunner, args: &[OsString]) -> Result<Output> {
    if args.len() < 6 {
        return Err(Error::builtin(
            "ValueError",
            format!(
                "not enough values to unpack (expected 6, got {})",
                args.len()
            ),
        ));
    };
    let root = path_arg(args, 0)?;
    let item = text_arg(args, 1)?;
    let head = text_arg(args, 2)?;
    let previous = text_arg(args, 3)?;
    let revision = text_arg(args, 4)?;
    let base = Value::String(text_arg(args, 5)?.to_owned());

    let state = read_state(root)?;
    let item = item_of(&state, item)?;
    if item.is_null() {
        return Ok(Output::stdout("status: skip\n"));
    }

    let recorded = py_get(item, "reviewed_implementation_head")?.unwrap_or(&Value::Null);
    let interval_verified = recorded.as_str() != Some(head);
    if interval_verified {
        let reachable = if py_truthy(recorded) {
            match implementation_provenance_interval_reachable(git, root, item, &base, head) {
                Ok(value) => value,
                Err(error) if error.is_parity_domain_refusal() => return Err(error),
                Err(_) => false,
            }
        } else {
            false
        };
        if !reachable {
            let reason = if py_truthy(recorded) {
                match verify_implementation_provenance_interval(git, root, item, &base, head) {
                    Err(error) if error.is_parity_domain_refusal() => return Err(error),
                    Err(error) => Some(error.message()),
                    Ok(_) => None,
                }
            } else {
                None
            };
            let suffix = reason
                .filter(|s| !s.is_empty())
                .map_or_else(String::new, |s| format!(": {s}"));
            return Ok(mismatch(format!(
                "reviewed_implementation_head {} does not match this generation's head {} (GPT-R42-001), and no valid provenance interval reaches it either{suffix}",
                py_repr_value(recorded),
                py_repr_str(head)
            )));
        }
    }

    let live = py_get(item, "implementation_revision")?.unwrap_or(&Value::Null);
    if !previous.is_empty() && !revision.is_empty() {
        let revision = py_int_from_str(revision)?;
        let prior = revision.to_value();
        if previous == head {
            if !py_eq(live, &prior) {
                return Ok(mismatch(format!(
                    "regenerating for the same head {} the previous bundle already named must leave implementation_revision unchanged ({}), got {} (GPT-R43-001)",
                    py_repr_str(head), py_str_value(&prior), py_str_value(live)
                )));
            }
        } else if py_eq(live, &prior) {
            if !interval_verified {
                return Ok(mismatch(format!(
                    "new generation head {} (previous bundle was {}) left implementation_revision at {}, but no provenance interval was verified for this head -- a same-content republication or provenance recovery must first record its own Workflow-Bundle-Generation-Record commit (GPT-R43-001)",
                    py_repr_str(head), py_repr_str(previous), py_str_value(&prior)
                )));
            }
        } else {
            let next = revision.plus_one().to_value();
            if !py_eq(live, &next) {
                return Ok(mismatch(format!(
                    "new generation head {} (previous bundle was {}) requires implementation_revision to stay at {} (a same-content republication or provenance recovery) or advance by exactly one to {} (a fresh round), got {} (GPT-R43-001)",
                    py_repr_str(head), py_repr_str(previous), py_str_value(&prior), py_str_value(&next), py_str_value(live)
                )));
            }
        }
    }
    Ok(Output::stdout("status: ok\n"))
}

fn plan_seed_inputs(args: &[OsString]) -> Result<Output> {
    let root = path_arg(args, 0)?;
    let item = text_arg(args, 1)?;
    let bundle = py_join(root, path_arg(args, 2)?);
    seed_plan_review_inputs(root, item, &bundle)?;
    Ok(Output::default())
}

fn sorted_paths(protected: &OrderedSet) -> Result<Vec<String>> {
    let mut paths = protected.str_members();
    if paths.len() != protected.len() {
        // Sorting a malformed classification with non-string entries raises
        // before any path can be read or written.
        py_sorted(&protected.order())?;
    }
    paths.sort_unstable();
    Ok(paths)
}

fn plan_refresh_pin(git: &dyn GitRunner, args: &[OsString]) -> Result<Output> {
    let root = path_arg(args, 0)?;
    let item = text_arg(args, 1)?;
    let bundle = path_arg(args, 2)?;
    let metadata = resolve_plan_stage_metadata(git, root, item, None)?;
    let pin = py_join(root, path_arg(args, 3)?);
    let protected = sorted_paths(&metadata.protected_paths)?;
    refresh_files_copy_from_pin(
        &pin,
        bundle,
        &PlanStageFields {
            plan_path: &metadata.plan_path,
            plan_revision: &metadata.plan_revision,
            protected_paths: &protected,
        },
    )?;
    Ok(Output::default())
}

fn plan_amendment_diff(git: &dyn GitRunner, args: &[OsString]) -> Result<Output> {
    let root = path_arg(args, 0)?;
    let item_id = text_arg(args, 1)?;
    let path = path_arg(args, 2)?;
    let manifest = path_arg(args, 3)?;

    let state = match read_state(root) {
        Ok(value) => value,
        Err(error)
            if !error.is_parity_domain_refusal()
                && ["OSError", "ValueError"]
                    .iter()
                    .any(|c| is_a(error.class_name(), c)) =>
        {
            Value::Object(Map::new())
        }
        Err(error) => return Err(error),
    };
    let item = item_of(&state, item_id)?;
    let empty = Value::Object(Map::new());
    let item = if py_truthy(item) { item } else { &empty };
    let history = py_get(item, "amendment_history")?.unwrap_or(&Value::Null);
    if !py_truthy(history) {
        unlink_missing_ok(path)?;
        return Ok(Output::default());
    }
    let latest = py_getitem(history, &Value::from(-1))?;
    if py_get(&latest, "resolved_at_plan_revision")?.is_some_and(|value| !value.is_null()) {
        unlink_missing_ok(path)?;
        return Ok(Output::default());
    }

    let metadata = resolve_plan_stage_metadata(git, root, item_id, None)?;
    let base = py_subscript(item, "amendment_base_commit")?;
    let artifacts = artifacts_path_for_work_item(item_id)?;
    let base_arg = if base.is_null() {
        None
    } else {
        Some(base.as_str().ok_or_else(|| {
            Error::builtin(
                "TypeError",
                format!(
                    "expected str, bytes or os.PathLike object, not {}",
                    crate::pyfmt::py_type_name(base)
                ),
            )
        })?)
    };
    let mut protected = metadata.protected_paths;
    match load_plan_stage_classification(git, root, &artifacts, base_arg) {
        Ok(classification) => protected = classification.protected.union(&protected),
        Err(error)
            if is_a(
                error.class_name(),
                "MissingWorkItemArtifactsDeclarationError",
            ) => {}
        Err(error) => return Err(error),
    }
    let base_text = base.as_str().ok_or_else(|| {
        Error::builtin(
            "TypeError",
            format!(
                "expected str, bytes or os.PathLike object, not {}",
                crate::pyfmt::py_type_name(base)
            ),
        )
    })?;
    let protected = protected.union(&frozenset_of(&Value::Array(vec![Value::String(
        artifacts,
    )]))?);
    let paths = sorted_paths(&protected)?;
    let mut command = vec![
        "git",
        "--literal-pathspecs",
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--no-renames",
        "--binary",
        "-U3",
        base_text,
        "--",
    ];
    command.extend(paths.iter().map(String::as_str));
    let diff = git::run_bytes(git, &command, root, GitEnv::NoDiffOpts, None)?;
    let identifiers = read_manifest_identifiers(manifest)?;
    let (_, review_id) = identifiers
        .iter()
        .find(|(key, _)| key == "review_content_id")
        .ok_or_else(|| Error::builtin("KeyError", "'review_content_id'"))?;
    let amendment_id = py_get(&latest, "amendment_id")?.unwrap_or(&Value::Null);
    let mut contents = format!(
        "# AMENDMENT_DIFF.patch -- reviewer convenience only: outside bundle_id and\n\
         # review_content_id. Plan-stage protected design set, amendment base ->\n\
         # working tree.\n\
         # work_item_id: {item_id}\n\
         # amendment_id: {}\n\
         # amendment_base_commit: {base_text}\n\
         # plan_revision: {}\n\
         # review_content_id: {review_id}\n\n",
        py_str_value(amendment_id),
        py_str_value(&metadata.plan_revision)
    )
    .into_bytes();
    contents.extend(diff);
    write_bytes(path, &contents)?;
    Ok(Output::default())
}

fn changes(
    git: &dyn GitRunner,
    root: &Path,
    item: &str,
    stage: &str,
    path: &Path,
    dirs: ChangesDirs<'_>,
) -> Result<Output> {
    let mut stderr = Vec::new();
    let result = write_changes_since_review(
        git,
        root,
        item,
        &Value::from(stage),
        path,
        dirs,
        &mut stderr,
    );
    match result {
        Ok(_) => Ok(Output::stderr(stderr, 0)),
        Err(error) => {
            let failure = Output::exception(error);
            stderr.extend(failure.stderr);
            Ok(Output::stderr(stderr, failure.status))
        }
    }
}

fn plan_changes(git: &dyn GitRunner, args: &[OsString]) -> Result<Output> {
    changes(
        git,
        path_arg(args, 0)?,
        text_arg(args, 1)?,
        "plan",
        path_arg(args, 2)?,
        ChangesDirs {
            outgoing_bundle_dir: Some(path_arg(args, 3)?),
            outgoing_pin_dir: Some(path_arg(args, 4)?),
            staging_pin_dir: Some(path_arg(args, 5)?),
        },
    )
}

fn manifest_text(path: &Path) -> Result<String> {
    if py_is_file(path) {
        Ok(read_text_replace(path).map_err(|error| error.exception(path))?)
    } else {
        Ok(String::new())
    }
}

fn implementation_revision(text: &str) -> Option<&str> {
    text.split('\n').find_map(|line| {
        let digits = line.strip_prefix("implementation_revision: ")?;
        (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
    })
}

fn implementation_changes(git: &dyn GitRunner, args: &[OsString]) -> Result<Output> {
    let root = path_arg(args, 0)?;
    let item = text_arg(args, 1)?;
    let path = path_arg(args, 2)?;
    let outgoing = path_arg(args, 3)?;
    let new_manifest = path_arg(args, 4)?;
    let old_text = manifest_text(&py_join(outgoing, Path::new("MANIFEST.md")))?;
    let new_text = manifest_text(new_manifest)?;
    if old_text
        .split('\n')
        .any(|line| line == "stage: implementation")
    {
        let revision = implementation_revision(&old_text);
        if revision.is_some() && revision == implementation_revision(&new_text) {
            return Ok(Output::default());
        }
    }
    changes(
        git,
        root,
        item,
        "implementation",
        path,
        ChangesDirs {
            outgoing_bundle_dir: Some(outgoing),
            outgoing_pin_dir: None,
            staging_pin_dir: None,
        },
    )
}

fn token() -> Result<Output> {
    let mut bytes = [0; 16];
    if let Some(value) = cfg!(debug_assertions)
        .then(|| std::env::var("PARITY_G1_TOKEN_BYTES").ok())
        .flatten()
    {
        let seed = value.as_bytes();
        if seed.len() != bytes.len() {
            return Err(Error::builtin(
                "ValueError",
                "expected 16 parity seed bytes",
            ));
        }
        bytes.copy_from_slice(seed);
    } else {
        crate::entropy::random_bytes(&mut bytes).map_err(|error| oserror(&error, None, None))?;
    }
    let mut hex = String::with_capacity(33);
    for byte in bytes {
        write!(hex, "{byte:02x}").expect("writing to a String succeeds");
    }
    hex.push('\n');
    Ok(Output::stdout(hex))
}

fn realpath(args: &[OsString]) -> Result<Output> {
    let root = py_realpath(path_arg(args, 0)?)?;
    let joined =
        crate::pyfmt::posixpath::join(root.as_os_str().as_bytes(), &[arg(args, 1)?.as_bytes()]);
    let resolved = py_realpath(Path::new(&OsString::from_vec(joined)))?;
    let (text, status) = match resolved.strip_prefix(root) {
        Ok(relative) if relative.components().any(|part| part.as_os_str() == ".git") => {
            (b"its real path lies inside .git".to_vec(), 1)
        }
        Ok(relative) if !relative.as_os_str().is_empty() => {
            (relative.as_os_str().as_bytes().to_vec(), 0)
        }
        _ => (b"its real path lies outside the repository".to_vec(), 1),
    };
    Ok(Output {
        stdout: text,
        status,
        ..Output::default()
    })
}
