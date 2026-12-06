//! The verifier closure and the completion obligations of `workflow_state.py` (port step 5g,
//! part 1): `_static_import_closure`, `_resolve_one_obligation`,
//! `resolve_completion_obligations`, `completion_obligations_satisfied`,
//! `work_item_completion_status` and `complete_work_item`. Each function names its Python
//! original and line (Workflow 2.29.19).
//!
//! Every git call goes through the 4a seam ([`crate::git`]), the isolated verifier's interpreter
//! through the same [`GitRunner`] seam as slice 5c's, its scratch directories through the
//! [`TempRoot`] seam, and the `SyntaxWarning`s `ast.parse` emits through the [`ShowWarning`]
//! seam ([`crate::linecache`]); the four travel together as [`ObligationSeams`]. The parse is
//! `workflow_pyast::parse` (D-017).
//!
//! Parameters that Python reads off a hand-written document stay `serde_json` [`Value`]s, so a
//! wrong type raises Python's own `TypeError`, `AttributeError` or `KeyError` (D-011): the work
//! item, the state, an obligation id. The identifiers the callers take from a command line or
//! from `git rev-parse` (`commit`, `work_item_id` of `complete_work_item`, `now`) are `&str`.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{json, Map, Value};
use workflow_pyast::errors::PyErr;
use workflow_pyast::{parse, Options};

use crate::constants::{
    _TECHNICAL_APPROVAL_AUTHORITY_FIELDS, STATE_WRITER_SURFACE_PREFIXES, VERIFIER_ENTRY,
    VERIFIER_SOURCE_ROOT,
};
use crate::git::{hardened_run, run_text, GitEnv, GitError, GitRunner};
use crate::git_state::{blob_exists_at_commit, blob_mode_and_sha_at_commit, is_ancestor};
use crate::linecache::ShowWarning;
use crate::pure_state::approval::approval_review_content_id;
use crate::pure_state::completion::{
    incomplete_children, incomplete_own_checkpoints_route, load_authoritative_registry_or_none,
    resolve_own_registry_completion_status,
};
use crate::pure_state::findings::assert_finding_dispositions_recorded;
use crate::pure_state::gate_reach::milestone_complete_gate_reachable;
use crate::pure_state::review_stages::py_plus_one;
use crate::pure_state::validate_leaf::describe_malformed_review_content_manifest_shape;
use crate::pyast_ops::closure_payload;
use crate::pyfmt::ops::{py_get, py_iter, py_key, py_sorted, py_subscript, Hashing};
use crate::pyfmt::setorder::frozenset_of;
use crate::pyfmt::{
    py_eq, py_repr_list, py_repr_str, py_repr_value, py_str_value, py_strip, py_truthy,
};
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn wf(class: &str, message: String) -> Error {
    Error::workflow(class, message)
}

/// The seams the obligation functions run through: git, the isolated verifier's interpreter,
/// the scratch directories and the warnings of the closure's parse.
#[derive(Clone, Copy)]
pub struct ObligationSeams<'a> {
    /// The 4a git seam.
    pub git: &'a dyn GitRunner,
    /// The interpreter `_run_verifier_driver` starts (`sys.executable`).
    pub python: &'a dyn GitRunner,
    /// `tempfile`.
    pub temp: &'a dyn TempRoot,
    /// `warnings.showwarning`.
    pub warn: &'a dyn ShowWarning,
}

// ---------------------------------------------------------------------------
// The static import closure.
// ---------------------------------------------------------------------------

fn unresolvable(message: String) -> Error {
    wf("VerifierClosureUnresolvableError", message)
}

/// `_static_import_closure(repo_root, commit, entry_path, source_root)` (workflow_state.py:13194):
/// the breadth-first closure of the imports that resolve to tracked modules under `source_root`
/// at `commit`, entry point first. A path absent at `commit`, a source that does not parse
/// (`SyntaxError` or a subclass, its `str()` quoted), a relative import and a dynamic-import
/// construct are `VerifierClosureUnresolvableError`; any other failure of the parse
/// (`MemoryError` at the parser's depth limit) propagates with its class and text. The parse's
/// warnings are shown, in emission order, before its result is used.
pub fn static_import_closure(
    seams: ObligationSeams<'_>,
    repo_root: &Path,
    commit: &str,
    entry_path: &str,
    source_root: &str,
) -> R<Vec<String>> {
    let git = seams.git;
    let source_root = Value::String(source_root.to_owned());
    let mut visited: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut pending: Vec<String> = vec![entry_path.to_owned()];
    while !pending.is_empty() {
        let path = pending.remove(0);
        if seen.contains(&path) {
            continue;
        }
        seen.insert(path.clone());
        visited.push(path.clone());
        let quoted = py_repr_str(&path);
        if !blob_exists_at_commit(git, repo_root, commit, &path)? {
            return Err(unresolvable(format!("{quoted} not found at {commit}")));
        }
        let spec = format!("{commit}:{path}");
        let text = hardened_run(git, &["show", &spec], repo_root)?;
        let parsed = parse(&text, &path, Options::default());
        let warnings = match &parsed {
            Ok(p) => &p.warnings,
            Err(f) => &f.warnings,
        };
        for w in warnings {
            seams.warn.show(w, &path);
        }
        let parsed = match parsed {
            Ok(p) => p,
            Err(f) => {
                return Err(match &f.err {
                    PyErr::Syntax(e) => {
                        unresolvable(format!("{quoted}: cannot parse at {commit} -- {e}"))
                    }
                    other => Error::builtin(other.class_name(), other.to_string()),
                })
            }
        };
        let nodes: Vec<Value> = parsed
            .ast
            .walk(parsed.root)
            .filter_map(|item| match item {
                workflow_pyast::ast::Item::Node(id) => closure_payload(&parsed.ast, id),
                workflow_pyast::ast::Item::Simple(_) => None,
            })
            .collect();
        for node in nodes {
            let parts = node.as_array().cloned().unwrap_or_default();
            match parts.first().and_then(Value::as_str) {
                Some("Import") => {
                    for name in parts[1].as_array().into_iter().flatten() {
                        let name = name.as_str().unwrap_or_default();
                        crate::git_transitions_5c::follow_import_name(
                            git,
                            repo_root,
                            commit,
                            &source_root,
                            name,
                            &mut pending,
                            &seen,
                        )?;
                    }
                }
                Some("ImportFrom") => {
                    let level = parts[2].as_i64().unwrap_or(0);
                    if level > 0 {
                        return Err(unresolvable(format!(
                            "{quoted}: relative import (level {level}) cannot be followed by \
                             static closure analysis"
                        )));
                    }
                    if let Some(module) = parts[1].as_str().filter(|m| !m.is_empty()) {
                        crate::git_transitions_5c::follow_import_name(
                            git,
                            repo_root,
                            commit,
                            &source_root,
                            module,
                            &mut pending,
                            &seen,
                        )?;
                    }
                }
                Some("Call") => {
                    let dynamic = match (parts[1].as_str(), parts[2].as_str()) {
                        (Some("Attribute"), Some("import_module")) => {
                            Some("importlib.import_module")
                        }
                        (Some("Name"), Some(id @ ("__import__" | "exec" | "eval"))) => Some(id),
                        _ => None,
                    };
                    if let Some(name) = dynamic {
                        return Err(unresolvable(format!(
                            "{quoted}: dynamic-import construct {name}(...) cannot be followed \
                             by static closure analysis"
                        )));
                    }
                }
                _ => {}
            }
        }
    }
    Ok(visited)
}

// ---------------------------------------------------------------------------
// The verdict of one obligation.
// ---------------------------------------------------------------------------

/// `ObligationVerdict` (workflow_state.py:13419), a `NamedTuple`; the tuples are lists.
#[derive(Debug, Clone, PartialEq)]
pub struct ObligationVerdict {
    pub classification: String,
    pub detail: Value,
    pub source_commit: Option<String>,
    pub obligation_content_id: Option<String>,
    pub verifier_identity_id: Option<String>,
    pub verifier_entry: Option<String>,
    pub verifier_source_root: Option<String>,
    pub verifier_census: Vec<Value>,
    pub technical_approval_commit: Option<String>,
    pub reviewed_content_commit: Option<String>,
    pub approved_review_content_id: Option<String>,
    pub base_commit: Value,
    pub writer_count: Option<usize>,
    pub failing_assertions: Vec<Value>,
}

impl ObligationVerdict {
    /// `ObligationVerdict(classification, detail)`, every other field at its default.
    pub fn new(classification: &str, detail: String) -> Self {
        ObligationVerdict {
            classification: classification.to_owned(),
            detail: Value::String(detail),
            source_commit: None,
            obligation_content_id: None,
            verifier_identity_id: None,
            verifier_entry: None,
            verifier_source_root: None,
            verifier_census: Vec::new(),
            technical_approval_commit: None,
            reviewed_content_commit: None,
            approved_review_content_id: None,
            base_commit: Value::Null,
            writer_count: None,
            failing_assertions: Vec::new(),
        }
    }

    /// `dict(v._asdict())`, the fields in declaration order.
    pub fn as_dict(&self) -> Value {
        let s = |v: &Option<String>| v.clone().map_or(Value::Null, Value::String);
        let mut m = Map::new();
        m.insert("classification".into(), json!(self.classification));
        m.insert("detail".into(), self.detail.clone());
        m.insert("source_commit".into(), s(&self.source_commit));
        m.insert(
            "obligation_content_id".into(),
            s(&self.obligation_content_id),
        );
        m.insert("verifier_identity_id".into(), s(&self.verifier_identity_id));
        m.insert("verifier_entry".into(), s(&self.verifier_entry));
        m.insert("verifier_source_root".into(), s(&self.verifier_source_root));
        m.insert(
            "verifier_census".into(),
            Value::Array(self.verifier_census.clone()),
        );
        m.insert(
            "technical_approval_commit".into(),
            s(&self.technical_approval_commit),
        );
        m.insert(
            "reviewed_content_commit".into(),
            s(&self.reviewed_content_commit),
        );
        m.insert(
            "approved_review_content_id".into(),
            s(&self.approved_review_content_id),
        );
        m.insert("base_commit".into(), self.base_commit.clone());
        m.insert(
            "writer_count".into(),
            self.writer_count.map_or(Value::Null, |n| json!(n)),
        );
        m.insert(
            "failing_assertions".into(),
            Value::Array(self.failing_assertions.clone()),
        );
        Value::Object(m)
    }
}

/// `x.get(key)` of a dict read by `.get`: a missing key is `None`.
fn get_or_null(x: &Value, key: &str) -> R<Value> {
    Ok(py_get(x, key)?.cloned().unwrap_or(Value::Null))
}

/// `(x or {}).get(key)`.
fn or_empty_get(x: Option<&Value>, key: &str) -> R<Value> {
    match x {
        Some(v) if py_truthy(v) => get_or_null(v, key),
        _ => Ok(Value::Null),
    }
}

/// `_resolve_one_obligation(repo_root, work_item, obligation_id, commit)`
/// (workflow_state.py:13478): derives one obligation's verdict at `commit`. Every refusal is a
/// returned verdict; what Python does not catch propagates.
pub fn resolve_one_obligation(
    seams: ObligationSeams<'_>,
    repo_root: &Path,
    work_item: &Value,
    obligation_id: &Value,
    commit: &str,
) -> R<ObligationVerdict> {
    let git = seams.git;
    let v = |c: &str, d: String| Ok(ObligationVerdict::new(c, d));
    let conformance_name = match obligation_id {
        Value::String(s) => crate::git_transitions_5c::conformance_of(s),
        other => {
            // `dict.get` hashes the key: an unhashable id is `TypeError`
            py_key(other, Hashing::DictKey)?;
            None
        }
    };
    let Some(conformance_name) = conformance_name else {
        return v(
            "UNKNOWN_OBLIGATION",
            format!(
                "no conformance is bound to {}",
                py_repr_value(obligation_id)
            ),
        );
    };
    let owner_id = py_subscript(work_item, "work_item_id")?;

    let recomputed = (|| -> R<String> {
        let base = py_subscript(work_item, "base_commit")?;
        let work_item_type = py_subscript(work_item, "work_item_type")?;
        let artifacts = crate::git_transitions_5f::artifacts_of(owner_id)?;
        approval_review_content_id(
            git,
            repo_root,
            &json!("implementation"),
            base,
            work_item_type,
            owner_id,
            commit,
            &artifacts,
        )
    })();
    let recomputed_id = match recomputed {
        Ok(id) => id,
        Err(e) => {
            return v(
                "VERIFIER_UNRESOLVABLE",
                format!(
                    "cannot recompute implementation-stage identity at {commit}: {}",
                    e.py_repr()
                ),
            )
        }
    };

    let base = py_subscript(work_item, "base_commit")?;
    let approval_commit = match crate::git_transitions_5c::discover_technical_approval_commit(
        git,
        repo_root,
        owner_id,
        &Value::String(recomputed_id.clone()),
        &py_str_value(base),
        commit,
    ) {
        Ok(found) => found,
        Err(e) if e.class_name() == "AmbiguousApprovalTrailerError" => {
            return v(
                "VERIFIER_UNAPPROVED",
                format!(
                    "ambiguous Workflow-Technical-Approval commits: {}",
                    e.message()
                ),
            )
        }
        Err(e) => return Err(e),
    };
    let approval_commit = match approval_commit {
        Some(c) if is_ancestor(git, repo_root, &c, commit)? => c,
        _ => {
            return v(
                "VERIFIER_UNAPPROVED",
                "no reachable, unambiguous Workflow-Technical-Approval commit carries the \
                 recomputed implementation-stage identity"
                    .into(),
            )
        }
    };

    let spec = format!("{approval_commit}:docs/ai-workflow/WORKFLOW_STATE.json");
    let loaded = match hardened_run(git, &["cat-file", "blob", &spec], repo_root) {
        Ok(text) => crate::pyjson::loads(&text).map_err(|e| match e {
            crate::pyjson::LoadsError::Decode(m) => Ok(m),
            other => Err(Error::from(other)),
        }),
        Err(e @ GitError::CalledProcess { .. }) => Err(Ok(e.to_string())),
        Err(e) => Err(Err(Error::Git(e))),
    };
    let durable_state = match loaded {
        Ok(state) => state,
        Err(Ok(message)) => {
            return v(
                "VERIFIER_UNAPPROVED",
                format!(
                    "committed WORKFLOW_STATE.json at {approval_commit} is unreadable/malformed: \
                     {message}"
                ),
            )
        }
        Err(Err(e)) => return Err(e),
    };
    let empty = Value::Object(Map::new());
    let work_items = py_get(&durable_state, "work_items")?
        .cloned()
        .unwrap_or_else(|| empty.clone());
    let owner_key = owner_id.as_str().unwrap_or_default();
    let durable_owner = py_get(&work_items, owner_key)?.cloned();
    let durable_record = or_empty_get(durable_owner.as_ref(), "technical_approval")?;
    let owner_repr = py_repr_value(owner_id);
    if durable_record.is_null() {
        return v(
            "VERIFIER_UNAPPROVED",
            format!("{approval_commit} commits no technical_approval record for {owner_repr}"),
        );
    }
    if get_or_null(&durable_record, "status")? != json!("CURRENT") {
        return v(
            "VERIFIER_UNAPPROVED",
            "durable technical_approval.status != CURRENT".into(),
        );
    }
    if get_or_null(&durable_record, "approved_review_content_id")? != json!(recomputed_id) {
        return v(
            "VERIFIER_UNAPPROVED",
            "durable approved_review_content_id does not match the recomputed identity".into(),
        );
    }
    let reviewed_content_commit = match get_or_null(&durable_record, "reviewed_content_commit")? {
        Value::String(s) if crate::forge::commit_matches(&s) => s,
        _ => {
            return v(
                "VERIFIER_UNAPPROVED",
                "durable reviewed_content_commit is null or malformed".into(),
            )
        }
    };
    let manifest = get_or_null(&durable_record, "review_content_manifest")?;
    if let Some(shape_error) = describe_malformed_review_content_manifest_shape(&manifest) {
        return v(
            "VERIFIER_UNAPPROVED",
            format!("durable review_content_manifest is malformed: {shape_error}"),
        );
    }
    let manifest: Vec<Value> = match manifest {
        Value::Array(entries) => entries,
        _ => Vec::new(),
    };
    if manifest.is_empty() {
        return v(
            "VERIFIER_UNAPPROVED",
            "durable review_content_manifest is empty".into(),
        );
    }

    let live_record = get_or_null(work_item, "technical_approval")?;
    if live_record.is_null() {
        return v(
            "VERIFIER_UNAPPROVED",
            "no live technical_approval record".into(),
        );
    }
    let mut diverging: Vec<String> = Vec::new();
    for field in _TECHNICAL_APPROVAL_AUTHORITY_FIELDS {
        let live = get_or_null(&live_record, field)?;
        let durable = get_or_null(&durable_record, field)?;
        if !py_eq(&live, &durable) {
            diverging.push((*field).to_owned());
        }
    }
    if !diverging.is_empty() {
        return v(
            "VERIFIER_UNAPPROVED",
            format!(
                "live technical_approval diverges from the durable record on: {}",
                py_repr_list(&diverging)
            ),
        );
    }
    let live_base = get_or_null(work_item, "base_commit")?;
    let durable_base = or_empty_get(durable_owner.as_ref(), "base_commit")?;
    if !py_eq(&live_base, &durable_base) {
        return v(
            "VERIFIER_UNAPPROVED",
            "live base_commit does not equal the one the approval commit committed".into(),
        );
    }

    let closure_paths = match static_import_closure(
        seams,
        repo_root,
        commit,
        VERIFIER_ENTRY,
        VERIFIER_SOURCE_ROOT,
    ) {
        Ok(paths) => paths,
        Err(e) if e.class_name() == "VerifierClosureUnresolvableError" => {
            return v("VERIFIER_UNRESOLVABLE", e.message())
        }
        Err(e) => return Err(e),
    };

    // `{entry.get("path"): entry for entry in manifest}`: the last entry of a path wins.
    let mut manifest_by_path: Vec<(Value, Value)> = Vec::new();
    for entry in &manifest {
        let path = get_or_null(entry, "path")?;
        let key = py_key(&path, Hashing::DictKey)?;
        match manifest_by_path
            .iter_mut()
            .find(|(p, _)| py_key(p, Hashing::DictKey).is_ok_and(|k| k == key))
        {
            Some(slot) => slot.1 = entry.clone(),
            None => manifest_by_path.push((path, entry.clone())),
        }
    }
    let mut census: Vec<Value> = Vec::new();
    for path in &closure_paths {
        let quoted = py_repr_str(path);
        let Some((mode, blob_at_c)) = blob_mode_and_sha_at_commit(git, repo_root, commit, path)?
        else {
            return v(
                "VERIFIER_UNAPPROVED",
                format!("verifier dependency {quoted} absent at {commit}"),
            );
        };
        let approved = manifest_by_path
            .iter()
            .find(|(p, _)| p.as_str() == Some(path.as_str()))
            .map(|(_, e)| e);
        let source = match approved {
            Some(entry) => {
                let approved_blob = get_or_null(entry, "blob")?;
                if approved_blob != json!(blob_at_c) {
                    return v(
                        "VERIFIER_UNAPPROVED",
                        format!(
                            "verifier dependency {quoted} at {commit} ({blob_at_c}) is not the \
                             approved blob ({})",
                            py_str_value(&approved_blob)
                        ),
                    );
                }
                "manifest"
            }
            None => {
                let base = py_subscript(work_item, "base_commit")?;
                let base = crate::gate_policy_evidence_git::argv_item(base)?;
                let base_found = blob_mode_and_sha_at_commit(git, repo_root, base, path)?;
                if base_found.is_none_or(|(_, b)| b != blob_at_c) {
                    return v(
                        "VERIFIER_UNAPPROVED",
                        format!(
                            "verifier dependency {quoted} is outside the approved manifest and \
                             has changed since base_commit"
                        ),
                    );
                }
                "unchanged_since_base"
            }
        };
        census.push(json!({"path": path, "mode": mode, "blob": blob_at_c, "source": source}));
    }

    let verifier_identity_id = crate::pure_state::amendment::sha256_canonical(&json!({
        "verifier_entry": VERIFIER_ENTRY,
        "verifier_source_root": VERIFIER_SOURCE_ROOT,
        "verifier_census": census,
    }))?;

    let discovery = match crate::git_transitions_5c::discover_state_writers(git, repo_root, commit)
    {
        Ok(d) => d,
        Err(e) if e.class_name() == "StateWriterDeclarationError" => {
            return v(
                "UNRESOLVABLE",
                format!("discover_state_writers failed at {commit}: {}", e.message()),
            )
        }
        Err(e) => return Err(e),
    };
    let surface_census: Vec<Value> = discovery
        .surface_census
        .iter()
        .map(|e| json!({"path": e.path, "mode": e.mode, "blob": e.blob}))
        .collect();
    let surface_value = Value::Array(surface_census.clone());
    if crate::git_transitions_5b::working_tree_diverges_from_commit(git, repo_root, &surface_value)?
    {
        return v(
            "DIVERGED",
            "the working tree differs from the pinned commit on a declared writer surface".into(),
        );
    }

    let conformance_blob = crate::git_fingerprint::hash_object(git, repo_root, VERIFIER_ENTRY)?;
    let obligation_content_id = crate::pure_state::amendment::sha256_canonical(&json!({
        "obligation_id": obligation_id,
        "surfaces": STATE_WRITER_SURFACE_PREFIXES,
        "surface_census": surface_census,
        "writers": discovery.writers,
        "publisher": discovery.publisher,
        "conformance_blob": conformance_blob,
    }))?;

    let census_value = Value::Array(census.clone());
    let result = match crate::git_transitions_5c::execute_verifier_isolated(
        git,
        seams.python,
        seams.temp,
        repo_root,
        commit,
        &census_value,
        conformance_name,
        &[],
    ) {
        Ok(r) => r,
        Err(e) if e.class_name() == "VerifierExecutionError" => {
            return v("VERIFIER_UNRESOLVABLE", e.message())
        }
        Err(e) => return Err(e),
    };

    let passed = get_or_null(&result, "status")? == json!("PASS");
    let detail = py_get(&result, "detail")?
        .cloned()
        .unwrap_or_else(|| json!(""));
    let failing_assertions = match py_get(&result, "failing_assertions")? {
        Some(x) => py_iter(x)?,
        None => Vec::new(),
    };
    Ok(ObligationVerdict {
        classification: if passed { "PASS" } else { "FAIL" }.to_owned(),
        detail,
        source_commit: Some(commit.to_owned()),
        obligation_content_id: Some(obligation_content_id),
        verifier_identity_id: Some(verifier_identity_id),
        verifier_entry: Some(VERIFIER_ENTRY.to_owned()),
        verifier_source_root: Some(VERIFIER_SOURCE_ROOT.to_owned()),
        verifier_census: census,
        technical_approval_commit: Some(approval_commit),
        reviewed_content_commit: Some(reviewed_content_commit),
        approved_review_content_id: Some(recomputed_id),
        base_commit: get_or_null(work_item, "base_commit")?,
        writer_count: Some(discovery.writers.len()),
        failing_assertions,
    })
}

// ---------------------------------------------------------------------------
// Every declared obligation.
// ---------------------------------------------------------------------------

/// `resolve_completion_obligations(repo_root, work_item, *, expected_commit=None)`
/// (workflow_state.py:13622): the verdict of every obligation the work item's authoritative
/// registry declares, in sorted id order, derived at the live `HEAD`. An unreadable `HEAD` is
/// `UNRESOLVABLE` and an `expected_commit` other than `HEAD` is `PIN_MOVED`, for every id.
pub fn resolve_completion_obligations(
    seams: ObligationSeams<'_>,
    repo_root: &Path,
    work_item: &Value,
    expected_commit: Option<&str>,
) -> R<Vec<(Value, ObligationVerdict)>> {
    let git = seams.git;
    let registry = load_authoritative_registry_or_none(git, repo_root, work_item, true)?;
    // `sorted({oid for checkpoint in (registry or {}).get("checkpoints", []) for oid in
    // checkpoint.get("completion_obligations", [])})`: each id is hashed as it is added
    let mut ids: Vec<Value> = Vec::new();
    if let Some(registry) = registry.as_ref().filter(|r| py_truthy(r)) {
        let checkpoints = match py_get(registry, "checkpoints")? {
            Some(x) => py_iter(x)?,
            None => Vec::new(),
        };
        for checkpoint in &checkpoints {
            let declared = match py_get(checkpoint, "completion_obligations")? {
                Some(x) => py_iter(x)?,
                None => Vec::new(),
            };
            for oid in declared {
                py_key(&oid, Hashing::SetElement)?;
                ids.push(oid);
            }
        }
    }
    let set = frozenset_of(&Value::Array(ids))?;
    let obligation_ids = py_sorted(&set.order())?;
    if obligation_ids.is_empty() {
        return Ok(Vec::new());
    }

    let head = match run_text(
        git,
        &["git", "rev-parse", "HEAD"],
        repo_root,
        GitEnv::Inherit,
    ) {
        Ok(out) => py_strip(&out).to_owned(),
        Err(e @ GitError::CalledProcess { .. }) => {
            let detail = format!("cannot resolve HEAD: {e}");
            return Ok(obligation_ids
                .into_iter()
                .map(|oid| (oid, ObligationVerdict::new("UNRESOLVABLE", detail.clone())))
                .collect());
        }
        Err(e) => return Err(e.into()),
    };
    if let Some(expected) = expected_commit {
        if expected != head {
            let detail = format!(
                "expected_commit {} != live HEAD {}",
                py_repr_str(expected),
                py_repr_str(&head)
            );
            return Ok(obligation_ids
                .into_iter()
                .map(|oid| (oid, ObligationVerdict::new("PIN_MOVED", detail.clone())))
                .collect());
        }
    }
    obligation_ids
        .into_iter()
        .map(|oid| {
            let verdict = resolve_one_obligation(seams, repo_root, work_item, &oid, &head)?;
            Ok((oid, verdict))
        })
        .collect()
}

/// `completion_obligations_satisfied(repo_root, work_item)` (workflow_state.py:13663): `True`
/// only when every declared obligation is `PASS`, else `False` and the sorted outstanding ids.
pub fn completion_obligations_satisfied(
    seams: ObligationSeams<'_>,
    repo_root: &Path,
    work_item: &Value,
) -> R<(bool, Vec<Value>)> {
    let verdicts = resolve_completion_obligations(seams, repo_root, work_item, None)?;
    let outstanding: Vec<Value> = verdicts
        .into_iter()
        .filter(|(_, v)| v.classification != "PASS")
        .map(|(oid, _)| oid)
        .collect();
    let outstanding = py_sorted(&outstanding)?;
    Ok((outstanding.is_empty(), outstanding))
}

/// `work_item_completion_status(repo_root, work_item)` (workflow_state.py:13673): terminal iff
/// the registry status is terminal and every obligation is `PASS`; the outstanding checkpoint id
/// and the outstanding obligation ids.
pub fn work_item_completion_status(
    seams: ObligationSeams<'_>,
    repo_root: &Path,
    work_item: &Value,
) -> R<(bool, Value, Vec<Value>)> {
    let (is_terminal, outstanding_checkpoint_id) =
        resolve_own_registry_completion_status(seams.git, repo_root, work_item)?;
    let (satisfied, outstanding) = completion_obligations_satisfied(seams, repo_root, work_item)?;
    Ok((
        is_terminal && satisfied,
        outstanding_checkpoint_id,
        outstanding,
    ))
}

/// `json.dumps`'s text of a dict key that is not a `str` (`DIV-NONSTR-KEYS`).
fn key_text(key: &Value) -> String {
    match key {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// `complete_work_item(state, work_item_id, now, *, repo_root)` (workflow_state.py:13728): the
/// work item made `MILESTONE_COMPLETE` once no child is incomplete, its own registry is terminal,
/// its phase can reach the gate, every completion obligation is `PASS` and every finding has a
/// disposition; the accepted verdicts are recorded and the active pointer is cleared.
pub fn complete_work_item(
    seams: ObligationSeams<'_>,
    state: &Value,
    work_item_id: &str,
    now: &str,
    repo_root: &Path,
) -> R<Value> {
    let id_repr = py_repr_str(work_item_id);
    let blocking = incomplete_children(state, work_item_id)?;
    if !blocking.is_empty() {
        return Err(wf(
            "IncompleteChildWorkItemError",
            format!(
                "{id_repr} cannot reach MILESTONE_COMPLETE while child work item(s) {} have not \
                 themselves reached MILESTONE_COMPLETE",
                py_repr_list(&blocking)
            ),
        ));
    }
    let work_item = py_subscript(py_subscript(state, "work_items")?, work_item_id)?;
    let (is_terminal, outstanding_checkpoint_id) =
        resolve_own_registry_completion_status(seams.git, repo_root, work_item)?;
    if !is_terminal {
        let head = format!(
            "{id_repr} cannot reach MILESTONE_COMPLETE -- its own checkpoint {} is not COMPLETE. ",
            py_repr_value(&outstanding_checkpoint_id)
        );
        let route = incomplete_own_checkpoints_route(work_item)?;
        return Err(wf("IncompleteOwnCheckpointsError", head + &route));
    }
    let phase = get_or_null(work_item, "phase")?;
    if phase == json!("MILESTONE_COMPLETE") {
        return Err(
            crate::errors::WorkflowError::completion_phase_not_reachable(
                "work_item_terminal",
                format!("{work_item_id} is already MILESTONE_COMPLETE"),
            )
            .into(),
        );
    }
    if !py_truthy(&milestone_complete_gate_reachable(
        &phase,
        &Value::Bool(is_terminal),
    )) {
        return Err(
            crate::errors::WorkflowError::completion_phase_not_reachable(
                "phase_not_reachable",
                format!(
                    "the phase is {}; the acceptance stage needs AWAITING_FUNCTIONAL_REVIEW or \
                 AWAITING_USER_ACCEPTANCE",
                    py_str_value(&phase)
                ),
            )
            .into(),
        );
    }
    let verdicts = resolve_completion_obligations(seams, repo_root, work_item, None)?;
    let outstanding: Vec<&(Value, ObligationVerdict)> = verdicts
        .iter()
        .filter(|(_, v)| v.classification != "PASS")
        .collect();
    if !outstanding.is_empty() {
        // `sorted(outstanding.items())`: the ids are distinct and already sorted
        let details: Vec<String> = outstanding
            .iter()
            .map(|(oid, v)| {
                let mut s = format!(
                    "{} ({}): {}",
                    py_str_value(oid),
                    v.classification,
                    py_str_value(&v.detail)
                );
                if v.classification == "FAIL" {
                    s.push_str(&format!(
                        " -- failing: {}",
                        py_repr_value(&Value::Array(v.failing_assertions.clone()))
                    ));
                }
                s
            })
            .collect();
        return Err(wf(
            "UnsatisfiedCompletionObligationError",
            format!(
                "{id_repr} cannot reach MILESTONE_COMPLETE -- outstanding completion \
                 obligation(s): {}",
                details.join("; ")
            ),
        ));
    }
    assert_finding_dispositions_recorded(
        &crate::pyfmt::os::path_text(repo_root),
        state,
        &json!(work_item_id),
    )?;
    let mut new_state = state.clone();
    let item = new_state
        .get_mut("work_items")
        .and_then(|w| w.get_mut(work_item_id))
        .and_then(Value::as_object_mut)
        .expect("checked above: a dict");
    item.insert("phase".into(), json!("MILESTONE_COMPLETE"));
    item.insert("current_checkpoint_id".into(), Value::Null);
    let revision = item.get("state_revision").cloned().unwrap_or(json!(1));
    item.insert("state_revision".into(), py_plus_one(&revision)?);
    item.insert("last_transition".into(), json!(now));
    if !verdicts.is_empty() {
        let mut accepted = Map::new();
        for (oid, v) in &verdicts {
            accepted.insert(key_text(oid), v.as_dict());
        }
        item.insert(
            "completion_obligations_accepted".into(),
            Value::Object(accepted),
        );
    }
    if new_state.get("active_work_item_id") == Some(&json!(work_item_id)) {
        new_state["active_work_item_id"] = Value::Null;
    }
    Ok(new_state)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `json.dumps(dict(v._asdict()), indent=2, ensure_ascii=False)` of live Python 3.14 for
    /// `ObligationVerdict("FAIL", "d\u{e9}j\u{e0}", source_commit="c", verifier_census=(...),
    /// writer_count=2, failing_assertions=("a",))`, the tuples as lists.
    const PYTHON_VERDICT: &str = r#"{
  "classification": "FAIL",
  "detail": "déjà",
  "source_commit": "c",
  "obligation_content_id": null,
  "verifier_identity_id": null,
  "verifier_entry": null,
  "verifier_source_root": null,
  "verifier_census": [
    {
      "path": "p",
      "mode": "m",
      "blob": "b",
      "source": "manifest"
    }
  ],
  "technical_approval_commit": null,
  "reviewed_content_commit": null,
  "approved_review_content_id": null,
  "base_commit": null,
  "writer_count": 2,
  "failing_assertions": [
    "a"
  ]
}"#;

    #[test]
    fn the_verdict_dict_keeps_the_named_tuple_field_order() {
        let mut v = ObligationVerdict::new("FAIL", "d\u{e9}j\u{e0}".into());
        v.source_commit = Some("c".into());
        v.verifier_census =
            vec![json!({"path": "p", "mode": "m", "blob": "b", "source": "manifest"})];
        v.writer_count = Some(2);
        v.failing_assertions = vec![json!("a")];
        let got = serde_json::to_string_pretty(&v.as_dict()).unwrap();
        assert_eq!(got, PYTHON_VERDICT);
    }

    #[test]
    fn a_non_str_obligation_id_is_its_json_text_as_a_key() {
        assert_eq!(key_text(&json!(5)), "5");
        assert_eq!(key_text(&json!(true)), "true");
        assert_eq!(key_text(&Value::Null), "null");
        assert_eq!(key_text(&json!("WFO-A")), "WFO-A");
    }
}
