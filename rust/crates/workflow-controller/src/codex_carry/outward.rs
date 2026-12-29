//! The way back: every check after the worker has ended, then the writes into the managed repository.

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::path::Path;

use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{path_text, py_is_dir, py_join, read_bytes};
use workflow_core::pyfmt::py_repr_str;
use workflow_platform::process::Interrupts;

use super::block::{
    advance, elements, get, is_text, items, paths, recorded_clone, sorted_elements, type_error,
    DONE, OUT,
};
use super::member::{
    digest, entries, managed_digests, member_refused, read_member, reads_as_a_byte,
};
use super::{
    document, entry_digest, head, optional, refused, refused_with, sorted, string, strings,
    with_runners, CarrySet, CarryStop, Cause, Persist, Result, Runners, Steps, STATE_PATH,
};
use crate::codex_worker_sandbox::{check_guard, check_nested, guard_digest_like, WorkerLayout};
use crate::gitrepo::{self, Runner};
use crate::protocol::Digests;
use crate::review::ReviewError;
use crate::review_recorder::{self, Stage};
use crate::runtime::{evidence, raw_text, write_carried_file, write_json, Raised};
use crate::usage::index;
use crate::value::Value;
use crate::workflow_contract::QueryError;

/// One member to write into the managed repository. The digest and the mode are recorded values when they
/// come from a block.
#[derive(Clone, Debug, PartialEq)]
pub struct Write {
    pub rel: String,
    pub sha256: Value,
    pub mode: Value,
}

/// The work item's entry in the state file that went in, and the worker's.
#[derive(Clone, Debug, PartialEq)]
pub struct StateEntry {
    pub before: Value,
    pub after: Value,
}

/// What to write: the changed members, and the entry when the worker changed the state file.
#[derive(Clone, Debug, PartialEq)]
pub struct OutPlan {
    pub writes: Vec<Write>,
    pub state: Option<StateEntry>,
}

/// What [`write_out`] wrote.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Outcome {
    pub written: Vec<String>,
    pub state_written: bool,
}

pub(super) fn clone_gone(layout: &WorkerLayout, block: &Value, root: &Path) -> CarryStop {
    let missing = match not_written(block, root) {
        Ok(missing) => missing,
        Err(stop) => return stop,
    };
    let evidence = vec![
        ("clone", string(path_text(&layout.worktree()))),
        ("not_written", strings(&missing)),
    ];
    let message = "the clone is gone before the carry out finished";
    refused(Cause::CloneGone, message, evidence)
}

/// The work item's entry in the managed state file, `None` when it cannot be read.
pub fn managed_entry(root: &Path, work_item_id: &str) -> Result<Value> {
    let state = match read_member(root, STATE_PATH) {
        Ok(Some(state)) => state,
        Ok(None) | Err(CarryStop::Refused(_)) => return Ok(Value::None),
        Err(CarryStop::Raised(error)) if error.is_a("OSError") || error.is_a("ValueError") => {
            return Ok(Value::None)
        }
        Err(stop) => return Err(stop),
    };
    let entry = document(&state.data).and_then(|state| {
        let entry = index(index(&state, "work_items")?, work_item_id)?;
        Ok(entry.clone())
    });
    Ok(entry.unwrap_or(Value::None))
}

/// The members of the recorded writes that the managed repository does not hold yet, sorted. The state
/// file is one of them when the managed entry is not the worker's.
pub fn not_written(block: &Value, root: &Path) -> Result<Vec<String>> {
    let mut missing = Vec::new();
    let after = get(block, "state_after_sha256")?;
    if get(block, "state")?.truthy() && *after != Value::None {
        let entry = match index(block, "work_item_id")? {
            Value::Str(work_item_id) => managed_entry(root, work_item_id)?,
            _ => Value::None,
        };
        if string(entry_digest(&entry)?) != *after {
            missing.push(STATE_PATH.to_owned());
        }
    }
    let writes = get(block, "writes")?;
    let writes = if writes.truthy() { items(writes)? } else { &[] };
    for (rel, write) in writes {
        let is = match digest(root, rel) {
            Err(CarryStop::Refused(_)) => Value::None,
            other => other?,
        };
        if is != *index(write, "sha256")? {
            missing.push(rel.clone());
        }
    }
    Ok(sorted(&missing))
}

/// Every file under the clone's item root that is not generated, with whether it is a regular one.
/// A generated folder is not entered.
fn clone_files(clone: &Path, set: &CarrySet) -> Result<Vec<(String, std::ffi::OsString, bool)>> {
    let base = py_join(clone, set.item_root.as_ref());
    let mut found = Vec::new();
    let mut pending = vec![std::ffi::OsString::new()];
    while let Some(folder) = pending.pop() {
        let children = match entries(&py_join(&base, folder.as_ref())) {
            Err(error) if error.is_a("FileNotFoundError") => continue,
            children => children?,
        };
        for (name, kind) in children {
            let mut rel = folder.clone();
            if !rel.is_empty() {
                rel.push("/");
            }
            rel.push(name);
            let shown = raw_text(rel.as_ref());
            if set.is_derived(&shown) {
                continue;
            }
            if kind.is_dir() {
                pending.push(rel);
            } else {
                found.push((shown, rel, kind.is_file()));
            }
        }
    }
    Ok(found)
}

/// Checks what the worker left, in this order: the `.git` of the clone, that no other repository is in it,
/// its commits and refs (plan role), its intent-to-add paths, that nothing outside the set differs, that
/// every changed member may come back and none is gone, and that the managed members and the work item's
/// entry are still the recorded ones. Nothing is written.
pub fn check_out(
    root: &Path,
    layout: &WorkerLayout,
    set: &CarrySet,
    block: &Value,
    interrupts: &Interrupts,
) -> Result<OutPlan> {
    with_runners(&layout.base(), |runners| {
        check_out_with(root, layout, set, block, runners, interrupts)
    })
}

/// [`check_out`] with the runs of its Git commands as an argument.
pub fn check_out_with(
    root: &Path,
    layout: &WorkerLayout,
    set: &CarrySet,
    block: &Value,
    runners: &Runners,
    interrupts: &Interrupts,
) -> Result<OutPlan> {
    let clone = recorded_clone(block)?;
    if !py_is_dir(&py_join(&clone.path, ".git".as_ref())) {
        return Err(clone_gone(layout, block, root));
    }
    let checked = check(root, layout, set, block, runners, Steps(interrupts));
    checked.map_err(|stop| {
        stop.or_refused(|error| {
            let message = format!("the clone could not be read: {}", error.message);
            refused_with(Cause::CloneGitChanged, message, error.evidence)
        })
    })
}

fn check(
    root: &Path,
    layout: &WorkerLayout,
    set: &CarrySet,
    block: &Value,
    runners: &Runners,
    steps: Steps,
) -> Result<OutPlan> {
    let recorded = recorded_clone(block)?;
    let clone = &recorded.path;
    // Before the first command in the clone.
    check_git(clone, recorded.guard)?;
    check_alone(clone)?;
    let in_clone = |argv: &[OsString]| gitrepo::run_in_clone(runners.quiet, argv);
    let in_clone = &in_clone;
    let quiet: Option<&Runner> = Some(in_clone);
    if set.stage == Stage::Plan {
        check_commits(clone, index(block, "clone")?, in_clone, steps)?;
    }
    let added = steps.run(|| gitrepo::intent_to_add_paths(clone, quiet, true))?;
    let expected = Value::List(sorted_elements(index(block, "intent_to_add")?)?);
    if strings(&added) != expected {
        let message = "the clone's intent-to-add set is not the carried-in one";
        let evidence = vec![("intent_to_add", strings(&added)), ("expected", expected)];
        return Err(refused(Cause::IndexChanged, message, evidence));
    }
    let unwatched = steps.run(|| gitrepo::unwatched_paths(clone, quiet))?;
    if !unwatched.is_empty() {
        let unwatched: Vec<String> = unwatched
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let first = head(&unwatched);
        let message = "the clone's index does not watch every tracked path";
        let evidence = vec![
            ("paths", strings(&first)),
            ("count", Value::int(unwatched.len() as i64)),
        ];
        return Err(refused(Cause::IndexChanged, message, evidence));
    }
    let digests = index(block, "in_digests")?;
    check_outside(clone, set, digests, in_clone, steps)?;
    let mut writes = Vec::new();
    let mut worker_state = None;
    for rel in set.members() {
        let was = |digests| get(digests, rel);
        let Some(member) = read_member(clone, rel)? else {
            if *was(digests)? != Value::None {
                let message = "a carried member is gone from the clone";
                return Err(member_refused("absent", rel.as_ref(), message, None));
            }
            continue;
        };
        let digest = string(sha256_hex(&member.data));
        if digest == *was(digests)? {
            continue;
        }
        if rel == STATE_PATH {
            worker_state = Some(member.data);
        } else {
            let mode = if member.mode & 0o100 != 0 {
                0o755
            } else {
                0o644
            };
            writes.push(Write {
                rel: rel.to_owned(),
                sha256: digest,
                mode: Value::int(mode),
            });
        }
    }
    check_managed(root, set, block)?;
    let managed_added =
        steps.run(|| gitrepo::intent_to_add_paths(root, Some(runners.quiet), true))?;
    if strings(&managed_added) != expected {
        let message = "the managed intent-to-add set changed while the worker ran";
        return Err(refused(Cause::ManagedChanged, message, Vec::new()));
    }
    let work_item_id = string(set.work_item_id.as_str());
    let state = worker_state
        .map(|data| state_payload(layout, block, &data, &work_item_id))
        .transpose()?;
    check_state_entry(root, set, block, state.as_ref())?;
    Ok(OutPlan { writes, state })
}

/// Refuses a commit or a ref that the clone did not have.
fn check_commits(clone: &Path, recorded: &Value, runner: &Runner, steps: Steps) -> Result<()> {
    let quiet = Some(runner);
    let head = steps.run(|| gitrepo::head_state(clone, quiet, true))?;
    let head = optional(head.commit);
    let refs = strings(&steps.run(|| gitrepo::clone_refs(clone, quiet))?);
    let expected = index(recorded, "head")?;
    if head == *expected && refs == *index(recorded, "refs")? {
        return Ok(());
    }
    let message = "the plan role's clone has a commit or a ref it did not have";
    let evidence = vec![
        ("head", head),
        ("expected_head", expected.clone()),
        ("refs", refs),
    ];
    Err(refused(Cause::UnexpectedCommit, message, evidence))
}

/// Refuses a `.git` of the clone that is not the recorded one.
fn check_git(clone: &Path, guard: &Value) -> Result<()> {
    get(guard, "workflow_metadata")?;
    let compared = guard_digest_like(clone, guard).map_err(CarryStop::from);
    let compared = compared.and_then(|now| {
        // The comparison itself takes a field that is missing for an empty one.
        if is_text(index(guard, "git")?, "dir") {
            items(index(guard, "roots")?)?;
            index(guard, "special")?;
            index(guard, "alternates")?;
            elements(index(guard, "entries")?)?;
        }
        Ok(check_guard(guard, &now)?)
    });
    match compared {
        Err(CarryStop::Raised(Raised::Refusal(error))) => {
            let message = format!("the clone's .git changed: {}", error.message);
            Err(refused_with(
                Cause::CloneGitChanged,
                message,
                error.evidence,
            ))
        }
        other => other,
    }
}

/// Refuses a clone with another repository in it, or with a folder that cannot be looked at.
fn check_alone(clone: &Path) -> Result<()> {
    check_nested(clone).map_err(|error| match error {
        ReviewError::Raised(Raised::Refusal(error)) => {
            let message = format!("the clone is not alone: {}", error.message);
            refused_with(Cause::CloneGitChanged, message, error.evidence)
        }
        ReviewError::Raised(error) if error.is_a("OSError") => {
            let message = format!("the clone could not be read: {error}");
            refused(Cause::CloneGitChanged, message, Vec::new())
        }
        error => error.into(),
    })
}

/// Refuses a change in the clone at a path that is neither a member of the set nor generated.
fn check_outside(
    clone: &Path,
    set: &CarrySet,
    digests: &Value,
    runner: &Runner,
    steps: Steps,
) -> Result<()> {
    let quiet = Some(runner);
    let changes = steps.run(|| gitrepo::tracked_change_paths(clone, quiet, true))?;
    let untracked = steps.run(|| gitrepo::untracked_files(clone, quiet, true))?;
    let dirty: BTreeSet<String> = changes.into_iter().chain(untracked).collect();
    let mut outside: Vec<String> = dirty
        .into_iter()
        .filter(|path| !set.is_named(path))
        .collect();
    let files = clone_files(clone, set)?;
    let below = |rel: &str| format!("{}/{rel}", set.item_root);
    for (shown, rel, is_regular) in &files {
        let full = below(shown);
        if set.is_out_member(&full) {
            continue;
        }
        let was = if *is_regular && !reads_as_a_byte(rel) {
            get(digests, &full)?
        } else {
            &Value::None
        };
        let is_same = *was != Value::None && {
            let mut path = std::ffi::OsString::from(below(""));
            path.push(rel);
            match digest(clone, path) {
                Err(CarryStop::Refused(_)) => false,
                is => is? == *was,
            }
        };
        if !is_same {
            outside.push(full);
        }
    }
    let present: BTreeSet<&str> = files.iter().map(|(shown, ..)| shown.as_str()).collect();
    for full in paths(digests)? {
        let Some(rel) = full.strip_prefix(&below("")) else {
            continue;
        };
        if !set.is_derived(rel) && !set.is_out_member(&full) && !present.contains(rel) {
            outside.push(full);
        }
    }
    if outside.is_empty() {
        return Ok(());
    }
    let first = head(&outside);
    let message = format!(
        "the clone differs from the carried-in state outside the carry set: {}",
        first.join(", ")
    );
    let evidence = vec![
        ("paths", strings(&first)),
        ("count", Value::int(outside.len() as i64)),
    ];
    Err(refused(Cause::OutOfSet, message, evidence))
}

/// Refuses a managed member that is not as recorded. The state file has a check of its own.
fn check_managed(root: &Path, set: &CarrySet, block: &Value) -> Result<()> {
    let without_state = |items: Vec<(String, Value)>| -> Vec<(String, Value)> {
        let items = items.into_iter();
        items.filter(|(rel, _)| rel != STATE_PATH).collect()
    };
    let managed = without_state(managed_digests(root, set)?);
    let recorded = index(block, "managed")?;
    let expected = without_state(items(recorded)?.to_vec());
    if Value::Dict(managed.clone()) == Value::Dict(expected) {
        return Ok(());
    }
    let is_moved =
        |(rel, digest): &&(String, Value)| digest != recorded.get(rel).unwrap_or(&Value::None);
    let moved = managed.iter().filter(is_moved);
    let moved: Vec<String> = moved.map(|(rel, _)| rel.clone()).collect();
    let moved = sorted(&moved);
    let message = format!(
        "the managed repository's members changed while the worker ran: {}",
        moved.join(", ")
    );
    let evidence = vec![("paths", strings(&moved))];
    Err(refused(Cause::ManagedChanged, message, evidence))
}

/// Refuses a managed entry of the work item that is neither the one that went in nor the worker's.
pub(super) fn check_state_entry(
    root: &Path,
    set: &CarrySet,
    block: &Value,
    state: Option<&StateEntry>,
) -> Result<()> {
    let baseline = get(block, "state_entry_in_sha256")?;
    if matches!(baseline, Value::List(_) | Value::Dict(_)) {
        let kind = baseline.type_name();
        let message = format!("cannot use '{kind}' as a set element (unhashable type: '{kind}')");
        return Err(type_error(message));
    }
    if *baseline == Value::None {
        return Ok(());
    }
    let after = state.map(|state| entry_digest(&state.after)).transpose()?;
    let is = entry_digest(&managed_entry(root, &set.work_item_id)?)?;
    if after.as_ref() == Some(&is) || *baseline == string(is) {
        return Ok(());
    }
    let message = "this item's entry of the managed state file changed while the worker ran";
    let evidence = vec![("paths", Value::List(vec![string(STATE_PATH)]))];
    Err(refused(Cause::ManagedChanged, message, evidence))
}

/// The two entries of the work item, after the check that nothing else in the state file differs.
pub(super) fn state_payload(
    layout: &WorkerLayout,
    block: &Value,
    worker_bytes: &[u8],
    work_item_id: &Value,
) -> Result<StateEntry> {
    let foreign = |message: String, evidence| refused(Cause::StateForeign, message, evidence);
    let path = py_join(
        layout.runtime_root(),
        &layout.rel(&["carry", "state_in.json"]),
    );
    let original = read_bytes(&path).map_err(|_| {
        let message = "the carried-in copy of the state file is gone".to_owned();
        foreign(message, vec![("path", string(path_text(&path)))])
    })?;
    if string(sha256_hex(&original)) != *get(block, "state_in_sha256")? {
        let message = "the carried-in copy of the state file is not what was recorded".to_owned();
        return Err(foreign(message, Vec::new()));
    }
    let read = || {
        let documents = (document(&original)?, document(worker_bytes)?);
        index(&documents.0, "work_items")?;
        index(&documents.1, "work_items")?;
        Ok(documents)
    };
    let (before, after) = read().map_err(|error: workflow_core::errors::WorkflowError| {
        let message = format!(
            "the worker's state file is not a state document: {}",
            error.message()
        );
        foreign(message, Vec::new())
    })?;
    let table = |document: &Value| match document.get("work_items") {
        Some(Value::Dict(items)) => Some(items.clone()),
        _ => None,
    };
    let no_entry = |shown: String| {
        let message = format!("the worker's state file has no entry for {shown}");
        Err(foreign(message, Vec::new()))
    };
    let (Some(items_before), Some(items_after)) = (table(&before), table(&after)) else {
        return no_entry(work_item_id.py_repr()?);
    };
    let own = match work_item_id {
        Value::Str(own) => own,
        Value::List(_) | Value::Dict(_) => {
            let kind = work_item_id.type_name();
            return Err(type_error(format!(
                "cannot use '{kind}' as a dict key (unhashable type: '{kind}')"
            )));
        }
        other => return no_entry(other.py_repr()?),
    };
    let entry = |items: &[(String, Value)]| {
        let entry = items.iter().find(|(key, _)| key == own);
        entry.map(|(_, entry)| entry.clone())
    };
    let (Some(entry_before), Some(entry_after)) = (entry(&items_before), entry(&items_after))
    else {
        return no_entry(py_repr_str(own));
    };
    let rest = Difference::of(items(&before)?, items(&after)?, "work_items");
    let others = Difference::of(&items_before, &items_after, own);
    if rest.exists || others.exists {
        let others = others.keys.iter().map(|key| format!("work_items.{key}"));
        let changed: BTreeSet<String> = rest.keys.into_iter().chain(others).collect();
        let changed: Vec<String> = changed.into_iter().take(20).collect();
        let message = format!(
            "the worker's state file differs outside {}'s entry: {}",
            py_repr_str(own),
            changed.join(", ")
        );
        return Err(foreign(message, vec![("paths", strings(&changed))]));
    }
    Ok(StateEntry {
        before: entry_before,
        after: entry_after,
    })
}

/// How two tables differ, one key left out.
struct Difference {
    exists: bool,
    /// The keys whose values differ. An absent key and one with `null` do not differ here.
    keys: Vec<String>,
}

impl Difference {
    fn of(before: &[(String, Value)], after: &[(String, Value)], left_out: &str) -> Difference {
        let mut values: HashMap<&str, [Option<&Value>; 2]> = HashMap::new();
        for (side, items) in [before, after].into_iter().enumerate() {
            for (key, value) in items.iter().filter(|(key, _)| key != left_out) {
                values.entry(key).or_default()[side] = Some(value);
            }
        }
        // Python compares the tables as a whole here, where one `NaN` is equal to another, and the values
        // one by one for the keys, where it is not.
        let table = |items: &[(String, Value)]| {
            let items = items.iter().filter(|(key, _)| key != left_out);
            Value::Dict(items.cloned().collect())
        };
        let or_none = |value: Option<&Value>| value.cloned().unwrap_or(Value::None);
        let shown = values
            .iter()
            .filter(|(_, [before, after])| or_none(*before) != or_none(*after));
        Difference {
            exists: table(before) != table(after),
            keys: shown.map(|(key, _)| (*key).to_owned()).collect(),
        }
    }
}

/// A recorded mode as the system call takes it.
fn file_mode(value: &Value) -> Result<u32> {
    match value {
        Value::Bool(flag) => Ok((*flag).into()),
        Value::Int(digits) => {
            let mode: Result<i32, _> = digits.parse();
            mode.map(|mode| mode as u32).map_err(|_| {
                let message = "Python int too large to convert to C int";
                workflow_core::errors::WorkflowError::builtin("OverflowError", message).into()
            })
        }
        other => {
            let kind = other.type_name();
            Err(type_error(format!(
                "'{kind}' object cannot be interpreted as an integer"
            )))
        }
    }
}

/// Writes what [`check_out`] found into the managed repository. The block is stored at `out` before the
/// first write and at `done` after the last. Each member goes through a temporary file and a rename; the
/// state file is last, through the Workflow's own writer. A member that is there already is left out, and
/// one that is neither what went in nor what the worker wrote is refused, so the function can run again
/// after an interruption.
#[allow(clippy::too_many_arguments, reason = "as in Python")]
pub fn write_out(
    root: &Path,
    layout: &WorkerLayout,
    set: &CarrySet,
    block: &mut Value,
    plan: &OutPlan,
    persist: &mut Persist,
    digests: Option<&Digests>,
    interrupts: &Interrupts,
) -> Result<Outcome> {
    let steps = Steps(interrupts);
    if !is_text(index(block, "stage")?, OUT) {
        let writes = plan.writes.iter().map(|write| {
            let fields = vec![
                ("sha256", write.sha256.clone()),
                ("mode", write.mode.clone()),
            ];
            (write.rel.clone(), Value::Dict(evidence(fields)))
        });
        let after = plan.state.as_ref();
        let after = after.map(|state| entry_digest(&state.after)).transpose()?;
        let fields = vec![
            ("writes", Value::Dict(writes.collect())),
            ("state", Value::Bool(plan.state.is_some())),
            ("state_after_sha256", optional(after)),
        ];
        advance(block, persist, OUT, fields)?;
    }
    let clone = recorded_clone(block)?.path;
    let mut written = Vec::new();
    for write in &plan.writes {
        steps.check()?;
        let rel = write.rel.as_str();
        let current = digest(root, rel)?;
        if current == write.sha256 {
            continue;
        }
        let changed = |message| {
            let evidence = vec![("path", string(rel))];
            refused(Cause::ManagedChanged, message, evidence)
        };
        if current != *get(index(block, "in_digests")?, rel)?
            && current != *get(index(block, "managed")?, rel)?
        {
            return Err(changed(format!(
                "{rel} in the managed repository is neither what was carried in nor what the worker \
                 wrote"
            )));
        }
        let Some(member) = read_member(&clone, rel)? else {
            return Err(clone_gone(layout, block, root));
        };
        if string(sha256_hex(&member.data)) != write.sha256 {
            let message = "it changed in the clone after the check";
            return Err(member_refused("kind", rel.as_ref(), message, None));
        }
        let mode = file_mode(&write.mode)?;
        write_carried_file(root, rel, &member.data, mode).map_err(|error| {
            if error.is_a("OSError") {
                changed(format!("{rel} could not be written: {error}"))
            } else {
                error.into()
            }
        })?;
        written.push(rel.to_owned());
    }
    let mut state_written = false;
    if let Some(state) = &plan.state {
        steps.check()?;
        state_written = write_state(root, layout, set, state, digests, interrupts)?;
    }
    advance(block, persist, DONE, Vec::new())?;
    Ok(Outcome {
        written,
        state_written,
    })
}

/// Replaces the work item's entry in the managed state file; whether that was still to do.
fn write_state(
    root: &Path,
    layout: &WorkerLayout,
    set: &CarrySet,
    state: &StateEntry,
    digests: Option<&Digests>,
    interrupts: &Interrupts,
) -> Result<bool> {
    let payload = layout.rel(&["carry", "state_out.json"]);
    let entries = vec![
        ("before", state.before.clone()),
        ("after", state.after.clone()),
    ];
    write_json(
        layout.runtime_root(),
        &payload,
        &Value::Dict(evidence(entries)),
    )?;
    let payload = py_join(layout.runtime_root(), &payload);
    let options = review_recorder::Options {
        timeout: None,
        interrupts,
    };
    let carried = review_recorder::carry_state(root, &set.work_item_id, &payload, digests, options);
    let result = carried.map_err(|error| match error {
        QueryError::Refused(error) => CarryStop::from(error),
        QueryError::Raised(error) => error.into(),
        QueryError::Interrupted => CarryStop::Interrupted,
    })?;
    if !result.ok {
        let is_changed = result.cause == string(Cause::ManagedChanged.name());
        let cause = if is_changed {
            Cause::ManagedChanged
        } else {
            Cause::StateForeign
        };
        let message = format!(
            "the state file was not carried out ({}): {}",
            result.cause.py_str()?,
            result.message.py_str()?
        );
        return Err(refused(cause, message, vec![("reason", result.cause)]));
    }
    let written = result.values.iter().find(|(key, _)| key == "written");
    Ok(written.is_some_and(|(_, written)| written.truthy()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nan_in_both_tables_is_no_difference() {
        let table = |text: &str| match crate::value::loads(text).unwrap() {
            Value::Dict(items) => items,
            other => panic!("{other:?}"),
        };
        let differ = |before: &str, after: &str| {
            let found = Difference::of(&table(before), &table(after), "own");
            let mut keys = found.keys;
            keys.sort();
            (found.exists, keys)
        };
        let before = r#"{"n": NaN, "a": 1, "own": 1}"#;
        assert!(!differ(before, r#"{"own": 2, "a": 1.0, "n": NaN}"#).0);
        assert_eq!(
            differ(before, r#"{"n": NaN, "a": 2}"#),
            (true, vec!["a".to_owned(), "n".to_owned()])
        );
        assert_eq!(differ("{}", r#"{"a": null}"#), (true, Vec::new()));
    }
}
