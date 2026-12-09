//! The pure layer of `workflow_fingerprint.py` (port step 2a, D-004): path and
//! declaration classification, the manifest renderers, the bundle-content
//! normalizers and the digest of a bundle's in-memory files. Nothing here reads
//! a file, runs git or reads the clock; the feedback parsers are in
//! [`crate::feedback`]. The io functions (2b) and the git-backed ones (2c) build
//! on these.
//!
//! Every function names the Python function it ports. Exceptions are
//! [`WorkflowError`] values with the Python class name and message text (D-005).

use std::collections::BTreeMap;

use serde_json::Value;

use crate::errors::{Attr, WorkflowError};
use crate::fingerprint_constants as c;
use crate::json::compact_sorted_ascii_bytes;
use crate::pyfmt::digest::sha256_hex;
use crate::pyfmt::ops::{py_sort_by_key, PyDict};
use crate::pyfmt::{
    is_space, posix_join, py_eq, py_int, py_repr_value, py_str_value, py_type_name,
};
use crate::pyfmt::{py_repr_list, py_repr_str};

pub type Fallible<T> = Result<T, WorkflowError>;

/// An ordered `Mapping[str, str]` (a path or prefix with its justification).
pub type Pairs = [(String, String)];

fn err(class: &str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::new(class, message)
}

/// `^...$` of `re.match` allows one trailing newline: `s` without it.
fn dollar_end(s: &str) -> &str {
    s.strip_suffix('\n').unwrap_or(s)
}

/// `unclassified_path_message(path, work_item_id, stage, interval, declaration)`.
pub fn unclassified_path_message(
    path: &str,
    work_item_id: Option<&str>,
    stage: &str,
    interval: bool,
    declaration: Option<&str>,
) -> String {
    let known = work_item_id.is_some();
    let item = work_item_id.unwrap_or("<work_item_id>");
    let declaration = match declaration {
        Some(d) if known => d.to_string(),
        _ => c::ARTIFACTS_PATH_TEMPLATE.replace("{work_item_id}", item),
    };
    let head = if known {
        format!(
            "{path} is not classified by the {stage} stage of the artifact declaration of \
             work item {item}, {declaration}. "
        )
    } else {
        format!(
            "{path} is not classified by the {stage} stage of the artifact declaration of the \
             work item being worked, {declaration} (the work item is not known where this path \
             was classified, so <work_item_id> stands for its id). "
        )
    };
    let see = c::_UNCLASSIFIED_PROTOCOL_SEE;
    if interval {
        return format!(
            "{head}A provenance interval may contain only excluded paths: exclude it in \
             implementation_stage only if it is repository territory (a change to the declaration \
             stales the technical approval, never widen an exclusion to avoid a re-review); for a \
             deliverable the content needs a new implementation round, not a declaration entry. \
             {see}"
        );
    }
    if stage == "implementation" {
        return format!(
            "{head}Add the path to implementation_stage of that file, as a path or a directory \
             prefix: protected for a deliverable, excluded for repository territory. The edit \
             needs no plan amendment (the plan-stage id does not change); before the technical \
             approval re-run the command that refused, after it the edit goes through \
             mark_technical_approval_stale and a post-fix round. {see}"
        );
    }
    let arg = if known {
        format!(" {item}")
    } else {
        String::new()
    };
    format!(
        "{}\nAdd the path to plan_stage of that file as excluded, an exact path in excluded_paths \
         or a directory prefix in excluded_prefixes (it is protected only if it is one of the \
         plan's own documents; a deliverable is excluded here and protected at the \
         implementation stage).\n\
         At PLANNING, REVISING_PLAN, AMENDING_PLAN, AWAITING_LOCAL_PLAN_REVIEW, \
         AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW or AWAITING_PLAN_APPROVAL, whether or not an \
         amendment is open: edit the file and run /milestone-plan{arg} again.\n\
         At IMPLEMENTING or SELF_REVIEWING_IMPLEMENTATION the plan is approved and the edit \
         needs a new plan revision: the user runs /request-plan-amendment{arg}, then \
         /milestone-plan{arg}, plan review and the plan approval (/approve-review plan, or \
         /satisfy-gate when the plan gate is automatic); at any other phase of a two-stage item \
         neither command is admitted, so tell the user.\n{see}",
        head.trim_end_matches(is_space),
    )
}

/// The `UnclassifiedPathError` a path-classifying call raises for the plan or
/// implementation `stage` (the message `unclassified_path_message` builds).
fn unclassified(path: &str, stage: &str) -> WorkflowError {
    WorkflowError::unclassified_path(
        unclassified_path_message(path, None, stage, false, None),
        Some(path.to_string()),
        Some(stage.to_string()),
    )
}

/// `with naming_work_item(work_item_id, declaration): raise exc`: the error that comes out.
/// An `UnclassifiedPathError` that carries a path is re-raised with the known-item text;
/// every other error passes through unchanged.
pub fn naming_work_item(
    exc: WorkflowError,
    work_item_id: &str,
    declaration: Option<&str>,
) -> WorkflowError {
    if exc.class() != "UnclassifiedPathError" {
        return exc;
    }
    let text = |name: &str| match exc.attr(name) {
        Some(Attr::OptStr(Some(s))) => Some(s.clone()),
        _ => None,
    };
    let (Some(path), stage) = (text("path"), text("stage")) else {
        return exc;
    };
    let shown = stage.clone().filter(|s| !s.is_empty());
    let message = unclassified_path_message(
        &path,
        Some(work_item_id),
        shown.as_deref().unwrap_or("plan"),
        false,
        declaration,
    );
    WorkflowError::unclassified_path(message, Some(path), stage)
}

/// `validate_work_item_id`: the slug grammar `^[a-z0-9][a-z0-9_-]{0,63}$` (with `re`'s
/// `$`, one trailing newline is accepted). The error text is `str(work_item_id)`.
pub fn validate_work_item_id(value: &Value) -> Fallible<()> {
    let ok = value.as_str().is_some_and(|s| {
        let s = dollar_end(s).as_bytes();
        (1..=64).contains(&s.len())
            && (s[0].is_ascii_lowercase() || s[0].is_ascii_digit())
            && s[1..]
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
    });
    if ok {
        Ok(())
    } else {
        Err(err("InvalidWorkItemIdError", py_str_value(value)).with_args_repr(py_repr_value(value)))
    }
}

/// `validate_work_item_type`: `process` or `product`.
pub fn validate_work_item_type(value: &Value) -> Fallible<()> {
    match value.as_str() {
        Some(s) if c::WORK_ITEM_TYPES.contains(&s) => Ok(()),
        _ => Err(err("InvalidWorkItemTypeError", py_str_value(value))
            .with_args_repr(py_repr_value(value))),
    }
}

fn valid_id(id: &str) -> Fallible<()> {
    validate_work_item_id(&Value::String(id.to_string()))
}

/// `_owner_executable(st_mode)`.
pub fn owner_executable(st_mode: i64) -> bool {
    st_mode & 0o100 != 0
}

/// `_canonical_json(obj)`: `json.dumps(obj, sort_keys=True, separators=(",", ":"))`, UTF-8.
pub fn canonical_json(value: &Value) -> Result<Vec<u8>, crate::json::JsonError> {
    compact_sorted_ascii_bytes(value)
}

/// `artifacts_path_for_work_item(work_item_id)`, as `str(Path)`.
pub fn artifacts_path_for_work_item(work_item_id: &str) -> Fallible<String> {
    valid_id(work_item_id)?;
    Ok(posix_join(
        &c::ARTIFACTS_PATH_TEMPLATE.replace("{work_item_id}", work_item_id),
        &[],
    ))
}

/// `resolve_plan_review_inputs_dir(repo_root, work_item_id)`: `.ai-review/<id>/plan-inputs`.
pub fn resolve_plan_review_inputs_dir(work_item_id: &str) -> Fallible<String> {
    valid_id(work_item_id)?;
    Ok(posix_join(".ai-review", &[work_item_id, "plan-inputs"]))
}

/// `_pin_dir_for_work_item(repo_root, work_item_id)`.
pub fn pin_dir_for_work_item(repo_root: &str, work_item_id: &str) -> String {
    posix_join(repo_root, &[".ai-review", work_item_id, ".pin"])
}

fn is_staging_token(t: &str) -> bool {
    t.len() == 32
        && t.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The first two lines of `plan_stage_staging_paths`: the work item id, then `token` (any value:
/// a string of 32 lowercase hex digits, `$` allowing one trailing newline); the token as a string.
pub fn validate_staging_token<'a>(work_item_id: &str, token: &'a Value) -> Fallible<&'a str> {
    valid_id(work_item_id)?;
    match token.as_str() {
        Some(t) if is_staging_token(dollar_end(t)) => Ok(t),
        _ => Err(err(
            "InvalidStagingTokenError",
            format!("invalid plan-stage staging token {}", py_repr_value(token)),
        )),
    }
}

/// `plan_stage_staging_paths(repo_root, work_item_id, token)`: the six paths of one staged
/// plan-stage generation (`repo_root` joined as a `Path`), keyed by name.
pub fn plan_stage_staging_paths(
    repo_root: &str,
    work_item_id: &str,
    token: &Value,
) -> Fallible<BTreeMap<&'static str, String>> {
    let token = validate_staging_token(work_item_id, token)?;
    let item_root = posix_join(repo_root, &[".ai-review", work_item_id]);
    let staging_root = posix_join(&item_root, &[&format!("current.staging-{token}")]);
    let at = |base: &str, leaf: &str| posix_join(base, &[leaf]);
    Ok(BTreeMap::from([
        ("bundle_dir", at(&staging_root, "current")),
        ("archive", at(&staging_root, "review-bundle.tar.gz")),
        ("amendment_diff", at(&staging_root, "AMENDMENT_DIFF.patch")),
        (
            "changes_since_review",
            at(&staging_root, "CHANGES_SINCE_REVIEW.md"),
        ),
        ("pin_dir", at(&item_root, &format!(".pin.staging-{token}"))),
        ("root", staging_root),
    ]))
}

/// `_stage_baseline_root(repo_root, work_item_id)`.
pub fn stage_baseline_root(repo_root: &str, work_item_id: &str) -> String {
    posix_join(
        repo_root,
        &[".ai-review", work_item_id, c::STAGE_BASELINE_DIR],
    )
}

/// `_stage_baseline_role_dir(repo_root, work_item_id, role)`; `ValueError` for an unknown role.
pub fn stage_baseline_role_dir(
    repo_root: &str,
    work_item_id: &str,
    role: &str,
) -> Fallible<String> {
    if !matches!(
        role,
        "MANUAL_EXTERNAL_PLAN_REVIEW" | "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"
    ) {
        return Err(WorkflowError::builtin(
            "ValueError",
            format!("unknown stage baseline role {}", py_repr_str(role)),
        ));
    }
    Ok(posix_join(
        &stage_baseline_root(repo_root, work_item_id),
        &[role],
    ))
}

fn builtin(class: &'static str, message: String) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

/// `value.get(...)` on a value that must be a dict: `AttributeError` otherwise.
fn dict_get<'a>(value: &'a Value, key: &str) -> Fallible<Option<&'a Value>> {
    match value {
        Value::Object(o) => Ok(o.get(key)),
        other => Err(builtin(
            "AttributeError",
            format!("'{}' object has no attribute 'get'", py_type_name(other)),
        )),
    }
}

/// `value["key"]`: `KeyError` for a dict without it, `TypeError` for anything else.
fn subscript<'a>(value: &'a Value, key: &str) -> Fallible<&'a Value> {
    match value {
        Value::Object(o) => o
            .get(key)
            .ok_or_else(|| builtin("KeyError", py_repr_str(key))),
        Value::Array(_) => Err(builtin(
            "TypeError",
            "list indices must be integers or slices, not str".to_string(),
        )),
        Value::String(_) => Err(builtin(
            "TypeError",
            "string indices must be integers, not 'str'".to_string(),
        )),
        other => Err(builtin(
            "TypeError",
            format!("'{}' object is not subscriptable", py_type_name(other)),
        )),
    }
}

/// Using a list or dict as a set element or dict key.
fn unhashable(value: &Value, what: &str) -> Option<WorkflowError> {
    matches!(value, Value::Array(_) | Value::Object(_)).then(|| {
        let t = py_type_name(value);
        let detail = if what == "set element" {
            format!("cannot use '{t}' as a set element (unhashable type: '{t}')")
        } else {
            format!("cannot use '{t}' as a dict key (unhashable type: '{t}')")
        };
        builtin("TypeError", detail)
    })
}

/// `a <= b` of two Python ints.
fn py_int_le(a: &(bool, String), b: &(bool, String)) -> bool {
    use std::cmp::Ordering::*;
    let magnitude = |x: &str, y: &str| x.len().cmp(&y.len()).then_with(|| x.cmp(y));
    let order = match (a.0, b.0) {
        (true, false) => Less,
        (false, true) => Greater,
        (false, false) => magnitude(&a.1, &b.1),
        (true, true) => magnitude(&b.1, &a.1),
    };
    order != Greater
}

/// `_stage_baseline_known_to_state(work_item, stage, record)`, with Python's exceptions for
/// values of the wrong JSON type (`AttributeError`, `TypeError`, `KeyError`) in the order
/// Python evaluates them.
pub fn stage_baseline_known_to_state(
    work_item: &Value,
    stage: &str,
    record: &Value,
) -> Fallible<bool> {
    let review_content_id = subscript(record, "review_content_id")?;
    if stage == "plan" {
        let mut consumed: Vec<String> = Vec::new();
        match dict_get(work_item, "consumed_plan_review_content_ids")? {
            Some(Value::Array(a)) => {
                consumed.extend(a.iter().filter_map(|v| v.as_str().map(String::from)))
            }
            Some(Value::String(s)) => consumed.extend(s.chars().map(String::from)),
            Some(Value::Object(o)) => consumed.extend(o.keys().cloned()),
            Some(Value::Bool(true)) => {
                return Err(builtin("TypeError", "'bool' object is not iterable".into()))
            }
            Some(n @ Value::Number(_)) if py_int(n).is_some_and(|(_, d)| d != "0") => {
                return Err(builtin("TypeError", "'int' object is not iterable".into()))
            }
            _ => {}
        }
        if let Some(id) = dict_get(work_item, "plan_review_binding")?
            .and_then(|b| b.get("consumed"))
            .and_then(|slot| slot.get("review_content_id"))
            .and_then(Value::as_str)
        {
            consumed.push(id.to_string());
        }
        if let Some(id) = dict_get(work_item, "plan_approval")?
            .and_then(|a| a.get("approved_review_content_id"))
            .and_then(Value::as_str)
        {
            consumed.push(id.to_string());
        }
        if let Some(e) = unhashable(review_content_id, "set element") {
            return Err(e);
        }
        if review_content_id
            .as_str()
            .is_some_and(|id| consumed.iter().any(|c| c == id))
        {
            return Ok(true);
        }
    } else if let Some(current @ Value::Number(_)) = dict_get(work_item, "implementation_revision")?
    {
        let current = py_int(current).expect("a number is an int");
        if let Some(revision) = py_int(subscript(record, "revision")?) {
            if py_int_le(&revision, &current) && subscript(record, "verdict")? == "REVISE" {
                return Ok(true);
            }
        }
    }
    let ledger_key = if stage == "plan" {
        "plan_review_stages"
    } else {
        "implementation_review_stages"
    };
    let ledger = dict_get(work_item, ledger_key)?;
    let entry = match ledger {
        Some(l @ Value::Object(_)) => {
            let role = subscript(record, "role")?;
            if let Some(e) = unhashable(role, "dict key") {
                return Err(e);
            }
            role.as_str().and_then(|r| l.get(r))
        }
        _ => None,
    };
    if subscript(record, "verdict")? != "APPROVE" {
        return Ok(false);
    }
    match entry {
        Some(e @ Value::Object(_)) => {
            let want = subscript(record, "bundle_id")?;
            Ok(match e.get("bundle_id") {
                Some(have) => py_eq(have, want),
                None => want.is_null(),
            })
        }
        _ => Ok(false),
    }
}

/// `_validate_repo_relative_path_grammar(field_name, value)`.
pub fn validate_repo_relative_path_grammar(field_name: &str, value: &str) -> Fallible<()> {
    let bad = |what: &str| {
        err(
            "InvalidPlanStageMetadataPathError",
            format!("{field_name} {} {what}", py_repr_str(value)),
        )
    };
    if value.starts_with('/') {
        return Err(bad("is not repo-relative"));
    }
    if value.contains('\\') {
        return Err(bad("must use POSIX separators"));
    }
    if value.split('/').any(|p| matches!(p, "." | ".." | "")) {
        return Err(bad("must contain no '.'/'..' path component"));
    }
    Ok(())
}

/// `_validate_exclusion_prefixes(prefixes)`: every key ends in `/`.
pub fn validate_exclusion_prefixes<'a>(
    prefixes: impl IntoIterator<Item = &'a str>,
) -> Fallible<()> {
    for prefix in prefixes {
        if !prefix.ends_with('/') {
            return Err(err("MalformedExclusionConstantError", prefix));
        }
    }
    Ok(())
}

fn in_keys(path: &str, keys: &[&str]) -> bool {
    keys.contains(&path)
}

fn under_any(path: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| path.starts_with(p))
}

/// `classify_path(path, protected, excluded_paths, excluded_prefixes)` (plan stage):
/// `"protected"` or `"excluded"`, else `UnclassifiedPathError`. The mappings are
/// given by their keys.
pub fn classify_path(
    path: &str,
    protected: &[&str],
    excluded_paths: &[&str],
    excluded_prefixes: &[&str],
) -> Fallible<&'static str> {
    if in_keys(path, protected) {
        Ok("protected")
    } else if in_keys(path, excluded_paths)
        || under_any(path, excluded_prefixes)
        || c::TOOLING_AMBIENT_EXCLUDED_PATHS.contains(&path)
    {
        Ok("excluded")
    } else {
        Err(unclassified(path, "plan"))
    }
}

/// `classify_path_implementation_stage(...)`.
pub fn classify_path_implementation_stage(
    path: &str,
    protected_paths: &[&str],
    protected_prefixes: &[&str],
    excluded_paths: &[&str],
    excluded_prefixes: &[&str],
) -> Fallible<&'static str> {
    if in_keys(path, protected_paths) || under_any(path, protected_prefixes) {
        Ok("protected")
    } else if in_keys(path, excluded_paths)
        || under_any(path, excluded_prefixes)
        || c::TOOLING_AMBIENT_EXCLUDED_PATHS.contains(&path)
    {
        Ok("excluded")
    } else {
        Err(unclassified(path, "implementation"))
    }
}

/// The optional header fields `render_manifest_md*` write when supplied.
#[derive(Debug, Default, Clone)]
pub struct ManifestFields {
    pub bundle_id: Option<String>,
    pub work_item_id: Option<String>,
    pub work_item_type: Option<String>,
    /// `str(plan_revision)`.
    pub plan_revision: Option<String>,
    pub base_commit: Option<String>,
    pub reviewed_implementation_head: Option<String>,
    /// `str(implementation_revision)`.
    pub implementation_revision: Option<String>,
    pub worktree_root: Option<String>,
    pub generation_head: Option<String>,
}

fn push_field(lines: &mut Vec<String>, name: &str, value: &Option<String>) {
    if let Some(v) = value {
        lines.push(format!("{name}: {v}"));
    }
}

fn sorted_pairs(pairs: &Pairs) -> Vec<&(String, String)> {
    let mut v: Vec<_> = pairs.iter().collect();
    v.sort();
    v
}

fn push_pair_section(lines: &mut Vec<String>, pairs: &Pairs, none_marker: bool) {
    if pairs.is_empty() && none_marker {
        lines.push("(none)".to_string());
    }
    for (path, reason) in sorted_pairs(pairs) {
        lines.push(format!("- `{path}` \u{2014} {reason}"));
    }
}

/// `render_manifest_md(...)` (plan stage).
pub fn render_manifest_md(
    review_content_id: &str,
    protected: &[String],
    excluded_paths: &Pairs,
    excluded_prefixes: &Pairs,
    f: &ManifestFields,
) -> String {
    let mut lines: Vec<String> = ["# Bundle Manifest", "", "stage: plan"]
        .map(String::from)
        .to_vec();
    push_field(&mut lines, "bundle_id", &f.bundle_id);
    lines.push(format!("review_content_id: {review_content_id}"));
    push_field(&mut lines, "work_item_id", &f.work_item_id);
    push_field(&mut lines, "work_item_type", &f.work_item_type);
    push_field(&mut lines, "plan_revision", &f.plan_revision);
    push_field(&mut lines, "base_commit", &f.base_commit);
    push_field(&mut lines, "worktree_root", &f.worktree_root);
    push_field(&mut lines, "generation_head", &f.generation_head);
    lines.push(String::new());
    lines.push("## Protected paths".to_string());
    let mut protected: Vec<&String> = protected.iter().collect();
    protected.sort();
    lines.extend(protected.into_iter().map(|p| format!("- {p}")));
    lines.push(String::new());
    lines.push("## Excluded paths (exact match)".to_string());
    push_pair_section(&mut lines, excluded_paths, false);
    lines.push(String::new());
    lines.push("## Excluded prefixes (directories)".to_string());
    push_pair_section(&mut lines, excluded_prefixes, true);
    lines.join("\n") + "\n"
}

/// One section of `render_manifest_md_implementation_stage`: `(none)` for an empty mapping, else
/// `sorted(mapping.items())` as `- \`{path}\` -- {reason}` (an f-string: `str()` of the key and the
/// value). The keys are unique (`1` and `True` are one), so the sort compares keys only, and a
/// mixed-type pair raises the `TypeError` of `<`; a key or value that is not a `str` is printed as
/// Python prints it.
fn push_dict_section(lines: &mut Vec<String>, mapping: &PyDict) -> Fallible<()> {
    if mapping.is_empty() {
        lines.push("(none)".to_string());
        return Ok(());
    }
    let keyed = mapping
        .items()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (path, reason) in py_sort_by_key(keyed)? {
        lines.push(format!(
            "- `{}` \u{2014} {}",
            py_str_value(&path),
            py_str_value(&reason)
        ));
    }
    Ok(())
}

/// `render_manifest_md_implementation_stage(...)`: the four mappings are what
/// `load_implementation_stage_classification` returns, so a path or justification need not be a
/// `str` (a hand-edited declaration can type a key `1` or a value `null`).
pub fn render_manifest_md_implementation_stage(
    review_content_id: &str,
    protected_paths: &PyDict,
    protected_prefixes: &PyDict,
    excluded_paths: &PyDict,
    excluded_prefixes: &PyDict,
    f: &ManifestFields,
) -> Fallible<String> {
    let mut lines: Vec<String> = ["# Bundle Manifest", "", "stage: implementation"]
        .map(String::from)
        .to_vec();
    push_field(&mut lines, "bundle_id", &f.bundle_id);
    lines.push(format!("review_content_id: {review_content_id}"));
    push_field(&mut lines, "work_item_id", &f.work_item_id);
    push_field(&mut lines, "work_item_type", &f.work_item_type);
    push_field(&mut lines, "base_commit", &f.base_commit);
    push_field(
        &mut lines,
        "reviewed_implementation_head",
        &f.reviewed_implementation_head,
    );
    push_field(
        &mut lines,
        "implementation_revision",
        &f.implementation_revision,
    );
    push_field(&mut lines, "worktree_root", &f.worktree_root);
    push_field(&mut lines, "generation_head", &f.generation_head);
    for (heading, mapping) in [
        ("## Protected paths", protected_paths),
        ("## Protected prefixes (directories)", protected_prefixes),
        ("## Excluded paths (exact match)", excluded_paths),
        ("## Excluded prefixes (directories)", excluded_prefixes),
    ] {
        lines.push(String::new());
        lines.push(heading.to_string());
        push_dict_section(&mut lines, mapping)?;
    }
    Ok(lines.join("\n") + "\n")
}

/// `_split_lines_preserve_trailing(content)`: split on `\n` only, noting a trailing newline.
pub fn split_lines_preserve_trailing(content: &[u8]) -> (Vec<&[u8]>, bool) {
    if content.is_empty() {
        return (Vec::new(), false);
    }
    let trailing = content.ends_with(b"\n");
    let body = if trailing {
        &content[..content.len() - 1]
    } else {
        content
    };
    (body.split(|b| *b == b'\n').collect(), trailing)
}

/// `_join_lines_preserve_trailing(lines, had_trailing_nl)`.
pub fn join_lines_preserve_trailing(lines: &[&[u8]], had_trailing_nl: bool) -> Vec<u8> {
    let mut out = lines.join(&b'\n');
    if had_trailing_nl {
        out.push(b'\n');
    }
    out
}

/// `BUNDLE_ID_FIELD_RE.match(line)`: `bundle_id: ` and 64 lowercase hex digits, nothing else.
fn is_bundle_id_field(line: &[u8]) -> bool {
    line.strip_prefix(b"bundle_id: ").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .iter()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
    })
}

/// `_normalize_changed_files_header(content)`.
pub fn normalize_changed_files_header(content: &[u8]) -> Fallible<Vec<u8>> {
    let (mut lines, trailing) = split_lines_preserve_trailing(content);
    let header_end = lines
        .iter()
        .position(|l| l.is_empty())
        .unwrap_or(lines.len());
    let matches: Vec<usize> = lines[..header_end]
        .iter()
        .enumerate()
        .filter(|(_, l)| l.starts_with(b"generated:"))
        .map(|(i, _)| i)
        .collect();
    match matches.as_slice() {
        [] => Err(err(
            "MissingGeneratedTimestampError",
            "no 'generated:' line found in CHANGED_FILES.txt header block",
        )),
        [i] => {
            lines[*i] = b"generated: <normalized>";
            Ok(join_lines_preserve_trailing(&lines, trailing))
        }
        many => Err(err(
            "DuplicateGeneratedTimestampError",
            format!(
                "multiple 'generated:' lines found in CHANGED_FILES.txt header: {}",
                py_int_list(many)
            ),
        )),
    }
}

fn py_int_list(items: &[usize]) -> String {
    format!(
        "[{}]",
        items
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// `_strip_manifest_self_reference(content)`.
pub fn strip_manifest_self_reference(content: &[u8]) -> Fallible<Vec<u8>> {
    let (lines, trailing) = split_lines_preserve_trailing(content);
    let count = lines.iter().filter(|l| is_bundle_id_field(l)).count();
    if count > 1 {
        return Err(err(
            "MalformedBundleIdFieldError",
            format!("multiple 'bundle_id: <hex>' lines found ({count})"),
        ));
    }
    if count == 0 {
        return Ok(content.to_vec());
    }
    let kept: Vec<&[u8]> = lines
        .into_iter()
        .filter(|l| !is_bundle_id_field(l))
        .collect();
    Ok(join_lines_preserve_trailing(&kept, trailing))
}

/// `_reject_foreign_bundle_id_field(rel, content)`; the error text is `str((rel, matches))`.
pub fn reject_foreign_bundle_id_field(rel: &str, content: &[u8]) -> Fallible<()> {
    reject_foreign_field_of(&BundleKey::from_text(rel), content)
}

/// [`reject_foreign_bundle_id_field`] for an entry key: `rel` is shown as `repr` shows the
/// surrogate-escaped `str`, a byte that is not UTF-8 as `\udcXX`.
fn reject_foreign_field_of(rel: &BundleKey, content: &[u8]) -> Fallible<()> {
    let (lines, _) = split_lines_preserve_trailing(content);
    let matches: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| is_bundle_id_field(l))
        .map(|(i, _)| i)
        .collect();
    if matches.is_empty() {
        Ok(())
    } else {
        Err(err(
            "ForeignBundleIdFieldError",
            format!("({}, {})", rel.repr(), py_int_list(&matches)),
        ))
    }
}

/// One regular file of a bundle directory, read.
#[derive(Debug, Clone)]
pub struct BundleFile {
    /// The POSIX path relative to the bundle directory.
    pub rel: String,
    pub executable: bool,
    pub content: Vec<u8>,
}

/// The key of one `compute_bundle_id` entry: the code points of Python's
/// `rel = p.relative_to(bundle_dir).as_posix()`, a `str` that `os.fsdecode` built with
/// `surrogateescape`, so a byte that is not UTF-8 is the lone surrogate U+DC80..U+DCFF, which a
/// Rust `String` cannot hold. Keys order as `sorted()` orders `str` (by code point, a surrogate
/// after U+D7FF and before U+E000 and every character above the BMP), and a name that is not
/// UTF-8 is a different key from one spelled with the six characters `\udcXX`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BundleKey(Vec<u32>);

impl BundleKey {
    /// The key of a relative path given as its OS bytes (`os.fsdecode`).
    pub fn from_os_bytes(bytes: &[u8]) -> Self {
        Self(crate::pyfmt::os::str_units(bytes))
    }

    /// The key of a `str` with no lone surrogate.
    pub fn from_text(text: &str) -> Self {
        Self(text.chars().map(u32::from).collect())
    }

    /// The code points of the `str`.
    pub fn code_points(&self) -> &[u32] {
        &self.0
    }

    /// The `str` itself, or `None` when it holds a lone surrogate (a byte that is not UTF-8).
    pub fn as_text(&self) -> Option<String> {
        self.0.iter().map(|&u| char::from_u32(u)).collect()
    }

    /// `repr(rel)`.
    pub fn repr(&self) -> String {
        crate::pyfmt::py_repr_code_points(&self.0)
    }

    fn is(&self, name: &str) -> bool {
        self.0.iter().copied().eq(name.chars().map(u32::from))
    }
}

/// `compute_bundle_id`'s `entries`: each key's `{"mode", "sha256"}`, in key order.
pub type BundleEntries = BTreeMap<BundleKey, Value>;

/// One file of `compute_bundle_id`'s walk, after it was read: the `{"mode", "sha256"}` entry of
/// `content` (already replaced by the manifest override when the caller uses one for
/// `MANIFEST.md`), with `CHANGED_FILES.txt`'s header normalised, `MANIFEST.md`'s own `bundle_id`
/// line stripped and any other file's `bundle_id` line refused, in the Python order.
pub fn bundle_entry(rel: &BundleKey, executable: bool, mut content: Vec<u8>) -> Fallible<Value> {
    if rel.is("CHANGED_FILES.txt") {
        content = normalize_changed_files_header(&content)?;
    }
    if rel.is(c::MANIFEST_FILENAME) {
        content = strip_manifest_self_reference(&content)?;
    } else {
        reject_foreign_field_of(rel, &content)?;
    }
    Ok(entry_value(executable, &content))
}

fn entry_value(executable: bool, content: &[u8]) -> Value {
    serde_json::json!({
        "mode": if executable { "100755" } else { "100644" },
        "sha256": sha256_hex(content),
    })
}

/// The closing steps of `compute_bundle_id`: a `MANIFEST.md` that exists only as the override is
/// represented from the override alone, a missing required file refuses, and the digest is the
/// sha256 of the canonical JSON of `entries`.
pub fn finish_bundle_id(
    mut entries: BundleEntries,
    manifest_content_override: Option<&[u8]>,
) -> Fallible<(String, BundleEntries)> {
    if let Some(over) = manifest_content_override {
        let manifest = BundleKey::from_text(c::MANIFEST_FILENAME);
        if let std::collections::btree_map::Entry::Vacant(slot) = entries.entry(manifest) {
            let stripped = strip_manifest_self_reference(over)?;
            slot.insert(entry_value(false, &stripped));
        }
    }
    let missing: Vec<String> = c::REQUIRED_BUNDLE_FILES
        .iter()
        .filter(|r| !entries.contains_key(&BundleKey::from_text(r)))
        .map(|r| r.to_string())
        .collect();
    if !missing.is_empty() {
        return Err(err(
            "MissingRequiredBundleFileError",
            py_repr_list(&missing),
        ));
    }
    let digest = sha256_hex(&bundle_entries_canonical_json(&entries));
    Ok((digest, entries))
}

/// `_canonical_json(entries)`: `json.dumps(entries, sort_keys=True, separators=(",", ":"))`,
/// whose keys are `str` with lone surrogates possible. The ASCII encoder writes a surrogate as
/// its own `\uXXXX` escape and `sort_keys` orders the keys by code point, the order of
/// [`BundleKey`].
pub fn bundle_entries_canonical_json(entries: &BundleEntries) -> Vec<u8> {
    let mut out = String::from("{");
    for (i, (key, entry)) in entries.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&crate::json::ascii_string_of_code_points(key.code_points()));
        out.push(':');
        let value = canonical_json(entry).expect("a bundle entry holds only strings");
        out.push_str(std::str::from_utf8(&value).expect("ensure_ascii output is ASCII"));
    }
    out.push('}');
    out.into_bytes()
}

/// The in-memory core of `compute_bundle_id(bundle_dir, manifest_content_override=...)`: the
/// digest and the `{rel: {"mode", "sha256"}}` entries of `files` (in the order the caller walked
/// them), without touching a file system. The Python walk is `sorted(p.rglob("*"))`, which orders
/// `Path` objects by path parts: the walker must feed files sorted by parts (`a/b` before `a-b`),
/// not by the joined string; the order decides which error is raised first. The walker with the
/// file system is `fingerprint_manifest::compute_bundle_id` (step 2b-iii).
pub fn bundle_id_from_files(
    files: &[BundleFile],
    manifest_content_override: Option<&[u8]>,
) -> Fallible<(String, BundleEntries)> {
    let mut entries = BundleEntries::new();
    for file in files {
        let content = match (file.rel.as_str(), manifest_content_override) {
            (c::MANIFEST_FILENAME, Some(over)) => over.to_vec(),
            _ => file.content.clone(),
        };
        let key = BundleKey::from_text(&file.rel);
        let entry = bundle_entry(&key, file.executable, content)?;
        entries.insert(key, entry);
    }
    finish_bundle_id(entries, manifest_content_override)
}

/// One section of `CHANGES_SINCE_REVIEW.md`: a reason (the stage has no basis) or a basis.
#[derive(Debug, Clone)]
pub enum ChangesSection {
    Unavailable(String),
    Basis {
        /// `section["previous_id"]`; empty or `None` renders as `not available`.
        previous_id: Option<String>,
        /// `str(section["previous_revision"])`, `None` renders as `not available`.
        previous_revision: Option<String>,
        extra_lines: Vec<String>,
        findings: String,
        diff: Vec<u8>,
    },
}

/// `_render_section(role, section)`.
pub fn render_section(role: &str, section: &ChangesSection) -> Vec<u8> {
    let na = c::_CHANGES_NOT_AVAILABLE;
    match section {
        ChangesSection::Unavailable(reason) => {
            format!("## {role}\n\nnot available ({reason}): review the whole bundle.\n")
                .into_bytes()
        }
        ChangesSection::Basis {
            previous_id,
            previous_revision,
            extra_lines,
            findings,
            diff,
        } => {
            let mut head = vec![
                format!("## {role}"),
                String::new(),
                format!(
                    "previous_review_content_id: {}",
                    previous_id
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(na)
                ),
                format!(
                    "previous_revision: {}",
                    previous_revision.as_deref().unwrap_or(na)
                ),
            ];
            head.extend(extra_lines.iter().cloned());
            head.extend(
                [
                    "",
                    "### Previous findings",
                    "",
                    findings.as_str(),
                    "",
                    "### Changes",
                    "",
                    "```diff",
                ]
                .map(String::from),
            );
            let mut body = (head.join("\n") + "\n").into_bytes();
            body.extend_from_slice(diff);
            if !diff.is_empty() && !diff.ends_with(b"\n") {
                body.push(b'\n');
            }
            if diff.is_empty() {
                body.extend_from_slice(b"(no change to the protected content)\n");
            }
            body.extend_from_slice(b"```\n");
            body
        }
    }
}

/// `_render_changes_since_review(...)`; `current_revision` is `str(...)` or `None`.
pub fn render_changes_since_review(
    work_item_id: &str,
    stage: &str,
    current_id: &str,
    current_revision: Option<&str>,
    sections: &[(String, ChangesSection)],
) -> Vec<u8> {
    let lines = [
        "# CHANGES_SINCE_REVIEW.md -- reviewer convenience only: outside bundle_id and",
        "# review_content_id. One section per review stage: read the one named for your role.",
        "# Its stage's protected content, previous round -> this round, and that round's",
        "# findings. A round may review only these changes (`Review scope: changes`); any",
        "# APPROVE is a full review of the whole bundle; a role whose section is not",
        "# available reviews the whole bundle.",
    ];
    let mut text: Vec<String> = lines.map(String::from).to_vec();
    text.push(format!("work_item_id: {work_item_id}"));
    text.push(format!("stage: {stage}"));
    text.push(format!("review_content_id: {current_id}"));
    text.push(format!(
        "revision: {}",
        current_revision.unwrap_or(c::_CHANGES_NOT_AVAILABLE)
    ));
    text.push(String::new());
    let mut out = text.join("\n").into_bytes();
    for (index, (role, section)) in sections.iter().enumerate() {
        if index > 0 {
            out.push(b'\n');
        }
        out.extend(render_section(role, section));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Value {
        Value::String(s.to_string())
    }

    #[test]
    fn work_item_id_grammar() {
        for ok in ["a", "workflow-v2_1", "abc\n", &"a".repeat(64)] {
            assert!(validate_work_item_id(&text(ok)).is_ok(), "{ok:?}");
        }
        for bad in ["", "-a", "Abc", "a/b", "abc\n\n", &"a".repeat(65)] {
            let e = validate_work_item_id(&text(bad)).unwrap_err();
            assert_eq!(e.frame_text(), format!("InvalidWorkItemIdError: {bad}"));
        }
        let e = validate_work_item_id(&serde_json::json!(["a", 1])).unwrap_err();
        assert_eq!(e.message(), "['a', 1]");
    }

    #[test]
    fn classification_order_and_fallback() {
        assert_eq!(classify_path("a", &["a"], &["a"], &["a"]), Ok("protected"));
        assert_eq!(classify_path("d/x", &[], &[], &["d/"]), Ok("excluded"));
        assert_eq!(
            classify_path(".workflow-manager/installation.json", &[], &[], &[]),
            Ok("excluded")
        );
        let e = classify_path("q", &[], &[], &[]).unwrap_err();
        assert_eq!(e.class(), "UnclassifiedPathError");
        assert!(e
            .message()
            .starts_with("q is not classified by the plan stage"));
        assert!(matches!(e.attr("path"), Some(Attr::OptStr(Some(p))) if p == "q"));
        let e = classify_path_implementation_stage("q", &[], &[], &[], &[]).unwrap_err();
        assert!(matches!(e.attr("stage"), Some(Attr::OptStr(Some(s))) if s == "implementation"));
    }

    #[test]
    fn naming_work_item_rewrites_only_pathful_unclassified_errors() {
        let raised = unclassified("x.md", "implementation");
        let named = naming_work_item(raised, "wi", None);
        assert!(named
            .message()
            .contains("of work item wi, docs/ai-workflow/registry/wi-artifacts.json."));
        let bare = WorkflowError::unclassified_path("keep", None, None);
        assert_eq!(naming_work_item(bare.clone(), "wi", None), bare);
        let other = err("InvalidWorkItemIdError", "x");
        assert_eq!(naming_work_item(other.clone(), "wi", None), other);
    }

    #[test]
    fn bundle_id_matches_python() {
        // `compute_bundle_id` over MANIFEST.md (`stage: plan` plus a self-reference) and an
        // executable a.txt; the digest was computed by Python.
        let files = [
            BundleFile {
                rel: "MANIFEST.md".into(),
                executable: false,
                content: format!("stage: plan\nbundle_id: {}\n", "a".repeat(64)).into_bytes(),
            },
            BundleFile {
                rel: "a.txt".into(),
                executable: true,
                content: b"x\n".to_vec(),
            },
        ];
        let (digest, entries) = bundle_id_from_files(&files, None).unwrap();
        assert_eq!(
            digest,
            "64e6775e533749338902e8adfbc011a76d35b518e4abf39df455e93de1cf99e6"
        );
        assert_eq!(entries[&BundleKey::from_text("a.txt")]["mode"], "100755");
        let e = bundle_id_from_files(&files[1..], None).unwrap_err();
        assert_eq!(
            e.frame_text(),
            "MissingRequiredBundleFileError: ['MANIFEST.md']"
        );
    }

    #[test]
    fn bundle_id_from_files_keys_astral_names_by_code_point() {
        // Python's `compute_bundle_id` over the same three files.
        let file = |rel: &str, content: &str| BundleFile {
            rel: rel.into(),
            executable: false,
            content: content.as_bytes().to_vec(),
        };
        let files = [
            file("MANIFEST.md", "m\n"),
            file("\u{ffff}", "1\n"),
            file("\u{1f600}", "2\n"),
        ];
        let (digest, entries) = bundle_id_from_files(&files, None).unwrap();
        assert_eq!(
            digest,
            "edce6dc81958466bd47eefd7108614be685112992b1ad82ce81ce3ab85d9f183"
        );
        assert_eq!(
            BundleKey::from_text("a\u{1f600}").code_points(),
            [0x61, 0x1f600]
        );
        let order: Vec<&[u32]> = entries.keys().map(BundleKey::code_points).collect();
        assert_eq!(order[1..], [&[0xffff][..], &[0x1f600][..]]);
    }

    #[test]
    fn staging_paths_join_like_pathlib() {
        let t = Value::String("0".repeat(32));
        let m = plan_stage_staging_paths("/r//x/.", "wi", &t).unwrap();
        assert_eq!(
            m["root"],
            format!("/r/x/.ai-review/wi/current.staging-{}", "0".repeat(32))
        );
        assert_eq!(m.len(), 6);
        let e = plan_stage_staging_paths("/r", "wi", &Value::String("zz".into())).unwrap_err();
        assert_eq!(
            e.frame_text(),
            "InvalidStagingTokenError: invalid plan-stage staging token 'zz'"
        );
    }
}
