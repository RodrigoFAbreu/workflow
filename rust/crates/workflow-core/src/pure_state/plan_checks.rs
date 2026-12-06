//! The early checks of a plan revision of a two-stage work item (`D-Check`, `D-Sweep`,
//! `D-Coverage`, `D-Size`; `workflow_state.py` lines 4755 to 5012 and 16450, slice 5i): the shared
//! work-item gate, the anchor, governing-version and artifact-declaration refusals, the named
//! paths of each checkpoint's Files paragraph and the two advisories.
//!
//! The three `assert_plan_*` functions read the plan document, the registry and the declarations
//! from the working tree (or `pin_dir`), as Python does, and resolve the work item's plan-stage
//! metadata through `resolve_plan_stage_metadata`, so they take the git runner that function
//! takes. `repo_root` and `pin_dir` are paths; `state` is the decoded state or `None`.

use std::path::Path;

use serde_json::{Map, Value};

use super::anchors::{
    assert_post_registry_well_formed, parse_checkpoint_anchor_spans, validate_post_anchor_coverage,
};
use super::marker_sweeps::sweep_governing_version_enumeration;
use super::rescan::{finditer, lit, run, slice};
use super::review_stages::plan_review_binding_record;
use super::validate_leaf::in_frozenset;
use crate::constants::{
    _NAMED_PATH_NON_PATH_CHARS, _PLAN_ANCHOR_ERRORS, DEFAULT_STATE_PATH, PLAN_ANCHOR_NEXT_STEP,
    PLAN_CHECKPOINT_SOFT_LIMIT, PLAN_DECLARATION_NEXT_STEP, PLAN_REVIEW_BINDING_BOUND,
    PLAN_REVIEW_READY_PHASES, PLAN_SWEEP_NEXT_STEP, TWO_STAGE_PLAN_REVIEW_VERSIONS,
};
use crate::errors::WorkflowError;
use crate::fingerprint::{
    artifacts_path_for_work_item, classify_path, classify_path_implementation_stage,
};
use crate::fingerprint_git::{
    load_implementation_stage_classification, resolve_plan_stage_metadata,
};
use crate::git::GitRunner;
use crate::pyfmt::conv::py_getitem;
use crate::pyfmt::ops::{py_get, py_iter, py_key, py_subscript, Hashing, PyKey};
use crate::pyfmt::os::{
    path_text, py_join, py_name, py_normalize, py_parent, read_text, ReadTextFail,
};
use crate::pyfmt::{
    is_decimal, is_space, py_str_value, py_strip, py_truthy, py_type_name, splitlines,
};
use crate::pyjson::loads;
use crate::state_reader::load_json;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn builtin(class: &'static str, message: impl Into<String>) -> Error {
    Error::builtin(class, message)
}

/// `Path.read_text(encoding="utf-8")`, its failures as the exceptions Python raises.
fn read_str(path: &Path) -> R<String> {
    read_text(path).map_err(|f| match f {
        ReadTextFail::Os(f) => Error::Workflow(f.exception(path)),
        ReadTextFail::Decode(e) => builtin("UnicodeDecodeError", e.to_string()),
    })
}

/// `json.loads(path.read_text(encoding="utf-8"))`.
fn read_registry(path: &Path) -> R<Value> {
    loads(&read_str(path)?).map_err(Error::from)
}

/// `f"revision {revision}" if revision is not None else "unknown revision"` for the registry's
/// `plan_revision` (any non-dict registry has none).
fn revision_text(registry: &Value) -> String {
    match registry {
        Value::Object(o) => match o.get("plan_revision") {
            Some(v) if !v.is_null() => format!("revision {}", py_str_value(v)),
            _ => "unknown revision".to_owned(),
        },
        _ => "unknown revision".to_owned(),
    }
}

/// `_plan_early_check_work_item(repo_root, work_item_id, state, *, allow_bound_regeneration)`
/// (line 4755): the work item, or `None` when the early checks do not apply to it.
pub fn plan_early_check_work_item(
    repo_root: &Path,
    work_item_id: &str,
    state: Option<&Value>,
    allow_bound_regeneration: bool,
) -> R<Option<Value>> {
    let loaded;
    let state = match state {
        Some(s) => s,
        None => {
            loaded = load_json(&py_join(repo_root, Path::new(DEFAULT_STATE_PATH)))?
                .filter(py_truthy)
                .unwrap_or_else(|| Value::Object(Map::new()));
            &loaded
        }
    };
    let work_items = match py_get(state, "work_items")? {
        Some(v) if py_truthy(v) => v.clone(),
        _ => Value::Object(Map::new()),
    };
    let work_item = match py_get(&work_items, work_item_id)? {
        None | Some(Value::Null) => {
            return Err(Error::workflow("UnknownWorkItemError", work_item_id))
        }
        Some(w) => w,
    };
    let version = py_get(work_item, "governing_workflow_version")?.unwrap_or(&Value::Null);
    if !in_frozenset(version, TWO_STAGE_PLAN_REVIEW_VERSIONS)? {
        return Ok(None);
    }
    if allow_bound_regeneration {
        let phase = py_get(work_item, "phase")?.unwrap_or(&Value::Null);
        if in_frozenset(phase, PLAN_REVIEW_READY_PHASES)? {
            let record = plan_review_binding_record(work_item, work_item_id)?;
            if !record.is_null()
                && py_subscript(&record, "status")?.as_str() == Some(PLAN_REVIEW_BINDING_BOUND)
            {
                return Ok(None);
            }
        }
    }
    Ok(Some(work_item.clone()))
}

/// What the three assertions share after the gate.
struct Inputs<'a> {
    work_item: Value,
    base: &'a Path,
}

fn gate<'a>(
    repo_root: &'a Path,
    work_item_id: &str,
    state: Option<&Value>,
    pin_dir: Option<&'a Path>,
    allow_bound_regeneration: bool,
) -> R<Option<Inputs<'a>>> {
    Ok(
        plan_early_check_work_item(repo_root, work_item_id, state, allow_bound_regeneration)?.map(
            |work_item| Inputs {
                work_item,
                base: pin_dir.unwrap_or(repo_root),
            },
        ),
    )
}

/// `assert_plan_checkpoint_anchors(repo_root, work_item_id, *, state, pin_dir,
/// allow_bound_regeneration)` (line 4776).
pub fn assert_plan_checkpoint_anchors(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    state: Option<&Value>,
    pin_dir: Option<&Path>,
    allow_bound_regeneration: bool,
) -> R<()> {
    let Some(inputs) = gate(
        repo_root,
        work_item_id,
        state,
        pin_dir,
        allow_bound_regeneration,
    )?
    else {
        return Ok(());
    };
    let metadata = resolve_plan_stage_metadata(git, repo_root, work_item_id, None)?;
    let plan_text = read_str(&py_join(inputs.base, Path::new(&metadata.plan_path)))?;
    let registry = read_registry(&py_join(inputs.base, Path::new(&metadata.registry_path)))?;
    let revision = revision_text(&registry);
    let history = match py_get(&inputs.work_item, "amendment_history")? {
        Some(h) if py_truthy(h) => h.clone(),
        _ => Value::Array(Vec::new()),
    };
    let amendment = if py_truthy(&history) {
        let last = py_getitem(&history, &Value::from(-1))?;
        match py_get(&last, "resolved_at_plan_revision")? {
            None | Some(Value::Null) => " (amendment open)",
            Some(_) => "",
        }
    } else {
        ""
    };
    let checked = assert_post_registry_well_formed(work_item_id, &registry)
        .and_then(|()| validate_post_anchor_coverage(&plan_text, &registry));
    match checked {
        Err(e) if _PLAN_ANCHOR_ERRORS.iter().any(|class| e.is_a(class)) => Err(Error::workflow(
            e.class(),
            format!(
                "{work_item_id} plan {revision}{amendment}: {} -- {PLAN_ANCHOR_NEXT_STEP}",
                e.message()
            ),
        )),
        Err(e) => Err(e.into()),
        Ok(()) => Ok(()),
    }
}

/// `assert_plan_governing_version_sweep(...)` (line 4850).
pub fn assert_plan_governing_version_sweep(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    state: Option<&Value>,
    pin_dir: Option<&Path>,
    allow_bound_regeneration: bool,
) -> R<()> {
    let Some(inputs) = gate(
        repo_root,
        work_item_id,
        state,
        pin_dir,
        allow_bound_regeneration,
    )?
    else {
        return Ok(());
    };
    let metadata = resolve_plan_stage_metadata(git, repo_root, work_item_id, None)?;
    let relative = py_normalize(Path::new(&metadata.plan_path));
    if py_suffix(&py_name(&relative)) != ".md"
        || path_text(&py_parent(&relative)) != "docs/ai-workflow"
    {
        return Ok(());
    }
    let plan_text = read_str(&py_join(inputs.base, &relative))?;
    let mut one = Map::new();
    one.insert(path_text(&relative), Value::String(plan_text));
    let findings = sweep_governing_version_enumeration(&Value::Object(one))?;
    if findings.is_empty() {
        return Ok(());
    }
    let registry = read_registry(&py_join(inputs.base, Path::new(&metadata.registry_path)))?;
    let listed: Vec<String> = findings
        .iter()
        .map(|f| format!("{}:{} ({}): {}", f.path, f.line, f.form, f.snippet))
        .collect();
    Err(Error::workflow(
        "PlanGoverningVersionSweepError",
        format!(
            "{work_item_id} plan {}: {} -- {PLAN_SWEEP_NEXT_STEP}",
            revision_text(&registry),
            listed.join("; ")
        ),
    ))
}

/// `PurePath.suffix` of a final name: in 3.14, `posixpath.splitext(name)[1]`, which skips the
/// name's leading dots (`"..md"` and `"...md"` have no suffix) and keeps a trailing lone dot
/// (`"a."` has the suffix `"."`).
fn py_suffix(name: &str) -> String {
    let cs: Vec<char> = name.chars().collect();
    match cs.iter().rposition(|c| *c == '.') {
        Some(i) if cs[..i].iter().any(|c| *c != '.') => cs[i..].iter().collect(),
        _ => String::new(),
    }
}

/// `_FILES_PARAGRAPH_RE.match(line)`: `^(?:- )?\*\*Files:\*\*`.
fn files_paragraph_start(cs: &[char]) -> bool {
    let from = if lit(cs, 0, "- ").is_some() { 2 } else { 0 };
    lit(cs, from, "**Files:**").is_some()
}

/// `_NAMED_PATH_ANNOTATION_RE` matching at `i` through the end of `cs`:
/// `(?::\d+(?:-\d+)?|#L\d+(?:-L?\d+)?)\Z`.
fn annotation_at(cs: &[char], i: usize) -> bool {
    let digits = |from: usize| {
        let end = run(cs, from, is_decimal);
        (end > from).then_some(end)
    };
    if cs.get(i) == Some(&':') {
        if let Some(e) = digits(i + 1) {
            if e == cs.len() || (cs[e] == '-' && digits(e + 1) == Some(cs.len())) {
                return true;
            }
        }
    }
    if let Some(j) = lit(cs, i, "#L") {
        if let Some(e) = digits(j) {
            if e == cs.len() {
                return true;
            }
            if cs[e] == '-' {
                let k = if cs.get(e + 1) == Some(&'L') {
                    e + 2
                } else {
                    e + 1
                };
                if digits(k) == Some(cs.len()) {
                    return true;
                }
            }
        }
    }
    false
}

/// `_URL_RE.match(text)`: `^[A-Za-z][A-Za-z0-9+.-]*://`.
fn is_url(cs: &[char]) -> bool {
    cs.first().is_some_and(char::is_ascii_alphabetic)
        && lit(
            cs,
            run(cs, 1, |c| c.is_ascii_alphanumeric() || "+.-".contains(c)),
            "://",
        )
        .is_some()
}

/// `_VERSION_STRING_RE.match(text)`: `^(?=.*\d)[0-9.]+\Z`.
fn is_version_string(text: &str) -> bool {
    !text.is_empty()
        && text.chars().all(|c| c.is_ascii_digit() || c == '.')
        && text.chars().any(|c| c.is_ascii_digit())
}

/// `_files_paragraph_path(span)` (line 4895): one backtick span as a repository-relative path.
pub fn files_paragraph_path(span: &str) -> Option<String> {
    let stripped: Vec<char> = py_strip(span).chars().collect();
    let cut = (0..stripped.len())
        .find(|&i| annotation_at(&stripped, i))
        .unwrap_or(stripped.len());
    let cs = &stripped[..cut];
    let text: String = cs.iter().collect();
    if text.is_empty()
        || cs
            .iter()
            .any(|c| is_space(*c) || _NAMED_PATH_NON_PATH_CHARS.contains(&c.to_string().as_str()))
    {
        return None;
    }
    if is_url(cs)
        || text.starts_with(['/', '~'])
        || text.starts_with("..")
        || is_version_string(&text)
    {
        return None;
    }
    let mut path = text.as_str();
    while let Some(rest) = path.strip_prefix("./") {
        path = rest;
    }
    (!path.is_empty()).then(|| path.to_owned())
}

/// `plan_named_paths(plan_text)` (line 4912): `{checkpoint_id: [path, ...]}` in document order.
pub fn plan_named_paths(plan_text: &str) -> Result<Vec<(String, Vec<String>)>, WorkflowError> {
    let cs: Vec<char> = plan_text.chars().collect();
    let spans = parse_checkpoint_anchor_spans(plan_text, false)?;
    let mut named: Vec<(String, Vec<String>)> = Vec::new();
    for (checkpoint_id, ranges) in &spans.0 {
        let mut paths: Vec<String> = Vec::new();
        for &(start, end) in ranges {
            let mut in_paragraph = false;
            for line in splitlines(&slice(&cs, start, end), false) {
                if py_strip(line).is_empty() {
                    in_paragraph = false;
                    continue;
                }
                let line_cs: Vec<char> = line.chars().collect();
                if files_paragraph_start(&line_cs) {
                    in_paragraph = true;
                }
                if !in_paragraph {
                    continue;
                }
                let spans = finditer(&line_cs, |cs, i| {
                    if cs[i] != '`' {
                        return None;
                    }
                    let inner_end = run(cs, i + 1, |c| c != '`' && c != '\n');
                    (inner_end > i + 1 && cs.get(inner_end) == Some(&'`')).then_some(inner_end + 1)
                });
                for (a, b) in spans {
                    if let Some(path) = files_paragraph_path(&slice(&line_cs, a + 1, b - 1)) {
                        if !paths.contains(&path) {
                            paths.push(path);
                        }
                    }
                }
            }
        }
        named.push((checkpoint_id.clone(), paths));
    }
    Ok(named)
}

/// `plan_files_advisory(plan_text, registry)` (line 4941).
pub fn plan_files_advisory(
    plan_text: &str,
    registry: &Value,
) -> Result<Option<String>, WorkflowError> {
    let named = plan_named_paths(plan_text)?;
    let checkpoints = match py_get(registry, "checkpoints")? {
        Some(v) if py_truthy(v) => py_iter(v)?,
        _ => Vec::new(),
    };
    let mut lines = Vec::new();
    for entry in &checkpoints {
        let id = py_get(entry, "id")?.unwrap_or(&Value::Null);
        let paths = match py_key(id, Hashing::DictKey)? {
            PyKey::Str(s) => named.iter().find(|(k, _)| *k == s).map(|(_, p)| p),
            _ => None,
        };
        if paths.is_some_and(|p| !p.is_empty()) {
            continue;
        }
        lines.push(format!(
            "warning: {} names no files, so its paths are not checked",
            py_str_value(py_subscript(entry, "id")?)
        ));
    }
    Ok((!lines.is_empty()).then(|| lines.join("\n")))
}

/// `assert_plan_artifact_declaration_coverage(...)` (line 4954).
pub fn assert_plan_artifact_declaration_coverage(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    state: Option<&Value>,
    pin_dir: Option<&Path>,
    allow_bound_regeneration: bool,
) -> R<()> {
    let Some(inputs) = gate(
        repo_root,
        work_item_id,
        state,
        pin_dir,
        allow_bound_regeneration,
    )?
    else {
        return Ok(());
    };
    let metadata = resolve_plan_stage_metadata(git, repo_root, work_item_id, None)?;
    let plan_text = read_str(&py_join(inputs.base, Path::new(&metadata.plan_path)))?;
    let named = plan_named_paths(&plan_text)?;
    if !named.iter().any(|(_, paths)| !paths.is_empty()) {
        return Ok(());
    }
    let declaration = load_implementation_stage_classification(
        git,
        repo_root,
        &artifacts_path_for_work_item(work_item_id)?,
        None,
    )?;
    let plan_protected = metadata.protected_paths.str_members();
    let plan_protected: Vec<&str> = plan_protected.iter().map(String::as_str).collect();
    let plan_excluded = metadata.excluded_paths.str_keys();
    let plan_prefixes = metadata.excluded_prefixes.str_keys();
    let impl_protected = declaration.protected_paths.str_keys();
    let impl_protected_prefixes = declaration.protected_prefixes.str_keys();
    let impl_excluded = declaration.excluded_paths.str_keys();
    let impl_excluded_prefixes = declaration.excluded_prefixes.str_keys();
    let mut unclassified: Vec<String> = Vec::new();
    for (checkpoint_id, paths) in &named {
        for path in paths {
            let mut stages: Vec<&str> = Vec::new();
            match classify_path(path, &plan_protected, &plan_excluded, &plan_prefixes) {
                Err(e) if e.class() == "UnclassifiedPathError" => stages.push("the plan stage"),
                Err(e) => return Err(e.into()),
                Ok(_) => {}
            }
            match classify_path_implementation_stage(
                path,
                &impl_protected,
                &impl_protected_prefixes,
                &impl_excluded,
                &impl_excluded_prefixes,
            ) {
                Err(e) if e.class() == "UnclassifiedPathError" => {
                    stages.push("the implementation stage");
                }
                Err(e) => return Err(e.into()),
                Ok(_) => {}
            }
            if !stages.is_empty() {
                let location = if stages.len() == 2 {
                    "both stages"
                } else {
                    stages[0]
                };
                unclassified.push(format!(
                    "{checkpoint_id}: {path} (unclassified at {location})"
                ));
            }
        }
    }
    if unclassified.is_empty() {
        return Ok(());
    }
    let registry = read_registry(&py_join(inputs.base, Path::new(&metadata.registry_path)))?;
    Err(Error::workflow(
        "PlanArtifactDeclarationCoverageError",
        format!(
            "{work_item_id} plan {}: {} -- {PLAN_DECLARATION_NEXT_STEP}",
            revision_text(&registry),
            unclassified.join("; ")
        ),
    ))
}

/// `plan_size_advisory(registry)` (line 16450).
pub fn plan_size_advisory(registry: &Value) -> Result<Option<String>, WorkflowError> {
    let count = match py_get(registry, "checkpoints")? {
        Some(v) if py_truthy(v) => match v {
            Value::Array(a) => a.len(),
            Value::Object(o) => o.len(),
            Value::String(s) => s.chars().count(),
            other => {
                return Err(WorkflowError::builtin(
                    "TypeError",
                    format!("object of type '{}' has no len()", py_type_name(other)),
                ))
            }
        },
        _ => 0,
    };
    if count as i64 <= PLAN_CHECKPOINT_SOFT_LIMIT {
        return Ok(None);
    }
    Ok(Some(format!(
        "warning: this plan has {count} checkpoints, above the soft limit of \
         {PLAN_CHECKPOINT_SOFT_LIMIT}; a large scope reviews slowly and converges \
         slowly -- consider splitting it into several milestones, each a release"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Expected values below were produced by the installed `workflow_state.py` on CPython 3.14.

    #[test]
    fn a_span_is_a_path_unless_the_notation_exempts_it() {
        let path = |s: &str| files_paragraph_path(s);
        assert_eq!(path("a.py#L3-L9").as_deref(), Some("a.py"));
        assert_eq!(path("a.py:1:2").as_deref(), Some("a.py:1"));
        assert_eq!(path("./././x").as_deref(), Some("x"));
        assert_eq!(path("a.py:12-30").as_deref(), Some("a.py"));
        for exempt in [
            "..",
            "https://x",
            "1.2.3",
            "*.py",
            "a b",
            "/etc",
            "~/x",
            "",
            "./",
        ] {
            assert_eq!(path(exempt), None, "{exempt:?}");
        }
        assert_eq!(path(".").as_deref(), Some("."));
    }

    #[test]
    fn named_paths_follow_the_files_paragraph() {
        let plan =
            "<!-- CP1 -->\n**Files:** `a.py:12`, `./b.py`, `https://x`, `1.2.3`\n<!-- /CP1 -->";
        assert_eq!(
            plan_named_paths(plan).unwrap(),
            vec![("CP1".to_owned(), vec!["a.py".to_owned(), "b.py".to_owned()])]
        );
        assert_eq!(
            plan_files_advisory(
                "<!-- CP1 -->x<!-- /CP1 -->",
                &json!({"checkpoints": [{"id": "CP1"}, {"id": "CP2"}]})
            )
            .unwrap()
            .as_deref(),
            Some(
                "warning: CP1 names no files, so its paths are not checked\n\
                 warning: CP2 names no files, so its paths are not checked"
            )
        );
    }

    #[test]
    fn the_size_advisory_warns_above_six() {
        assert_eq!(
            plan_size_advisory(&json!({"checkpoints": [1, 2, 3, 4, 5, 6]})).unwrap(),
            None
        );
        assert!(
            plan_size_advisory(&json!({"checkpoints": [1, 2, 3, 4, 5, 6, 7]}))
                .unwrap()
                .unwrap()
                .starts_with("warning: this plan has 7 checkpoints, above the soft limit of 6;")
        );
        assert_eq!(
            plan_size_advisory(&json!({"checkpoints": 5}))
                .unwrap_err()
                .message(),
            "object of type 'int' has no len()"
        );
    }

    #[test]
    fn the_suffix_is_pathlibs() {
        assert_eq!(py_suffix("a.md"), ".md");
        assert_eq!(py_suffix(".md"), "");
        assert_eq!(py_suffix("a."), ".");
        assert_eq!(py_suffix("a.b.md"), ".md");
        assert_eq!(py_suffix("noext"), "");
        assert_eq!(py_suffix("..md"), "");
        assert_eq!(py_suffix("...md"), "");
        assert_eq!(py_suffix(".a.md"), ".md");
        assert_eq!(py_suffix("a..md"), ".md");
        assert_eq!(py_suffix(".."), "");
        assert_eq!(py_suffix("."), "");
    }
}
