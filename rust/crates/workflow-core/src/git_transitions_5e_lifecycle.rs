//! The amendment-witness lifecycle of `workflow_state.py` that reaches git or the claims
//! directory (port step 5e, first half: 19 functions). Each function names its Python original
//! and line (Workflow 2.29.18). Every git call goes through the 4a seam ([`crate::git`]), the
//! witness through the 5d readers and writers, the probes of 5b and 5c and the 3c helpers of
//! [`crate::pure_state`]; nothing is re-implemented.
//!
//! The witness (validated by `_validate_witness` on every read and every publish), the probe
//! (built by `_probe_worktrees`) and the item views (built by `_item_view`) are code-produced and
//! keep their typed shape; the journal of the three reservation functions, the witness and the
//! probe the shim hands to the single-function ops are read with the `py_*` accessors, so a
//! wrong-typed document gives Python's exact `KeyError`/`TypeError`/`AttributeError`
//! (D-011). Typed parameters are listed in `docs/GIT_INVOCATION.md`, "Step 5e".

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Map, Value};

use crate::constants::{
    _LIFECYCLE_SIDES, AMENDMENT_WITNESS_NONE, AMENDMENT_WITNESS_OPEN, AMENDMENT_WITNESS_RESOLVED,
    AMENDMENT_WITNESS_RESOLVING, DEFAULT_STATE_PATH, LIFECYCLE_MIN_RELEASE, LIFECYCLE_SIDE_ADVANCE,
    LIFECYCLE_SIDE_CLAIM, LIFECYCLE_SIDE_RESOLUTION,
};
use crate::errors::{is_a, WorkflowError};
use crate::git::GitRunner;
use crate::git_state::git_probe;
use crate::git_transitions as t;
use crate::git_transitions_5b as b;
use crate::git_transitions_5c as h;
use crate::git_transitions_5c_claims as c;
use crate::git_transitions_5d as d;
use crate::pure_state::amendment::{
    amendment_request_projection_sha256, amendment_resolution_clear_literal,
    amendment_resolution_projection_sha256, amendment_witness_clear_literal, entry, history,
    journal_tokens, none_witness, pinned_resolution, resolved_witness_from, shows_resolved,
    unrecorded_local_amendment, witness_template,
};
use crate::pure_state::views::{journal_holds_token, worktree_item_view, ItemView};
use crate::pyfmt::ops::{py_get, py_iter, py_subscript, PySet};
use crate::pyfmt::os::{path_text, py_is_dir, py_realpath};
use crate::pyfmt::{
    decode_utf8_strict, py_eq, py_repr_list, py_repr_str, py_repr_value, py_split_ws, py_str_value,
    py_strip, py_truthy, py_type_name, splitlines,
};
use crate::temp::TempRoot;
use crate::wferr::Error;

use std::os::unix::ffi::OsStrExt;

type R<T> = Result<T, Error>;

/// A refusal of the lifecycle family (`LifecycleRefusalError` subclasses carry `.evidence`).
pub(crate) fn refusal(class: &str, message: String, evidence: Option<Value>) -> Error {
    Error::Workflow(WorkflowError::lifecycle_refusal(class, message, evidence))
}

pub(crate) fn obj(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

pub(crate) fn sv(s: &str) -> Value {
    Value::String(s.to_owned())
}

fn opt_sv(s: &Option<String>) -> Value {
    s.as_ref().map_or(Value::Null, |s| sv(s))
}

/// `x.get(key)` as a value (`None` is `null`); a non-dict is the `AttributeError`.
pub(crate) fn get_v(x: &Value, key: &str) -> R<Value> {
    Ok(py_get(x, key)?.cloned().unwrap_or(Value::Null))
}

/// `repr(x.get(key))`.
pub(crate) fn repr_get(x: &Value, key: &str) -> R<String> {
    Ok(py_repr_value(&get_v(x, key)?))
}

fn is_unreadable(e: &Error) -> bool {
    is_a(e.class_name(), "LifecycleStateUnreadableError")
}

/// A `str` the typed parameters of a probed worktree promise (`_probe_worktrees` builds them).
pub(crate) fn probe_str(record: &Value, key: &str) -> R<String> {
    match py_subscript(record, key)? {
        Value::String(s) => Ok(s.clone()),
        other => Err(Error::builtin(
            "TypeError",
            format!(
                "a probed worktree's {key} is a str, not {} (outside the parity domain, D-007)",
                py_type_name(other)
            ),
        )),
    }
}

/// The `seq` of a witness as an index: a validated witness holds a non-negative `int` (one beyond
/// `i64` is beyond every history); `bool` counts as 0 or 1; any other type is the `TypeError` of
/// `seq >= 1`.
pub(crate) fn seq_of(v: &Value) -> R<i64> {
    match v {
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Number(n) => Ok(n.as_i64().unwrap_or(if n.to_string().starts_with('-') {
            i64::MIN
        } else {
            i64::MAX
        })),
        other => Err(Error::builtin(
            "TypeError",
            format!(
                "'>=' not supported between instances of '{}' and 'int'",
                py_type_name(other)
            ),
        )),
    }
}

/// The typed item view of the dict `_committed_item_view` answers.
pub(crate) fn view_of(v: Option<Value>) -> Option<ItemView> {
    let Value::Object(m) = v? else { return None };
    let history = match m.get("history") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    Some(ItemView {
        history,
        amendment_base_commit: m
            .get("amendment_base_commit")
            .cloned()
            .unwrap_or(Value::Null),
        state_revision: m.get("state_revision").cloned().unwrap_or(Value::Null),
    })
}

/// `_committed_item_view(cwd, rev, work_item_id)`, typed.
pub(crate) fn committed_view(
    git: &dyn GitRunner,
    cwd: &Path,
    rev: &str,
    work_item_id: &str,
) -> R<Option<ItemView>> {
    Ok(view_of(h::committed_item_view(
        git,
        cwd,
        rev,
        &sv(work_item_id),
    )?))
}

/// `_worktree_item_view(root, work_item_id)`.
pub(crate) fn working_view(root: &str, work_item_id: &str) -> R<Option<ItemView>> {
    Ok(worktree_item_view(root, &sv(work_item_id))?)
}

/// A dict display: `{k: v, ...}` from the reprs of its pairs.
fn repr_dict(pairs: &[(String, String)]) -> String {
    let parts: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}: {v}")).collect();
    format!("{{{}}}", parts.join(", "))
}

/// `dict` assignment of a `str` key: the first position, the last value.
fn dict_put(pairs: &mut Vec<(String, String)>, key: String, value: String) {
    match pairs.iter_mut().find(|(k, _)| *k == key) {
        Some(slot) => slot.1 = value,
        None => pairs.push((key, value)),
    }
}

/// `(a, b)` of two `str`, as `repr` shows the tuple key.
fn repr_pair(a: &str, b: &str) -> String {
    format!("({}, {})", py_repr_str(a), py_repr_str(b))
}

/// `hash((index, digest, base))`: a tuple holding a list or a dict is unhashable.
fn hash_tuple_check(base: &Value) -> R<()> {
    if matches!(base, Value::Array(_) | Value::Object(_)) {
        return Err(Error::builtin(
            "TypeError",
            format!(
                "cannot use 'tuple' as a set element (unhashable type: '{}')",
                py_type_name(base)
            ),
        ));
    }
    Ok(())
}

/// `len(set(values))`: the number of distinct values (a list or a dict is unhashable).
fn distinct_count(values: &[Value]) -> R<usize> {
    Ok(PySet::of(values)?.len())
}

fn skipped_of(probe: &Value) -> R<Value> {
    Ok(py_subscript(probe, "skipped")?.clone())
}

// ---------------------------------------------------------------------------
// The bootstrap scan.
// ---------------------------------------------------------------------------

/// `_resolving_commits_trailers(cwd, head, seq, work_item_id)` (workflow_state.py:8290): the
/// `Workflow-Plan-Approval:` trailer values of the commits whose committed state shows `seq`
/// resolved while every parent's shows it unresolved or absent.
pub fn resolving_commits_trailers(
    git: &dyn GitRunner,
    cwd: &Path,
    head: &str,
    seq: i64,
    work_item_id: &str,
) -> R<BTreeSet<String>> {
    let listed = git_probe(
        git,
        cwd,
        &["rev-list", "--full-history", head, "--", DEFAULT_STATE_PATH],
    )?;
    if listed.status != 0 {
        return Err(refusal(
            "LifecycleStateUnreadableError",
            format!("cannot walk {head}'s history in {}", path_text(cwd)),
            None,
        ));
    }
    let mut trailers = BTreeSet::new();
    let listing = decode_utf8_strict(&listed.stdout)?;
    for commit in py_split_ws(&listing) {
        if !shows_resolved(
            committed_view(git, cwd, commit, work_item_id)?.as_ref(),
            seq,
        )? {
            continue;
        }
        let parents = git_probe(git, cwd, &["rev-list", "--parents", "-n", "1", commit])?;
        let parents_text = decode_utf8_strict(&parents.stdout)?;
        let mut any = false;
        for parent in py_split_ws(&parents_text).into_iter().skip(1) {
            if shows_resolved(
                committed_view(git, cwd, parent, work_item_id)?.as_ref(),
                seq,
            )? {
                any = true;
                break;
            }
        }
        if any {
            continue;
        }
        let log = git_probe(
            git,
            cwd,
            &[
                "log",
                "-1",
                "--format=%(trailers:key=Workflow-Plan-Approval,valueonly)",
                commit,
            ],
        )?;
        let body = decode_utf8_strict(&log.stdout)?;
        for line in splitlines(&body, false) {
            let line = py_strip(line);
            if !line.is_empty() {
                trailers.insert(line.to_owned());
            }
        }
    }
    Ok(trailers)
}

/// One record of `_scan_views`: the worktree and its three views.
struct Scanned {
    worktree: Value,
    path: String,
    head: Option<ItemView>,
    head_sha: Option<String>,
    working: Option<ItemView>,
}

fn scan(git: &dyn GitRunner, probe: &Value, work_item_id: &str) -> R<Vec<Scanned>> {
    let raw = c::scan_views(git, probe, &sv(work_item_id))?;
    let mut out = Vec::new();
    for record in raw {
        let worktree = py_subscript(&record, "worktree")?.clone();
        let path = probe_str(&worktree, "path")?;
        let head = view_of(match py_subscript(&record, "head")? {
            Value::Null => None,
            v => Some(v.clone()),
        });
        let head_sha = match py_subscript(&record, "head_sha")? {
            Value::String(s) => Some(s.clone()),
            _ => None,
        };
        let working = view_of(match py_subscript(&record, "working")? {
            Value::Null => None,
            v => Some(v.clone()),
        });
        out.push(Scanned {
            worktree,
            path,
            head,
            head_sha,
            working,
        });
    }
    Ok(out)
}

/// `_bootstrap_amendment_witness(repo_root, work_item_id, probe)` (workflow_state.py:8326): the
/// upgrade bootstrap, run when the witness file is absent: one deterministic scan of every
/// registered worktree. Returns the witness it wrote, or an in-memory `NONE` it deliberately did
/// not write while any worktree lags.
pub fn bootstrap_amendment_witness(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    probe: &Value,
) -> R<Value> {
    let wid = sv(work_item_id);
    let scanned = scan(git, probe, work_item_id)?;
    let mut views: Vec<(&str, &'static str, &ItemView)> = Vec::new();
    for record in &scanned {
        if let Some(v) = &record.head {
            views.push((&record.path, "HEAD", v));
        }
        if let Some(v) = &record.working {
            views.push((&record.path, "working tree", v));
        }
    }
    let s = views
        .iter()
        .map(|(_, _, v)| v.history.len())
        .max()
        .unwrap_or(0) as i64;
    if s == 0 {
        let none = none_witness(&wid);
        if !py_truthy(py_subscript(probe, "lagging")?) {
            d::publish_amendment_witness(git, temp, repo_root, work_item_id, &none)?;
        }
        return Ok(none);
    }

    let mut conflicts: Vec<String> = Vec::new();
    for k in 1..=s {
        // `holders`: the views holding a truthy entry `k`
        let mut holders: Vec<(&str, &str, &ItemView, &Value)> = Vec::new();
        for (path, where_, view) in &views {
            if let Some(e) = entry(Some(view), k) {
                if py_truthy(e) {
                    holders.push((path, where_, view, e));
                }
            }
        }
        let mut digests: Vec<(String, String)> = Vec::new();
        let mut digest_values: Vec<Value> = Vec::new();
        for (path, where_, _, e) in &holders {
            let digest = amendment_request_projection_sha256(e)?;
            let key = repr_pair(path, where_);
            digest_values.push(sv(&digest));
            dict_put(&mut digests, key, py_repr_str(&digest));
        }
        // `len(set(digests.values())) > 1` (the dict holds one value per key)
        let distinct: BTreeSet<&str> = digests.iter().map(|(_, v)| v.as_str()).collect();
        if distinct.len() > 1 {
            conflicts.push(format!(
                "seq {k}: request projections differ -- {}",
                repr_dict(&digests)
            ));
        }
        let mut resolved_heads: Vec<(String, String)> = Vec::new();
        for (path, where_, _, e) in &holders {
            if *where_ == "HEAD" && !get_v(e, "resolved_at_plan_revision")?.is_null() {
                dict_put(
                    &mut resolved_heads,
                    py_repr_str(path),
                    py_repr_str(&amendment_resolution_projection_sha256(e)?),
                );
            }
        }
        let resolved_distinct: BTreeSet<&str> =
            resolved_heads.iter().map(|(_, v)| v.as_str()).collect();
        if resolved_distinct.len() > 1 {
            conflicts.push(format!(
                "seq {k}: resolution projections differ across HEADs -- {}",
                repr_dict(&resolved_heads)
            ));
        }
        let mut legacy_heads: Vec<&str> = Vec::new();
        for (path, where_, _, e) in &holders {
            if *where_ == "HEAD"
                && !get_v(e, "resolved_at_plan_revision")?.is_null()
                && get_v(e, "resolved_review_content_id")?.is_null()
            {
                legacy_heads.push(path);
            }
        }
        if legacy_heads.len() >= 2 && resolved_distinct.len() == 1 {
            let mut trailer_sets: Vec<(String, BTreeSet<String>)> = Vec::new();
            for record in &scanned {
                if legacy_heads.contains(&record.path.as_str()) {
                    if let Some(sha) = record.head_sha.as_deref().filter(|s| !s.is_empty()) {
                        let set = resolving_commits_trailers(
                            git,
                            Path::new(&record.path),
                            sha,
                            k,
                            work_item_id,
                        )?;
                        match trailer_sets.iter_mut().find(|(p, _)| *p == record.path) {
                            Some(slot) => slot.1 = set,
                            None => trailer_sets.push((record.path.clone(), set)),
                        }
                    }
                }
            }
            trailer_sets.sort_by(|a, b| a.0.cmp(&b.0));
            for i in 0..trailer_sets.len() {
                for j in i + 1..trailer_sets.len() {
                    let (a, sa) = &trailer_sets[i];
                    let (bp, sb) = &trailer_sets[j];
                    if !sa.is_empty() && !sb.is_empty() && sa.intersection(sb).next().is_none() {
                        let listed = |s: &BTreeSet<String>| {
                            py_repr_list(&s.iter().cloned().collect::<Vec<_>>())
                        };
                        conflicts.push(format!(
                            "seq {k}: {a} and {bp} resolved it in different approval commits \
                             (Workflow-Plan-Approval {} vs {})",
                            listed(sa),
                            listed(sb)
                        ));
                    }
                }
            }
        }
        for record in &scanned {
            if shows_resolved(record.working.as_ref(), k)?
                && !shows_resolved(record.head.as_ref(), k)?
            {
                conflicts.push(format!(
                    "seq {k}: {}'s working tree shows it resolved but its HEAD does not -- a plan \
                     approval was in flight at update time (section 6.1)",
                    record.path
                ));
            }
        }
    }
    let mut unresolved_bases: Vec<(String, Value)> = Vec::new();
    for (path, where_, view) in &views {
        if entry(Some(view), s).is_some() && !shows_resolved(Some(view), s)? {
            let key = repr_pair(path, where_);
            match unresolved_bases.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = view.amendment_base_commit.clone(),
                None => unresolved_bases.push((key, view.amendment_base_commit.clone())),
            }
        }
    }
    let base_values: Vec<Value> = unresolved_bases.iter().map(|(_, v)| v.clone()).collect();
    if distinct_count(&base_values)? > 1 {
        let pairs: Vec<(String, String)> = unresolved_bases
            .iter()
            .map(|(k, v)| (k.clone(), py_repr_value(v)))
            .collect();
        conflicts.push(format!(
            "seq {s}: unresolved holders disagree on amendment_base_commit -- {}",
            repr_dict(&pairs)
        ));
    }
    if !conflicts.is_empty() {
        return Err(refusal(
            "AmendmentBootstrapConflictError",
            format!(
                "{}: the upgrade-bootstrap scan found diverging amendment_history across \
                 worktrees and wrote no witness -- finish or discard the divergent amendment or \
                 approval on all but one branch: {}",
                py_repr_str(work_item_id),
                conflicts.join("; ")
            ),
            Some(obj(vec![
                (
                    "conflicts",
                    Value::Array(conflicts.iter().map(|c| sv(c)).collect()),
                ),
                ("skipped_worktrees", skipped_of(probe)?),
            ])),
        ));
    }

    let entry_s = {
        let mut found = None;
        for (_, _, view) in &views {
            if let Some(e) = entry(Some(view), s) {
                if py_truthy(e) {
                    found = Some(e);
                    break;
                }
            }
        }
        found.ok_or_else(|| Error::builtin("StopIteration", ""))?
    };
    let request_digest = amendment_request_projection_sha256(entry_s)?;
    // Step 4: any HEAD shows S resolved -> RESOLVED at S.
    let mut resolved_at: Vec<&Scanned> = Vec::new();
    for record in &scanned {
        if shows_resolved(record.head.as_ref(), s)? {
            resolved_at.push(record);
        }
    }
    resolved_at.sort_by(|a, b| a.path.cmp(&b.path));
    if let Some(record) = resolved_at.first() {
        let head = record.head.as_ref().expect("a resolved view exists");
        let e = entry(Some(head), s).expect("a resolved entry exists");
        let mut fields = Map::new();
        fields.insert("amendment_seq".into(), Value::from(s));
        fields.insert("status".into(), sv(AMENDMENT_WITNESS_RESOLVED));
        fields.insert(
            "amendment_base_commit".into(),
            head.amendment_base_commit.clone(),
        );
        fields.insert("state_revision".into(), head.state_revision.clone());
        fields.insert("requested_at".into(), get_v(e, "requested_at")?);
        fields.insert("request_projection_sha256".into(), sv(&request_digest));
        fields.insert(
            "resolved_at_plan_revision".into(),
            get_v(e, "resolved_at_plan_revision")?,
        );
        fields.insert("resolved_commit".into(), opt_sv(&record.head_sha));
        fields.insert(
            "resolution_projection_sha256".into(),
            sv(&amendment_resolution_projection_sha256(e)?),
        );
        let witness = witness_template(&wid, &fields)?;
        d::publish_amendment_witness(git, temp, repo_root, work_item_id, &witness)?;
        return Ok(witness);
    }
    // Step 5: OPEN at S, with a deterministic requester.
    let mut working_holders: Vec<(u8, &Scanned)> = Vec::new();
    for record in &scanned {
        if entry(record.working.as_ref(), s).is_some() {
            let rank = match entry(record.head.as_ref(), s) {
                Some(e) if py_truthy(e) => 0,
                _ => 1,
            };
            working_holders.push((rank, record));
        }
    }
    working_holders.sort_by(|a, b| (a.0, &a.1.path).cmp(&(b.0, &b.1.path)));
    let mut head_holders: Vec<&Scanned> = scanned
        .iter()
        .filter(|r| entry(r.head.as_ref(), s).is_some())
        .collect();
    head_holders.sort_by(|a, b| a.path.cmp(&b.path));
    let (requester, requester_view) = if let Some((_, r)) = working_holders.first() {
        (*r, r.working.as_ref().expect("a working holder"))
    } else {
        let r = head_holders.first().expect("a head holder exists");
        (*r, r.head.as_ref().expect("a head holder"))
    };
    let previous = if s == 1 {
        none_witness(&wid)
    } else {
        let prior = entry(Some(requester_view), s - 1);
        let prior = match prior {
            Some(p) if !get_v(p, "resolved_at_plan_revision")?.is_null() => p,
            _ => {
                return Err(refusal(
                    "AmendmentBootstrapConflictError",
                    format!(
                        "{}: {} holds unresolved amendment seq {s} but its seq {} is not \
                         resolved -- wrote no witness",
                        py_repr_str(work_item_id),
                        requester.path,
                        s - 1
                    ),
                    Some(obj(vec![("skipped_worktrees", skipped_of(probe)?)])),
                ))
            }
        };
        let mut fields = Map::new();
        fields.insert("amendment_seq".into(), Value::from(s - 1));
        fields.insert("status".into(), sv(AMENDMENT_WITNESS_RESOLVED));
        fields.insert(
            "request_projection_sha256".into(),
            sv(&amendment_request_projection_sha256(prior)?),
        );
        fields.insert("requested_at".into(), get_v(prior, "requested_at")?);
        fields.insert(
            "resolved_at_plan_revision".into(),
            get_v(prior, "resolved_at_plan_revision")?,
        );
        fields.insert(
            "resolution_projection_sha256".into(),
            sv(&amendment_resolution_projection_sha256(prior)?),
        );
        witness_template(&wid, &fields)?
    };
    let requester_dir = git_probe(
        git,
        Path::new(&requester.path),
        &["rev-parse", "--absolute-git-dir"],
    )?;
    let requester_git_dir = if requester_dir.status == 0 {
        Value::String(py_strip(&decode_utf8_strict(&requester_dir.stdout)?).to_owned())
    } else {
        Value::Null
    };
    let mut fields = Map::new();
    fields.insert("amendment_seq".into(), Value::from(s));
    fields.insert("status".into(), sv(AMENDMENT_WITNESS_OPEN));
    fields.insert(
        "amendment_base_commit".into(),
        requester_view.amendment_base_commit.clone(),
    );
    fields.insert("requester_worktree_root".into(), sv(&requester.path));
    fields.insert("requester_worktree_git_dir".into(), requester_git_dir);
    fields.insert(
        "requester_branch".into(),
        py_subscript(&requester.worktree, "branch")?.clone(),
    );
    fields.insert(
        "state_revision".into(),
        requester_view.state_revision.clone(),
    );
    fields.insert("requested_at".into(), get_v(entry_s, "requested_at")?);
    fields.insert("request_projection_sha256".into(), sv(&request_digest));
    fields.insert("previous".into(), previous);
    let witness = witness_template(&wid, &fields)?;
    d::publish_amendment_witness(git, temp, repo_root, work_item_id, &witness)?;
    Ok(witness)
}

// ---------------------------------------------------------------------------
// The orphan tests and the visibility scan.
// ---------------------------------------------------------------------------

/// `_open_witness_liveness(repo_root, work_item_id, witness, probe)` (workflow_state.py:8477): the
/// provable-orphan test for an `OPEN` witness: `("orphan", "")`, `("live", who)` or
/// `("undecidable", why)`.
pub fn open_witness_liveness(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    witness: &Value,
    probe: &Value,
) -> R<(String, String)> {
    let seq_value = py_subscript(witness, "amendment_seq")?.clone();
    let digest = py_subscript(witness, "request_projection_sha256")?.clone();
    let branch = get_v(witness, "requester_branch")?;
    let mut unreadable: Vec<String> = Vec::new();

    let seq_text = py_str_value(&seq_value);
    if !branch.is_null() {
        let refname = format!("refs/heads/{}", py_str_value(&branch));
        let tip = t::rev_sha(git, repo_root, &refname)?;
        if let Some(tip) = tip {
            let tip_view = match committed_view(git, repo_root, &tip, work_item_id) {
                Ok(v) => v,
                Err(e) if is_unreadable(&e) => {
                    unreadable.push(e.message());
                    None
                }
                Err(e) => return Err(e),
            };
            if entry(tip_view.as_ref(), seq_of(&seq_value)?).is_some() {
                return Ok((
                    "live".into(),
                    format!(
                        "the tip of refs/heads/{} ({tip}) holds amendment seq {seq_text}",
                        py_str_value(&branch)
                    ),
                ));
            }
        }
    }
    for worktree in py_iter(py_subscript(probe, "worktrees")?)? {
        for where_ in ["working tree", "HEAD"] {
            let path = probe_str(&worktree, "path")?;
            let read = if where_ == "HEAD" {
                committed_view(git, Path::new(&path), "HEAD", work_item_id)
            } else {
                working_view(&path, work_item_id)
            };
            let view = match read {
                Ok(v) => v,
                Err(e) if is_unreadable(&e) => {
                    unreadable.push(e.message());
                    continue;
                }
                Err(e) => return Err(e),
            };
            if let Some(e) = entry(view.as_ref(), seq_of(&seq_value)?) {
                if py_eq(&sv(&amendment_request_projection_sha256(e)?), &digest) {
                    return Ok((
                        "live".into(),
                        format!(
                            "worktree {} (branch {}) holds amendment seq {seq_text} in its \
                             {where_}",
                            path,
                            repr_get(&worktree, "branch")?
                        ),
                    ));
                }
            }
        }
    }
    if !unreadable.is_empty() {
        return Ok((
            "undecidable".into(),
            format!(
                "a worktree's state cannot be read: {}",
                unreadable.join("; ")
            ),
        ));
    }
    if branch.is_null() {
        return Ok((
            "undecidable".into(),
            "the requester's HEAD was detached, so its branch cannot be checked".into(),
        ));
    }
    let requester = t::find_probed_worktree(
        git,
        probe,
        &get_v(witness, "requester_worktree_root")?,
        &get_v(witness, "requester_worktree_git_dir")?,
    )?;
    let Some(requester) = requester else {
        return Ok((
            "undecidable".into(),
            format!(
                "the requester worktree {} is no longer registered, or cannot be read",
                repr_get(witness, "requester_worktree_root")?
            ),
        ));
    };
    let requester_path = probe_str(&requester, "path")?;
    let current = t::symbolic_head_branch(git, Path::new(&requester_path))?;
    let same = matches!((&current, &branch), (Some(c), Value::String(b)) if c == b);
    if !same {
        return Ok((
            "undecidable".into(),
            format!(
                "the requester worktree {requester_path} is no longer on refs/heads/{}",
                py_str_value(&branch)
            ),
        ));
    }
    let holds = (|| -> R<bool> {
        let working = working_view(&requester_path, work_item_id)?;
        if entry(working.as_ref(), seq_of(&seq_value)?).is_some() {
            return Ok(true);
        }
        let head = committed_view(git, Path::new(&requester_path), "HEAD", work_item_id)?;
        Ok(entry(head.as_ref(), seq_of(&seq_value)?).is_some())
    })();
    match holds {
        Ok(true) => Ok((
            "live".into(),
            format!("the requester worktree {requester_path} holds amendment seq {seq_text}"),
        )),
        Ok(false) => Ok(("orphan".into(), String::new())),
        Err(e) if is_unreadable(&e) => Ok((
            "undecidable".into(),
            format!(
                "the requester worktree's state cannot be read: {}",
                e.message()
            ),
        )),
        Err(e) => Err(e),
    }
}

/// `(source, entry, commit)`: one committed resolution of the witness's seq.
pub type Visible = (String, Value, Option<String>);

/// `_resolution_visible_anywhere(repo_root, work_item_id, witness, probe)`
/// (workflow_state.py:8538): every `(source, entry, commit)` whose committed state shows the
/// witness's seq resolved (every registered worktree's `HEAD`, plus the resolver branch's tip for
/// a reservation) and the reason for every committed state that could not be read.
pub fn resolution_visible_anywhere(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    witness: &Value,
    probe: &Value,
) -> R<(Vec<Visible>, Vec<String>)> {
    let seq_value = py_subscript(witness, "amendment_seq")?.clone();
    let mut found: Vec<Visible> = Vec::new();
    let mut unreadable: Vec<String> = Vec::new();
    for worktree in py_iter(py_subscript(probe, "worktrees")?)? {
        let path = probe_str(&worktree, "path")?;
        let sha = t::rev_sha(git, Path::new(&path), "HEAD")?;
        let view = match committed_view(git, Path::new(&path), "HEAD", work_item_id) {
            Ok(v) => v,
            Err(e) if is_unreadable(&e) => {
                unreadable.push(e.message());
                continue;
            }
            Err(e) => return Err(e),
        };
        if shows_resolved(view.as_ref(), seq_of(&seq_value)?)? {
            let e = entry(view.as_ref(), seq_of(&seq_value)?)
                .expect("a resolved entry exists")
                .clone();
            found.push((format!("worktree {path} HEAD"), e, sha));
        }
    }
    let reservation = {
        let r = get_v(witness, "resolution_reservation")?;
        if py_truthy(&r) {
            r
        } else {
            Value::Object(Map::new())
        }
    };
    let branch = get_v(&reservation, "resolver_branch")?;
    if !branch.is_null() {
        let name = py_str_value(&branch);
        let tip = t::rev_sha(git, repo_root, &format!("refs/heads/{name}"))?;
        let view = match tip.as_deref().filter(|t| !t.is_empty()) {
            Some(tip) => match committed_view(git, repo_root, tip, work_item_id) {
                Ok(v) => v,
                Err(e) if is_unreadable(&e) => {
                    unreadable.push(e.message());
                    None
                }
                Err(e) => return Err(e),
            },
            None => None,
        };
        if shows_resolved(view.as_ref(), seq_of(&seq_value)?)? {
            let e = entry(view.as_ref(), seq_of(&seq_value)?)
                .expect("a resolved entry exists")
                .clone();
            found.push((format!("refs/heads/{name} tip"), e, tip));
        }
    }
    Ok((found, unreadable))
}

// ---------------------------------------------------------------------------
// The predicate list.
// ---------------------------------------------------------------------------

/// `_bootstrap_derivable_entries(probe, here, work_item_id)` (workflow_state.py:8616):
/// `(seq, request digest, amendment_base_commit)` of every unresolved `amendment_history` entry
/// the upgrade bootstrap would record from a worktree that runs `2.6.0`. A base commit that is a
/// list or a dict makes the tuple unhashable (`TypeError`).
pub fn bootstrap_derivable_entries(
    git: &dyn GitRunner,
    probe: &Value,
    here: Option<&Value>,
    work_item_id: &str,
) -> R<Vec<(i64, String, Value)>> {
    let mut derivable: Vec<(i64, String, Value)> = Vec::new();
    for worktree in py_iter(py_subscript(probe, "worktrees")?)? {
        if py_truthy(py_subscript(&worktree, "lagging")?) {
            let skip = match here {
                None => false,
                Some(h) => py_eq(
                    py_subscript(&worktree, "realpath")?,
                    py_subscript(h, "realpath")?,
                ),
            };
            if !skip {
                continue;
            }
        }
        let path = probe_str(&worktree, "path")?;
        let working = working_view(&path, work_item_id)?;
        let head = committed_view(git, Path::new(&path), "HEAD", work_item_id)?;
        for view in [working, head] {
            for (index, e) in history(view.as_ref()).iter().enumerate() {
                if get_v(e, "resolved_at_plan_revision")?.is_null() {
                    let base = view
                        .as_ref()
                        .map_or(Value::Null, |v| v.amendment_base_commit.clone());
                    hash_tuple_check(&base)?;
                    let item = (
                        index as i64 + 1,
                        amendment_request_projection_sha256(e)?,
                        base,
                    );
                    if !derivable
                        .iter()
                        .any(|d| d.0 == item.0 && d.1 == item.1 && py_eq(&d.2, &item.2))
                    {
                        derivable.push(item);
                    }
                }
            }
        }
    }
    Ok(derivable)
}

/// `_lagging_checks(repo_root, work_item_id, witness, probe, *, derivable=frozenset())`
/// (workflow_state.py:8656): while any worktree lags, an unresolved amendment in a lagging
/// worktree that the witness does not record refuses (`LaggingWorktreeAmendmentError`), and a
/// lagging `HEAD` carrying a different resolution of the witness's seq refuses
/// (`AmendmentResolutionConflictError`).
pub fn lagging_checks(
    git: &dyn GitRunner,
    work_item_id: &str,
    witness: Option<&Value>,
    probe: &Value,
    derivable: &[(i64, String, Value)],
) -> R<()> {
    // `witness.get("status") if witness else None`: a witness is a non-empty dict
    let witness = witness.filter(|w| py_truthy(w));
    let status = match witness {
        Some(w) => get_v(w, "status")?,
        None => Value::Null,
    };
    let seq_value = match witness {
        Some(w) => match py_get(w, "amendment_seq")? {
            Some(v) => v.clone(),
            None => Value::from(0),
        },
        None => Value::from(0),
    };
    let status_is = |name: &str| matches!(&status, Value::String(s) if s == name);
    let recorded_status = !status.is_null() && !status_is(AMENDMENT_WITNESS_NONE);
    for worktree in py_iter(py_subscript(probe, "lagging")?)? {
        let path = probe_str(&worktree, "path")?;
        let head_view = committed_view(git, Path::new(&path), "HEAD", work_item_id)?;
        let working = working_view(&path, work_item_id)?;
        for (where_, view) in [("working tree", &working), ("HEAD", &head_view)] {
            for (index0, e) in history(view.as_ref()).iter().enumerate() {
                let index = index0 as i64 + 1;
                if !get_v(e, "resolved_at_plan_revision")?.is_null() {
                    continue;
                }
                let mut recorded = false;
                if recorded_status {
                    // `index < seq`: the operator is the first to meet a seq that is no int
                    let seq = seq_of(&seq_value).map_err(|e| match &seq_value {
                        Value::Bool(_) | Value::Number(_) => e,
                        other => Error::builtin(
                            "TypeError",
                            format!(
                                "'<' not supported between instances of 'int' and '{}'",
                                py_type_name(other)
                            ),
                        ),
                    })?;
                    if index < seq {
                        recorded = true;
                    } else if index == seq {
                        let w = witness.expect("a status implies a witness");
                        recorded = py_eq(
                            &sv(&amendment_request_projection_sha256(e)?),
                            py_subscript(w, "request_projection_sha256")?,
                        ) && py_eq(
                            &view
                                .as_ref()
                                .map_or(Value::Null, |v| v.amendment_base_commit.clone()),
                            &get_v(w, "amendment_base_commit")?,
                        );
                    }
                }
                if !recorded {
                    let base = view
                        .as_ref()
                        .map_or(Value::Null, |v| v.amendment_base_commit.clone());
                    hash_tuple_check(&base)?;
                    let key = (index, amendment_request_projection_sha256(e)?, base);
                    recorded = derivable
                        .iter()
                        .any(|d| d.0 == key.0 && d.1 == key.1 && py_eq(&d.2, &key.2));
                }
                if !recorded {
                    let remedy =
                        if b::working_tree_release_is_current(py_subscript(&worktree, "path")?)? {
                            format!(
                            "commit the {LIFECYCLE_MIN_RELEASE} update in that worktree -- its \
                             working tree already carries it, but its committed installation \
                             record does not"
                        )
                        } else {
                            format!(
                                "finish or discard it there, or merge the {LIFECYCLE_MIN_RELEASE} \
                             update into that branch"
                            )
                        };
                    let branch = py_subscript(&worktree, "branch")?;
                    let version = py_subscript(&worktree, "version")?;
                    return Err(refusal(
                        "LaggingWorktreeAmendmentError",
                        format!(
                            "{}: worktree {path} (branch {}, installed Workflow {}) holds an \
                             unresolved amendment seq {index} in its {where_} that the amendment \
                             witness does not record -- {remedy}",
                            py_repr_str(work_item_id),
                            py_repr_value(branch),
                            py_repr_value(version),
                        ),
                        Some(obj(vec![
                            ("worktree", sv(&path)),
                            ("branch", branch.clone()),
                            ("installed_version", version.clone()),
                            ("seq", Value::from(index)),
                        ])),
                    ));
                }
            }
        }
        if status_is(AMENDMENT_WITNESS_RESOLVED) || status_is(AMENDMENT_WITNESS_RESOLVING) {
            let seq = seq_of(&seq_value)?;
            if shows_resolved(head_view.as_ref(), seq)? {
                let w = witness.expect("a status implies a witness");
                let expected = if status_is(AMENDMENT_WITNESS_RESOLVED) {
                    py_subscript(w, "resolution_projection_sha256")?.clone()
                } else {
                    py_subscript(
                        py_subscript(w, "resolution_reservation")?,
                        "resolution_projection_sha256",
                    )?
                    .clone()
                };
                let actual = amendment_resolution_projection_sha256(
                    entry(head_view.as_ref(), seq).expect("a resolved entry exists"),
                )?;
                if !py_eq(&sv(&actual), &expected) {
                    return Err(refusal(
                        "AmendmentResolutionConflictError",
                        format!(
                            "{}: lagging worktree {path} (branch {}, installed Workflow {}) \
                             carries a different resolution of amendment seq {} ({actual}) than \
                             the witness records ({}) -- discard that approval and merge the \
                             recorded one",
                            py_repr_str(work_item_id),
                            repr_get(&worktree, "branch")?,
                            repr_get(&worktree, "version")?,
                            py_str_value(&seq_value),
                            py_str_value(&expected),
                        ),
                        Some(obj(vec![
                            ("worktree", sv(&path)),
                            ("seq", seq_value.clone()),
                            ("recorded", expected),
                            ("divergent", sv(&actual)),
                        ])),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// What `_evaluate_lifecycle` answers: the witness as it stands after any self-heal, rollback or
/// bootstrap, and the probe.
pub type Evaluated = (Value, Value);

fn advance(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    witness: &Value,
    chosen: &Visible,
) -> R<Value> {
    let resolved = resolved_witness_from(witness, &chosen.1, &opt_sv(&chosen.2))?;
    d::publish_amendment_witness(git, temp, repo_root, work_item_id, &resolved)?;
    Ok(resolved)
}

/// `_evaluate_lifecycle(repo_root, work_item_id, side, *, journal=None)`
/// (workflow_state.py:8714): the lag probe, then the fixed predicate list (section 5.6, steps
/// 1-5), identical for every side. Must be called holding (9). Returns `(witness, probe)` once
/// the side may proceed to its own checks; raises otherwise. `journal` is the plan-approval
/// journal of the resolution and advance sides (read with the `py_*` accessors).
pub fn evaluate_lifecycle(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    side: &str,
    journal: Option<&Value>,
) -> R<Evaluated> {
    if !_LIFECYCLE_SIDES.contains(&side) {
        return Err(Error::builtin(
            "ValueError",
            format!("unknown lifecycle side {}", py_repr_str(side)),
        ));
    }
    b::assert_lifecycle_lock_held(git, repo_root, work_item_id)?;
    let probe = b::probe_worktrees(git, repo_root)?;
    let identity_root = t::git_identity(git, repo_root)?.2;
    let git_dir = t::worktree_git_dir(git, repo_root)?;
    let here = t::find_probed_worktree(git, &probe, &sv(&identity_root), &sv(&git_dir))?;
    let here_path = match &here {
        Some(h) => probe_str(h, "path")?,
        None => path_text(repo_root),
    };
    let mut witness = d::read_amendment_witness(git, repo_root, work_item_id)?;
    if py_truthy(py_subscript(&probe, "lagging")?) {
        let derivable = if witness.is_none() {
            bootstrap_derivable_entries(git, &probe, here.as_ref(), work_item_id)?
        } else {
            Vec::new()
        };
        lagging_checks(git, work_item_id, witness.as_ref(), &probe, &derivable)?;
    }
    let mut witness = match witness.take() {
        Some(w) => w,
        None => bootstrap_amendment_witness(git, temp, repo_root, work_item_id, &probe)?,
    };

    let side_resolution_or_advance =
        side == LIFECYCLE_SIDE_RESOLUTION || side == LIFECYCLE_SIDE_ADVANCE;
    for _ in 0..8 {
        let status = py_subscript(&witness, "status")?.clone();
        let seq_value = py_subscript(&witness, "amendment_seq")?.clone();
        let seq = seq_of(&seq_value)?;
        let seq_text = py_str_value(&seq_value);
        let wid_repr = py_repr_str(work_item_id);
        let head_view = committed_view(git, repo_root, "HEAD", work_item_id)?;
        let is_status = |name: &str| matches!(&status, Value::String(s) if s == name);
        if is_status(AMENDMENT_WITNESS_OPEN) || is_status(AMENDMENT_WITNESS_RESOLVING) {
            // Step 1: a committed resolution of seq N is visible.
            let mut visible: Vec<(String, Value, Option<String>, bool)> = Vec::new();
            if shows_resolved(head_view.as_ref(), seq)? {
                visible.push((
                    "evaluating HEAD".into(),
                    entry(head_view.as_ref(), seq).expect("resolved").clone(),
                    t::rev_sha(git, repo_root, "HEAD")?,
                    false,
                ));
            }
            let mut resolver: Option<Value> = None;
            let mut unreadable: Vec<String> = Vec::new();
            if is_status(AMENDMENT_WITNESS_RESOLVING) {
                let reservation = py_subscript(&witness, "resolution_reservation")?;
                resolver = t::find_probed_worktree(
                    git,
                    &probe,
                    py_subscript(reservation, "resolver_worktree_root")?,
                    py_subscript(reservation, "resolver_worktree_git_dir")?,
                )?;
                if let Some(r) = &resolver {
                    let real = py_realpath(Path::new(&here_path))?;
                    let is_here = matches!(py_subscript(r, "realpath")?,
                        Value::String(s) if s.as_bytes() == real.as_os_str().as_bytes());
                    if is_here && !visible.is_empty() {
                        for v in visible.iter_mut() {
                            v.3 = true;
                        }
                    } else if !is_here {
                        let rpath = probe_str(r, "path")?;
                        let view =
                            match committed_view(git, Path::new(&rpath), "HEAD", work_item_id) {
                                Ok(v) => v,
                                Err(e) if is_unreadable(&e) => {
                                    unreadable.push(e.message());
                                    None
                                }
                                Err(e) => return Err(e),
                            };
                        if shows_resolved(view.as_ref(), seq)? {
                            visible.push((
                                format!("resolver worktree {rpath} HEAD"),
                                entry(view.as_ref(), seq).expect("resolved").clone(),
                                t::rev_sha(git, Path::new(&rpath), "HEAD")?,
                                true,
                            ));
                        }
                    }
                }
                let branch = get_v(reservation, "resolver_branch")?;
                if !branch.is_null() {
                    let name = py_str_value(&branch);
                    let tip = t::rev_sha(git, repo_root, &format!("refs/heads/{name}"))?;
                    let view = match tip.as_deref().filter(|t| !t.is_empty()) {
                        Some(tip) => match committed_view(git, repo_root, tip, work_item_id) {
                            Ok(v) => v,
                            Err(e) if is_unreadable(&e) => {
                                unreadable.push(e.message());
                                None
                            }
                            Err(e) => return Err(e),
                        },
                        None => None,
                    };
                    if shows_resolved(view.as_ref(), seq)? {
                        visible.push((
                            format!("refs/heads/{name} tip"),
                            entry(view.as_ref(), seq).expect("resolved").clone(),
                            tip.clone(),
                            true,
                        ));
                    }
                }
            }
            if !visible.is_empty() {
                if is_status(AMENDMENT_WITNESS_OPEN) {
                    let first = &visible[0];
                    witness = advance(
                        git,
                        temp,
                        repo_root,
                        work_item_id,
                        &witness,
                        &(first.0.clone(), first.1.clone(), first.2.clone()),
                    )?;
                    continue;
                }
                let reserved = py_subscript(
                    py_subscript(&witness, "resolution_reservation")?,
                    "resolution_projection_sha256",
                )?
                .clone();
                let mut matching: Option<usize> = None;
                for (i, v) in visible.iter().enumerate() {
                    let sha = amendment_resolution_projection_sha256(&v.1)?;
                    if matching.is_none() && py_eq(&sv(&sha), &reserved) {
                        matching = Some(i);
                    }
                }
                if let Some(i) = matching {
                    let v = &visible[i];
                    witness = advance(
                        git,
                        temp,
                        repo_root,
                        work_item_id,
                        &witness,
                        &(v.0.clone(), v.1.clone(), v.2.clone()),
                    )?;
                    continue;
                }
                let mut digests: Vec<(String, String)> = Vec::new();
                for v in &visible {
                    dict_put(
                        &mut digests,
                        py_repr_str(&v.0),
                        py_repr_str(&amendment_resolution_projection_sha256(&v.1)?),
                    );
                }
                let digests_json = digests_value(
                    &visible
                        .iter()
                        .map(|v| (v.0.clone(), v.1.clone()))
                        .collect::<Vec<_>>(),
                )?;
                let token = py_subscript(
                    py_subscript(&witness, "resolution_reservation")?,
                    "journal_owner_token",
                )?
                .clone();
                let mut own_pending = false;
                if visible.iter().all(|v| v.3) {
                    if let Some(r) = &resolver {
                        match journal_holds_token(&probe_str(r, "path")?, &token) {
                            Ok(v) => own_pending = v,
                            Err(e) if e.is_a("LifecycleStateUnreadableError") => {
                                own_pending = false
                            }
                            Err(e) => return Err(e.into()),
                        }
                    }
                }
                if own_pending {
                    let r = resolver.as_ref().expect("own_pending implies a resolver");
                    return Err(refusal(
                        "AmendmentResolutionReservedError",
                        format!(
                            "{wid_repr}: amendment seq {seq_text}'s resolution is reserved by \
                             the open plan-approval transaction in {}, whose commit is awaiting \
                             amend recovery (6a1) -- wait for it to finish, or resume it there",
                            probe_str(r, "path")?
                        ),
                        Some(obj(vec![
                            ("seq", seq_value.clone()),
                            ("resolver_worktree", sv(&probe_str(r, "path")?)),
                            ("reserved", reserved),
                            ("visible", digests_json),
                        ])),
                    ));
                }
                return Err(refusal(
                    "AmendmentResolutionConflictError",
                    format!(
                        "{wid_repr}: amendment seq {seq_text} is reserved for resolution {}, but \
                         a different resolution is committed ({}) -- discard the unreserved \
                         approval and merge the recorded one",
                        py_str_value(&reserved),
                        repr_dict(&digests)
                    ),
                    Some(obj(vec![
                        ("seq", seq_value.clone()),
                        ("reserved", reserved),
                        ("visible", digests_json),
                    ])),
                ));
            }
            if is_status(AMENDMENT_WITNESS_OPEN) {
                // Step 2.
                let (verdict, detail) =
                    open_witness_liveness(git, repo_root, work_item_id, &witness, &probe)?;
                if verdict == "orphan" {
                    witness = d::rollback_witness(git, temp, repo_root, work_item_id, &witness)?;
                    continue;
                }
                if side_resolution_or_advance {
                    return Ok((witness, probe));
                }
                let mut evidence = Map::new();
                evidence.insert("seq".into(), seq_value.clone());
                evidence.insert(
                    "requester_worktree".into(),
                    get_v(&witness, "requester_worktree_root")?,
                );
                evidence.insert(
                    "requester_branch".into(),
                    get_v(&witness, "requester_branch")?,
                );
                evidence.insert("holder".into(), sv(&detail));
                evidence.insert("skipped_worktrees".into(), skipped_of(&probe)?);
                let mut message = format!(
                    "{wid_repr}: amendment seq {seq_text} is open (requested from worktree {}, \
                     branch {}): {detail} -- {}",
                    repr_get(&witness, "requester_worktree_root")?,
                    repr_get(&witness, "requester_branch")?,
                    if side == LIFECYCLE_SIDE_CLAIM {
                        "a checkpoint cannot start until it is resolved"
                    } else {
                        "a second amendment request would fork amendment_history"
                    }
                );
                if verdict == "undecidable" {
                    let literal = amendment_witness_clear_literal(
                        &sv(work_item_id),
                        &sv(&b::witness_sha256(git, repo_root, work_item_id)?),
                    );
                    message.push_str(&format!(
                        "; if that amendment was abandoned, clear the witness with the literal {}",
                        py_repr_str(&literal)
                    ));
                    evidence.insert("literal".into(), sv(&literal));
                }
                let skipped = skipped_of(&probe)?;
                if py_truthy(&skipped) {
                    message.push_str(&format!(
                        " (unprobeable worktrees: {})",
                        py_repr_value(&skipped)
                    ));
                }
                return Err(refusal(
                    "AmendmentInFlightError",
                    message,
                    Some(Value::Object(evidence)),
                ));
            }
            // Step 2a: RESOLVING, no resolution visible.
            let reservation = py_subscript(&witness, "resolution_reservation")?.clone();
            if side_resolution_or_advance {
                if let Some(journal) = journal {
                    let token = py_subscript(&reservation, "journal_owner_token")?;
                    let tokens = journal_tokens(journal)?;
                    if tokens.iter().any(|t| py_eq(t, token)) {
                        return Ok((witness, probe));
                    }
                }
            }
            let (elsewhere, unreadable_elsewhere) =
                resolution_visible_anywhere(git, repo_root, work_item_id, &witness, &probe)?;
            for u in unreadable_elsewhere {
                if !unreadable.contains(&u) {
                    unreadable.push(u);
                }
            }
            if !elsewhere.is_empty() {
                let reserved = py_subscript(&reservation, "resolution_projection_sha256")?.clone();
                let mut matching: Option<usize> = None;
                for (i, v) in elsewhere.iter().enumerate() {
                    let sha = amendment_resolution_projection_sha256(&v.1)?;
                    if matching.is_none() && py_eq(&sv(&sha), &reserved) {
                        matching = Some(i);
                    }
                }
                if let Some(i) = matching {
                    witness = advance(git, temp, repo_root, work_item_id, &witness, &elsewhere[i])?;
                    continue;
                }
                let mut digests: Vec<(String, String)> = Vec::new();
                for v in &elsewhere {
                    dict_put(
                        &mut digests,
                        py_repr_str(&v.0),
                        py_repr_str(&amendment_resolution_projection_sha256(&v.1)?),
                    );
                }
                let digests_json = digests_value(
                    &elsewhere
                        .iter()
                        .map(|v| (v.0.clone(), v.1.clone()))
                        .collect::<Vec<_>>(),
                )?;
                return Err(refusal(
                    "AmendmentResolutionConflictError",
                    format!(
                        "{wid_repr}: amendment seq {seq_text} is reserved for resolution {}, but \
                         a different resolution is committed ({})",
                        py_str_value(&reserved),
                        repr_dict(&digests)
                    ),
                    Some(obj(vec![
                        ("seq", seq_value.clone()),
                        ("reserved", reserved),
                        ("visible", digests_json),
                    ])),
                ));
            }
            let (mut verdict, mut detail) = c::reservation_liveness(git, &witness, &probe)?;
            if verdict == "orphan" && !unreadable.is_empty() {
                verdict = "undecidable".into();
                detail = format!(
                    "a worktree's committed state cannot be read, so no resolution of this seq \
                     can be ruled out: {}",
                    unreadable.join("; ")
                );
            }
            if verdict == "orphan" {
                witness = d::rollback_witness(git, temp, repo_root, work_item_id, &witness)?;
                continue;
            }
            if side == LIFECYCLE_SIDE_ADVANCE && journal.is_none() {
                return Ok((witness, probe));
            }
            let mut evidence = Map::new();
            evidence.insert("seq".into(), seq_value.clone());
            evidence.insert(
                "resolver_worktree".into(),
                py_subscript(&reservation, "resolver_worktree_root")?.clone(),
            );
            evidence.insert(
                "resolver_branch".into(),
                get_v(&reservation, "resolver_branch")?,
            );
            evidence.insert(
                "approved_review_content_id".into(),
                py_subscript(&reservation, "approved_review_content_id")?.clone(),
            );
            evidence.insert(
                "reserved_at".into(),
                py_subscript(&reservation, "reserved_at")?.clone(),
            );
            evidence.insert("holder".into(), sv(&detail));
            if verdict == "undecidable" {
                evidence.insert(
                    "literal".into(),
                    sv(&amendment_resolution_clear_literal(
                        &sv(work_item_id),
                        &sv(&b::witness_sha256(git, repo_root, work_item_id)?),
                    )),
                );
            }
            let suffix = match evidence.get("literal") {
                Some(l) => format!(
                    "; if that approval was abandoned, clear the reservation with the literal {}",
                    py_repr_value(l)
                ),
                None => String::new(),
            };
            let root_repr = repr_get(&reservation, "resolver_worktree_root")?;
            let branch_repr = repr_get(&reservation, "resolver_branch")?;
            let approved = py_str_value(py_subscript(&reservation, "approved_review_content_id")?);
            let reserved_at = py_str_value(py_subscript(&reservation, "reserved_at")?);
            if side_resolution_or_advance {
                return Err(refusal(
                    "AmendmentResolutionReservedError",
                    format!(
                        "{wid_repr}: amendment seq {seq_text}'s resolution is reserved by \
                         worktree {root_repr} (branch {branch_repr}) for approved \
                         review_content_id {approved} at {reserved_at}: {detail}{suffix}"
                    ),
                    Some(Value::Object(evidence)),
                ));
            }
            return Err(refusal(
                "AmendmentInFlightError",
                format!(
                    "{wid_repr}: amendment seq {seq_text} is still unresolved -- its resolution \
                     is reserved by worktree {root_repr} (branch {branch_repr}): \
                     {detail}{suffix}"
                ),
                Some(Value::Object(evidence)),
            ));
        }
        if is_status(AMENDMENT_WITNESS_RESOLVED) {
            // Step 3.
            let recorded = py_subscript(&witness, "resolution_projection_sha256")?.clone();
            if !shows_resolved(head_view.as_ref(), seq)? {
                return Err(refusal(
                    "StaleLifecycleStateError",
                    format!(
                        "{wid_repr}: amendment seq {seq_text} is resolved in this repository \
                         (resolution {}, commit {}) but this worktree's HEAD does not show it -- \
                         merge the resolved amendment first",
                        py_str_value(&recorded),
                        repr_get(&witness, "resolved_commit")?
                    ),
                    Some(obj(vec![
                        ("seq", seq_value.clone()),
                        ("resolved_commit", get_v(&witness, "resolved_commit")?),
                        ("recorded", recorded),
                    ])),
                ));
            }
            let actual = amendment_resolution_projection_sha256(
                entry(head_view.as_ref(), seq).expect("a resolved entry exists"),
            )?;
            if !py_eq(&sv(&actual), &recorded) {
                return Err(refusal(
                    "AmendmentResolutionConflictError",
                    format!(
                        "{wid_repr}: this worktree's HEAD carries a different resolution of \
                         amendment seq {seq_text} ({actual}) than the one recorded \
                         repository-wide ({}) -- discard the divergent approval on this branch \
                         and merge the recorded one",
                        py_str_value(&recorded)
                    ),
                    Some(obj(vec![
                        ("seq", seq_value.clone()),
                        ("recorded", recorded),
                        ("divergent", sv(&actual)),
                    ])),
                ));
            }
            return Ok((witness, probe));
        }
        // Step 4: NONE.
        return Ok((witness, probe));
    }
    Err(refusal(
        "AmendmentWitnessUnavailableError",
        format!(
            "{}: the amendment witness did not settle -- refusing (INV-3)",
            py_repr_str(work_item_id)
        ),
        None,
    ))
}

/// `{src: resolution digest}` as the evidence object (a dict keeps one value per source).
fn digests_value(items: &[(String, Value)]) -> R<Value> {
    let mut m = Map::new();
    for (src, e) in items {
        m.insert(src.clone(), sv(&amendment_resolution_projection_sha256(e)?));
    }
    Ok(Value::Object(m))
}

/// `_enforce_claim_lifecycle(repo_root, work_item_id)` (workflow_state.py:9008): the claim side's
/// witness check, run under (9) before the side's own checks.
pub fn enforce_claim_lifecycle(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
) -> R<()> {
    evaluate_lifecycle(
        git,
        temp,
        repo_root,
        work_item_id,
        LIFECYCLE_SIDE_CLAIM,
        None,
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// The entry points of the amendment lifecycle.
// ---------------------------------------------------------------------------

fn held_error(work_item_id: &str, seq: usize, witness: &Option<Value>, digest: &str) -> R<Error> {
    let shown = match witness {
        None => "None".to_owned(),
        Some(w) => format!(
            "({}, {})",
            repr_get(w, "status")
                .or_else(|_| Ok::<_, Error>(py_repr_value(py_subscript(w, "status")?)))?,
            py_str_value(py_subscript(w, "amendment_seq")?)
        ),
    };
    let status = match witness {
        None => Value::Null,
        Some(w) => py_subscript(w, "status")?.clone(),
    };
    Ok(refusal(
        "AmendmentResolutionHeldError",
        format!(
            "{}: this transaction does not hold the resolution of amendment seq {seq} (witness: \
             {shown}) -- 6a1 stops: no amend, HEAD and the journal are left as found",
            py_repr_str(work_item_id)
        ),
        Some(obj(vec![
            ("seq", Value::from(seq)),
            ("pinned", sv(digest)),
            ("witness_status", status),
        ])),
    ))
}

/// `reserve_amendment_resolution(repo_root, work_item_id, journal, *, now)`
/// (workflow_state.py:9035): `/approve-review plan` step 4d: reserve this transaction's
/// resolution of the open amendment, repository-globally, before any commit exists (INV-10).
/// Returns the witness, or `None` for an item with no open amendment.
pub fn reserve_amendment_resolution(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id_value: &Value,
    journal: &Value,
    now: &str,
) -> R<Option<Value>> {
    let Some((seq, _entry_n, digest)) = pinned_resolution(journal)? else {
        return Ok(None);
    };
    let seq = seq as i64;
    let work_item_id = b::encode_arg(work_item_id_value)?;
    c::lifecycle_lock(git, repo_root, work_item_id, || {
        let (witness, _probe) = evaluate_lifecycle(
            git,
            temp,
            repo_root,
            work_item_id,
            LIFECYCLE_SIDE_RESOLUTION,
            Some(journal),
        )?;
        let working = working_view(&path_text(repo_root), work_item_id)?;
        let working_history = history(working.as_ref());
        let last = working_history.last();
        let status = py_subscript(&witness, "status")?.clone();
        let is_status = |name: &str| matches!(&status, Value::String(s) if s == name);
        let witness_seq = py_subscript(&witness, "amendment_seq")?.clone();
        let stale = if let (true, Some(last)) = (
            (is_status(AMENDMENT_WITNESS_OPEN) || is_status(AMENDMENT_WITNESS_RESOLVING))
                && py_eq(&witness_seq, &Value::from(seq))
                && working_history.len() as i64 == seq,
            last,
        ) {
            !get_v(last, "resolved_at_plan_revision")?.is_null()
                || !py_eq(
                    &sv(&amendment_request_projection_sha256(last)?),
                    py_subscript(&witness, "request_projection_sha256")?,
                )
        } else {
            true
        };
        if stale {
            let unrecorded =
                if is_status(AMENDMENT_WITNESS_NONE) || is_status(AMENDMENT_WITNESS_RESOLVED) {
                    unrecorded_local_amendment(&path_text(repo_root), &sv(work_item_id), &witness)?
                } else {
                    None
                };
            let evidence = Some(obj(vec![
                ("seq", Value::from(seq)),
                ("witness_status", status.clone()),
                ("witness_seq", witness_seq.clone()),
            ]));
            if let Some(unrecorded) = unrecorded {
                return Err(refusal(
                    "StaleLifecycleStateError",
                    format!("{}: {unrecorded}", py_repr_str(work_item_id)),
                    evidence,
                ));
            }
            let last_state = match last {
                None => "absent",
                Some(l) => {
                    if !get_v(l, "resolved_at_plan_revision")?.is_null() {
                        "resolved"
                    } else {
                        "a different request"
                    }
                }
            };
            return Err(refusal(
                "StaleLifecycleStateError",
                format!(
                    "{}: this approval would resolve amendment seq {seq}, but the witness is {} \
                     at seq {} and this worktree's last amendment entry is {last_state} -- merge \
                     the resolved amendment first",
                    py_repr_str(work_item_id),
                    py_str_value(&status),
                    py_str_value(&witness_seq),
                ),
                evidence,
            ));
        }
        if is_status(AMENDMENT_WITNESS_RESOLVING) {
            let reservation = py_subscript(&witness, "resolution_reservation")?;
            let reserved_digest = py_subscript(reservation, "resolution_projection_sha256")?;
            if !py_eq(reserved_digest, &sv(&digest))
                || !py_eq(
                    py_subscript(reservation, "approved_review_content_id")?,
                    py_subscript(journal, "expected_review_content_id")?,
                )
            {
                return Err(refusal(
                    "AmendmentWitnessUnavailableError",
                    format!(
                        "{}: this transaction's reservation of amendment seq {seq} records \
                         resolution {}, but its pinned post-state resolves to {digest} -- the \
                         witness and the journal disagree; refusing (INV-3)",
                        py_repr_str(work_item_id),
                        py_str_value(reserved_digest)
                    ),
                    Some(obj(vec![
                        ("seq", Value::from(seq)),
                        ("reserved", reserved_digest.clone()),
                        ("pinned", sv(&digest)),
                    ])),
                ));
            }
            return Ok(Some(witness));
        }
        let here = b::here_identity(git, repo_root)?;
        let mut reserved = match &witness {
            Value::Object(m) => m.clone(),
            _ => Map::new(),
        };
        let reservation = obj(vec![
            (
                "journal_owner_token",
                py_subscript(journal, "owner_token")?.clone(),
            ),
            (
                "resolver_worktree_root",
                py_subscript(&here, "root")?.clone(),
            ),
            (
                "resolver_worktree_git_dir",
                py_subscript(&here, "git_dir")?.clone(),
            ),
            ("resolver_branch", py_subscript(&here, "branch")?.clone()),
            (
                "pre_procedure_head",
                py_subscript(journal, "pre_procedure_head")?.clone(),
            ),
            (
                "approved_review_content_id",
                py_subscript(journal, "expected_review_content_id")?.clone(),
            ),
            ("resolution_projection_sha256", sv(&digest)),
            ("reserved_at", sv(now)),
        ]);
        reserved.insert("status".into(), sv(AMENDMENT_WITNESS_RESOLVING));
        reserved.insert("resolution_reservation".into(), reservation);
        reserved.insert("previous".into(), witness.clone());
        let reserved = Value::Object(reserved);
        d::publish_amendment_witness(git, temp, repo_root, work_item_id, &reserved)?;
        Ok(Some(reserved))
    })
}

/// `assert_amendment_resolution_held(repo_root, work_item_id, journal)`
/// (workflow_state.py:9109): 6a1 amend recovery's precondition. Takes (9) alone, runs no
/// predicate list and never writes the witness. Returns the proof the `amend_recovery` staging
/// mode requires.
pub fn assert_amendment_resolution_held(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id_value: &Value,
    journal: &Value,
) -> R<Value> {
    let pinned = pinned_resolution(journal)?;
    let mut proof = obj(vec![
        ("work_item_id", work_item_id_value.clone()),
        ("owner_token", py_subscript(journal, "owner_token")?.clone()),
        ("seq", Value::Null),
        ("resolution_projection_sha256", Value::Null),
    ]);
    let Some((seq, _entry_n, digest)) = pinned else {
        return Ok(proof);
    };
    // `.encode()` of the path builders: the first use of the id that is not a `str`
    let work_item_id = b::encode_arg(work_item_id_value)?;
    let witness = c::lifecycle_lock(git, repo_root, work_item_id, || {
        d::read_amendment_witness(git, repo_root, work_item_id)
    })?;
    let mut held = false;
    if let Some(w) = &witness {
        if py_eq(py_subscript(w, "amendment_seq")?, &Value::from(seq)) {
            let status = py_subscript(w, "status")?;
            if matches!(status, Value::String(s) if s == AMENDMENT_WITNESS_RESOLVING) {
                let reservation = py_subscript(w, "resolution_reservation")?;
                let token = py_subscript(reservation, "journal_owner_token")?;
                held = journal_tokens(journal)?.iter().any(|t| py_eq(t, token))
                    && py_eq(
                        py_subscript(reservation, "resolution_projection_sha256")?,
                        &sv(&digest),
                    )
                    && py_eq(
                        py_subscript(reservation, "approved_review_content_id")?,
                        py_subscript(journal, "expected_review_content_id")?,
                    );
            } else if matches!(status, Value::String(s) if s == AMENDMENT_WITNESS_RESOLVED) {
                held = py_eq(
                    py_subscript(w, "resolution_projection_sha256")?,
                    &sv(&digest),
                );
            }
        }
    }
    if !held {
        return Err(held_error(work_item_id, seq, &witness, &digest)?);
    }
    if let Value::Object(m) = &mut proof {
        m.insert("seq".into(), Value::from(seq));
        m.insert("resolution_projection_sha256".into(), sv(&digest));
    }
    Ok(proof)
}

/// `advance_amendment_witness(repo_root, work_item_id, *, journal=None, commit=None)`
/// (workflow_state.py:9148): the advance between 6c and 6d (and every self-heal). `{}` for a
/// journal with no open amendment. `commit` is `str | None`.
pub fn advance_amendment_witness(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id_value: &Value,
    journal: Option<&Value>,
    commit: Option<&str>,
) -> R<Value> {
    let pinned = match journal {
        Some(j) => pinned_resolution(j)?,
        None => None,
    };
    if journal.is_some() && pinned.is_none() {
        return Ok(Value::Object(Map::new()));
    }
    let work_item_id = b::encode_arg(work_item_id_value)?;
    c::lifecycle_lock(git, repo_root, work_item_id, || {
        let (witness, _probe) = evaluate_lifecycle(
            git,
            temp,
            repo_root,
            work_item_id,
            LIFECYCLE_SIDE_ADVANCE,
            journal,
        )?;
        let Some((seq, _entry_n, digest)) = &pinned else {
            return Ok(witness);
        };
        let status = py_subscript(&witness, "status")?.clone();
        if !matches!(&status, Value::String(s) if s == AMENDMENT_WITNESS_RESOLVED)
            || !py_eq(py_subscript(&witness, "amendment_seq")?, &Value::from(*seq))
            || !py_eq(
                py_subscript(&witness, "resolution_projection_sha256")?,
                &sv(digest),
            )
        {
            return Err(refusal(
                "AmendmentResolutionHeldError",
                format!(
                    "{}: after the approval commit, the witness is {} at seq {} rather than \
                     RESOLVED with this transaction's resolution {digest} -- the journal stays \
                     open",
                    py_repr_str(work_item_id),
                    py_str_value(&status),
                    py_str_value(py_subscript(&witness, "amendment_seq")?),
                ),
                Some(obj(vec![
                    ("seq", Value::from(*seq)),
                    ("pinned", sv(digest)),
                    ("witness_status", status),
                ])),
            ));
        }
        if let Some(commit) = commit {
            if !py_eq(&get_v(&witness, "resolved_commit")?, &sv(commit)) {
                let mut copy = match &witness {
                    Value::Object(m) => m.clone(),
                    _ => Map::new(),
                };
                copy.insert("resolved_commit".into(), sv(commit));
                let copy = Value::Object(copy);
                d::publish_amendment_witness(git, temp, repo_root, work_item_id, &copy)?;
                return Ok(copy);
            }
        }
        Ok(witness)
    })
}

/// `release_amendment_resolution(repo_root, work_item_id, journal_tokens)`
/// (workflow_state.py:9182): after step 6b's rollback, rewrite a `RESOLVING` witness reserved by
/// one of `journal_tokens` back to its `previous` (`OPEN`), unless the resolver's `HEAD` or the
/// resolver branch's tip shows a resolution of seq N. `journal_tokens` is the list of tokens the
/// caller captured (any JSON value is read as Python would).
pub fn release_amendment_resolution(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    journal_tokens: &Value,
) -> R<Option<Value>> {
    c::lifecycle_lock(git, repo_root, work_item_id, || {
        let witness = d::read_amendment_witness(git, repo_root, work_item_id)?;
        let Some(witness) = witness else {
            return Ok(None);
        };
        if !matches!(py_subscript(&witness, "status")?, Value::String(s) if s == AMENDMENT_WITNESS_RESOLVING)
        {
            return Ok(Some(witness));
        }
        let reservation = py_subscript(&witness, "resolution_reservation")?;
        let token = py_subscript(reservation, "journal_owner_token")?;
        let tokens = PySet::of(&py_iter(journal_tokens)?)?;
        if !tokens.contains(token)? {
            return Ok(Some(witness));
        }
        let seq = seq_of(py_subscript(&witness, "amendment_seq")?)?;
        let resolver_root = py_subscript(reservation, "resolver_worktree_root")?;
        let resolver_root = match resolver_root {
            Value::String(s) => s.clone(),
            other => {
                return Err(Error::builtin(
                    "TypeError",
                    format!(
                        "argument should be a str or an os.PathLike object where __fspath__ \
                         returns a str, not '{}'",
                        py_type_name(other)
                    ),
                ))
            }
        };
        if py_is_dir(Path::new(&resolver_root))
            && shows_resolved(
                committed_view(git, Path::new(&resolver_root), "HEAD", work_item_id)?.as_ref(),
                seq,
            )?
        {
            return Ok(Some(witness));
        }
        let branch = get_v(reservation, "resolver_branch")?;
        if !branch.is_null() {
            let tip = t::rev_sha(
                git,
                repo_root,
                &format!("refs/heads/{}", py_str_value(&branch)),
            )?;
            if let Some(tip) = tip.filter(|t| !t.is_empty()) {
                if shows_resolved(
                    committed_view(git, repo_root, &tip, work_item_id)?.as_ref(),
                    seq,
                )? {
                    return Ok(Some(witness));
                }
            }
        }
        Ok(Some(d::rollback_witness(
            git,
            temp,
            repo_root,
            work_item_id,
            &witness,
        )?))
    })
}

/// Which literal the shared body of `_clear_witness` quotes (`literal_fn`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Clear {
    /// `amendment_witness_clear_literal`.
    Witness,
    /// `amendment_resolution_clear_literal`.
    Resolution,
}

/// `_clear_witness(repo_root, work_item_id, *, user_authorization, expected_status, literal_fn)`
/// (workflow_state.py:9213). `expected_status` `OPEN` runs the requester's orphan test, any other
/// the reservation's.
pub fn clear_witness(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    user_authorization: &Value,
    expected_status: &str,
    which: Clear,
) -> R<Value> {
    let literal_fn: fn(&Value, &Value) -> String = match which {
        Clear::Witness => amendment_witness_clear_literal,
        Clear::Resolution => amendment_resolution_clear_literal,
    };
    c::lifecycle_lock(git, repo_root, work_item_id, || {
        let raw = b::read_amendment_witness_bytes(git, repo_root, work_item_id)?;
        let witness = d::read_amendment_witness(git, repo_root, work_item_id)?;
        let witness = match witness {
            Some(w) if matches!(py_subscript(&w, "status")?, Value::String(s) if s == expected_status) => {
                w
            }
            other => {
                let shown = match &other {
                    None => "None".to_owned(),
                    Some(w) => py_str_value(py_subscript(w, "status")?),
                };
                return Err(refusal(
                    "AmendmentWitnessClearRefusedError",
                    format!(
                        "{}: the amendment witness is {shown}, not {expected_status} -- nothing \
                         to clear",
                        py_repr_str(work_item_id)
                    ),
                    None,
                ));
            }
        };
        let raw = raw.ok_or_else(|| {
            Error::builtin("TypeError", "object supporting the buffer API required")
        })?;
        let expected = literal_fn(&sv(work_item_id), &sv(&crate::git_state::sha256_hex(&raw)));
        if !py_eq(user_authorization, &sv(&expected)) {
            return Err(refusal(
                "AmendmentWitnessClearRefusedError",
                format!(
                    "clearing {}'s amendment witness requires the literal {}, bound to the exact \
                     witness bytes presented -- refusing on any other text",
                    py_repr_str(work_item_id),
                    py_repr_str(&expected)
                ),
                Some(obj(vec![("literal", sv(&expected))])),
            ));
        }
        let probe = b::probe_worktrees(git, repo_root)?;
        let (verdict, detail) = if expected_status == AMENDMENT_WITNESS_OPEN {
            open_witness_liveness(git, repo_root, work_item_id, &witness, &probe)?
        } else {
            let (found, _unreadable) =
                resolution_visible_anywhere(git, repo_root, work_item_id, &witness, &probe)?;
            if !found.is_empty() {
                (
                    "live".to_owned(),
                    "a resolution of this seq is committed".to_owned(),
                )
            } else {
                c::reservation_liveness(git, &witness, &probe)?
            }
        };
        if verdict == "live" {
            return Err(refusal(
                "AmendmentWitnessClearRefusedError",
                format!(
                    "{}: the witness is provably live ({detail}) -- refusing to clear it",
                    py_repr_str(work_item_id)
                ),
                None,
            ));
        }
        d::rollback_witness(git, temp, repo_root, work_item_id, &witness)
    })
}

/// `clear_amendment_witness(repo_root, work_item_id, *, user_authorization)`
/// (workflow_state.py:9245): the evidence-bound escape for an `OPEN` witness.
pub fn clear_amendment_witness(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    user_authorization: &Value,
) -> R<Value> {
    clear_witness(
        git,
        temp,
        repo_root,
        work_item_id,
        user_authorization,
        AMENDMENT_WITNESS_OPEN,
        Clear::Witness,
    )
}

/// `clear_amendment_resolution(repo_root, work_item_id, *, user_authorization)`
/// (workflow_state.py:9257): the evidence-bound escape for a `RESOLVING` witness.
pub fn clear_amendment_resolution(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    user_authorization: &Value,
) -> R<Value> {
    clear_witness(
        git,
        temp,
        repo_root,
        work_item_id,
        user_authorization,
        AMENDMENT_WITNESS_RESOLVING,
        Clear::Resolution,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dict_displays_keep_the_first_position_and_the_last_value() {
        let mut pairs = Vec::new();
        dict_put(&mut pairs, "'a'".into(), "1".into());
        dict_put(&mut pairs, "'b'".into(), "2".into());
        dict_put(&mut pairs, "'a'".into(), "3".into());
        assert_eq!(repr_dict(&pairs), "{'a': 3, 'b': 2}");
        assert_eq!(repr_dict(&[]), "{}");
        assert_eq!(repr_pair("p", "HEAD"), "('p', 'HEAD')");
    }

    #[test]
    fn a_seq_is_an_index_like_python_compares_it() {
        assert_eq!(seq_of(&json!(3)).unwrap(), 3);
        assert_eq!(seq_of(&json!(true)).unwrap(), 1);
        assert_eq!(seq_of(&json!(false)).unwrap(), 0);
        // beyond every history, either way
        assert_eq!(seq_of(&json!(10u64.pow(19))).unwrap(), i64::MAX);
        assert_eq!(seq_of(&json!(-(10i128.pow(25)))).unwrap(), i64::MIN);
        let e = seq_of(&json!("1")).unwrap_err();
        assert_eq!(
            e.message(),
            "'>=' not supported between instances of 'str' and 'int'"
        );
    }

    #[test]
    fn a_tuple_holding_a_list_or_a_dict_is_unhashable() {
        assert!(hash_tuple_check(&json!(null)).is_ok());
        assert!(hash_tuple_check(&json!("b")).is_ok());
        assert!(hash_tuple_check(&json!(5)).is_ok());
        for (v, t) in [(json!([1]), "list"), (json!({"a": 1}), "dict")] {
            assert_eq!(
                hash_tuple_check(&v).unwrap_err().message(),
                format!("cannot use 'tuple' as a set element (unhashable type: '{t}')")
            );
        }
    }

    #[test]
    fn a_set_of_values_counts_one_per_python_key() {
        assert_eq!(
            distinct_count(&[json!(1), json!(true), json!("1")]).unwrap(),
            2
        );
        assert_eq!(distinct_count(&[]).unwrap(), 0);
        assert_eq!(
            distinct_count(&[json!(["x"])]).unwrap_err().message(),
            "cannot use 'list' as a set element (unhashable type: 'list')"
        );
    }

    #[test]
    fn an_item_view_round_trips_through_its_dict() {
        let view = ItemView {
            history: vec![json!({"requested_at": "t"})],
            amendment_base_commit: json!("b0"),
            state_revision: json!(4),
        };
        assert_eq!(view_of(Some(view.to_value())), Some(view));
        assert_eq!(view_of(None), None);
    }

    #[test]
    fn a_probed_worktree_path_must_be_a_string() {
        let record = json!({"path": "/p", "branch": null});
        assert_eq!(probe_str(&record, "path").unwrap(), "/p");
        assert!(probe_str(&record, "branch").is_err());
        assert_eq!(
            probe_str(&record, "missing").unwrap_err().class_name(),
            "KeyError"
        );
    }

    #[test]
    fn a_refusal_without_evidence_carries_an_empty_dict() {
        let e = refusal("AmendmentInFlightError", "m".into(), None);
        match e {
            Error::Workflow(w) => {
                assert!(
                    matches!(w.attr("evidence"), Some(crate::errors::Attr::Json(v)) if v == &json!({}))
                )
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_digests_of_the_visible_resolutions_are_keyed_by_source() {
        let entry = json!({"requested_at": "t", "resolved_at_plan_revision": 3, "reconciliation_outcome": "ok", "resolved_review_content_id": "rc"});
        let shown =
            digests_value(&[("a".into(), entry.clone()), ("a".into(), entry.clone())]).unwrap();
        assert_eq!(shown.as_object().unwrap().len(), 1);
        let open = json!({"requested_at": "t", "resolved_at_plan_revision": null});
        assert!(digests_value(&[("a".into(), open)]).is_err());
    }
}
