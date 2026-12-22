//! The file-IO core of `workflow_state.py` (port slice 3d): the `flock`
//! primitives, the process-local lock registry, the atomic publication of
//! `WORKFLOW_STATE.json` and `state_transaction`. The behaviour, step order and
//! error texts are documented per function against the Python line in
//! `docs/STATE_IO.md`.
//!
//! Python's `@contextlib.contextmanager` locks become functions taking the body
//! as a closure: the lock is released on every exit path (an `Err`, a panic),
//! in the order of the Python `finally` blocks.
//!
//! `flock` is `std::fs::File::lock`, `try_lock` and `lock_shared` (the standard
//! library calls `flock(2)` on Linux), so no `extern` declaration and no `libc`
//! dependency is needed. A blocking call that is interrupted by a signal is
//! retried, as CPython's `fcntl.flock` does (PEP 475).

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};

use serde_json::{Map, Value};

use crate::constants::{DEFAULT_STATE_PATH, STATE_LOCK_PATH};
use crate::errors::WorkflowError;
use crate::json::canonical_state_bytes;
use crate::pyfmt::os::{
    errno_error, mkdir_parents_exist_ok, oserror, path_text, py_join, py_name, py_normalize,
    py_parent, unlink_missing_ok, EAGAIN, O_NOFOLLOW,
};
use crate::pyfmt::{py_eq, py_repr_value as py_repr_json, py_truthy, py_type_name};
use crate::pyjson::{loads_bytes, LoadsBytesError, LoadsError};
use crate::state_reader::load_json;
use crate::temp::TempRoot;

// ---------------------------------------------------------------------------
// The process-local registry (workflow_state.py:1771, 1790-1830).
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Registry {
    /// `_state_lock_held` (line 1771): the lock paths this process holds.
    state_locks: HashSet<String>,
    /// `_held_primitives` (line 1784): `(primitive, identity)` of every lock-order primitive held.
    primitives: Vec<(String, String)>,
    /// `_guard_holder_locks` (line 1821): lease id to the descriptor holding the guard inode's lock.
    guard_locks: HashMap<String, File>,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(|| Mutex::new(Registry::default()));

fn registry() -> MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    /// How many state locks (primitive 2) the current thread holds. The step conventions' rule
    /// "nothing else is acquired while the state lock (2) is held" is checked per thread, since
    /// the registry itself is shared by every thread of the process.
    static STATE_LOCKS_HELD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Set while the step runner is on this thread: the frozen functions' own lock-order cases
    /// acquire primitives under the state lock on purpose, so only the runner enforces the rule.
    static SINK_RULE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While alive, the current thread's acquisitions are checked against the rule that nothing else
/// is acquired under the state lock (a debug assertion; `step_txn::with_locks` holds one).
pub struct StateLockSinkRule {
    previous: bool,
}

impl StateLockSinkRule {
    pub fn enforce() -> Self {
        StateLockSinkRule {
            previous: SINK_RULE.with(|r| r.replace(true)),
        }
    }
}

impl Drop for StateLockSinkRule {
    fn drop(&mut self) {
        SINK_RULE.with(|r| r.set(self.previous));
    }
}

/// `_note_primitive_acquired` (line 1787). In a debug build, under the step runner
/// ([`StateLockSinkRule`]), acquiring any primitive while this thread holds the state lock (2) is
/// a panic (`protocol/step-conventions.md`, section 5).
pub(crate) fn note_primitive_acquired(primitive: &str, identity: &str) {
    debug_assert!(
        !SINK_RULE.with(|r| r.get()) || STATE_LOCKS_HELD.with(|n| n.get()) == 0,
        "primitive {primitive} ({identity}) acquired while the state lock (2) is held"
    );
    if primitive == "2" {
        STATE_LOCKS_HELD.with(|n| n.set(n.get() + 1));
    }
    registry()
        .primitives
        .push((primitive.to_owned(), identity.to_owned()));
}

/// `_note_primitive_released` (line 1791): removes the first match, silently.
pub(crate) fn note_primitive_released(primitive: &str, identity: &str) {
    if primitive == "2" {
        STATE_LOCKS_HELD.with(|n| n.set(n.get().saturating_sub(1)));
    }
    let mut r = registry();
    if let Some(i) = r
        .primitives
        .iter()
        .position(|(p, id)| p == primitive && id == identity)
    {
        r.primitives.remove(i);
    }
}

/// `held_primitives()` (line 1807): a snapshot of the held-set.
pub fn held_primitives() -> Vec<(String, String)> {
    registry().primitives.clone()
}

/// `with _primitive_held(primitive, identity)` (line 1799) as a drop guard.
pub(crate) struct PrimitiveHeld {
    primitive: String,
    identity: String,
}

impl PrimitiveHeld {
    pub(crate) fn new(primitive: &str, identity: &str) -> Self {
        note_primitive_acquired(primitive, identity);
        PrimitiveHeld {
            primitive: primitive.to_owned(),
            identity: identity.to_owned(),
        }
    }
}

impl Drop for PrimitiveHeld {
    fn drop(&mut self) {
        note_primitive_released(&self.primitive, &self.identity);
    }
}

/// True when this process holds the holder lock of `lease_id` (`lease_id in _guard_holder_locks`).
pub(crate) fn guard_lock_is_ours(lease_id: &str) -> bool {
    registry().guard_locks.contains_key(lease_id)
}

/// `_guard_holder_locks[lease_id] = fd` (lines 3678, 6247).
pub(crate) fn keep_guard_lock(lease_id: &str, file: File) {
    registry().guard_locks.insert(lease_id.to_owned(), file);
}

/// `_drop_guard_lock(lease_id)` (line 1824): closes this process's holder lock, idempotently.
/// Closing the descriptor releases the lock; `LOCK_UN` is never called (it would also release the parent's).
pub(crate) fn drop_guard_lock(lease_id: Option<&str>) {
    if let Some(id) = lease_id {
        let file = registry().guard_locks.remove(id);
        drop(file);
    }
}

/// `sorted(_guard_holder_locks)`: the lease ids whose holder lock this process keeps.
pub fn guard_lock_ids() -> Vec<String> {
    let mut ids: Vec<String> = registry().guard_locks.keys().cloned().collect();
    ids.sort();
    ids
}

/// `_forget_inherited_guard_locks()` (line 1834): closes every holder-lock descriptor in the
/// table and forgets the table; cannot fail. Python registers it with
/// `os.register_at_fork(after_in_child=...)`, where closing the child's duplicate leaves the
/// parent's lock held. Rust code does not `fork` (every descriptor is `O_CLOEXEC`), so nothing
/// registers it; called in the owning process it closes the only descriptor of each lock and so
/// releases it, exactly as the Python call does there.
pub fn forget_inherited_guard_locks() {
    let inherited: Vec<File> = registry().guard_locks.drain().map(|(_, f)| f).collect();
    drop(inherited);
}

// ---------------------------------------------------------------------------
// Shared file helpers.
// ---------------------------------------------------------------------------

/// `fcntl.flock(fd, LOCK_EX)` / `LOCK_SH`, blocking, retried on `EINTR`.
pub(crate) fn flock_blocking(file: &File, shared: bool) -> io::Result<()> {
    loop {
        let r = if shared {
            file.lock_shared()
        } else {
            file.lock()
        };
        match r {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            other => return other,
        }
    }
}

/// `fcntl.flock(fd, LOCK_EX | LOCK_NB)` or `LOCK_SH | LOCK_NB`: contention is
/// the `BlockingIOError` of Python (errno `EAGAIN`), reported as that errno.
pub(crate) fn flock_nonblocking(file: &File, shared: bool) -> io::Result<()> {
    loop {
        let r = if shared {
            file.try_lock_shared()
        } else {
            file.try_lock()
        };
        match r {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) => return Err(errno_error(EAGAIN)),
            Err(std::fs::TryLockError::Error(e)) if e.kind() == io::ErrorKind::Interrupted => {
                continue
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// `os.open(path, O_RDWR | O_CREAT [| O_NOFOLLOW], 0o600)`.
pub(crate) fn open_lock_file(full: &Path, nofollow: bool) -> Result<File, WorkflowError> {
    let mut o = OpenOptions::new();
    o.read(true).write(true).create(true).mode(0o600);
    if nofollow {
        o.custom_flags(O_NOFOLLOW);
    }
    o.open(full).map_err(|e| oserror(&e, Some(full), None))
}

/// `tempfile.mkstemp(dir=dir, prefix=prefix, suffix=suffix)` through the seam.
/// CPython names the file it tried in the error text; the seam records it
/// ([`crate::temp::last_attempt`]).
pub(crate) fn make_temp(
    temp: &dyn TempRoot,
    dir: &Path,
    prefix: &str,
    suffix: &str,
) -> Result<(PathBuf, File), WorkflowError> {
    temp.make_file(Some(dir), prefix, suffix).map_err(|e| {
        let shown = crate::temp::last_attempt()
            .unwrap_or_else(|| py_join(dir, Path::new(&format!("{prefix}{suffix}"))));
        oserror(&e, Some(&shown), None)
    })
}

/// `handle.write(payload); handle.flush(); os.fsync(handle.fileno())`.
pub(crate) fn write_flush_fsync(file: &mut File, payload: &[u8]) -> io::Result<()> {
    file.write_all(payload)?;
    file.flush()?;
    file.sync_all()
}

/// `os.replace(src, dst)` / `os.rename(src, dst)` (the same syscall): the error names both paths.
pub(crate) fn replace(src: &Path, dst: &Path) -> Result<(), WorkflowError> {
    std::fs::rename(src, dst).map_err(|e| oserror(&e, Some(src), Some(dst)))
}

/// `os.link(src, dst)`: the error names both paths. A NUL in either path is the path
/// converter's `ValueError` (`link: embedded null character in src` / `dst`) before any system
/// call; the source is converted first (CPython 3.14).
pub(crate) fn link(src: &Path, dst: &Path) -> Result<(), WorkflowError> {
    let mut c_paths = Vec::with_capacity(2);
    for (path, name) in [(src, "src"), (dst, "dst")] {
        match std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) {
            Ok(c_path) => c_paths.push(c_path),
            Err(_) => {
                return Err(WorkflowError::builtin(
                    "ValueError",
                    format!("link: embedded null character in {name}"),
                ))
            }
        }
    }
    // CPython's default `follow_symlinks=True`: a symlink source links its target (D-020).
    crate::sys_access::link_follow(&c_paths[0], &c_paths[1])
        .map_err(|e| oserror(&e, Some(src), Some(dst)))
}

/// `dir_fd = os.open(dir, O_RDONLY); os.fsync(dir_fd); os.close(dir_fd)`.
pub(crate) fn fsync_dir(dir: &Path) -> Result<(), WorkflowError> {
    let f = File::open(dir).map_err(|e| oserror(&e, Some(dir), None))?;
    f.sync_all().map_err(|e| oserror(&e, None, None))
}

/// True for an exception of the `OSError` family (`except OSError`).
pub(crate) fn is_oserror(e: &WorkflowError) -> bool {
    e.is_a("OSError")
}

/// The ways `json.loads(raw)` can fail, as the readers of `workflow_state.py` tell them apart.
pub(crate) enum LoadFail {
    /// `json.JSONDecodeError`, with `str(exc)`.
    Decode(String),
    /// `UnicodeDecodeError`, with `str(exc)`.
    Unicode(String),
    /// Anything else (`ValueError` from the digit limit, a refusal outside the domain).
    Other(WorkflowError),
}

impl LoadFail {
    /// The text of `except (UnicodeDecodeError, json.JSONDecodeError) as exc`, or the other exception.
    pub(crate) fn caught_text(self) -> Result<String, WorkflowError> {
        match self {
            LoadFail::Decode(t) | LoadFail::Unicode(t) => Ok(t),
            LoadFail::Other(e) => Err(e),
        }
    }
}

/// `json.loads(raw)` for bytes (`pyjson` is the single reader, D-011).
pub(crate) fn loads_raw(raw: &[u8]) -> Result<Value, LoadFail> {
    match loads_bytes(raw) {
        Ok(v) => Ok(v),
        Err(LoadsBytesError::Unicode(e)) => Err(LoadFail::Unicode(e.to_string())),
        // a UTF-16/32 decode error is a `UnicodeDecodeError` like the UTF-8 one
        Err(LoadsBytesError::Codec(e)) => Err(LoadFail::Unicode(e.to_string())),
        Err(LoadsBytesError::Loads(LoadsError::Decode(m))) => Err(LoadFail::Decode(m)),
        // the digit-limit `ValueError`, or the marked refusal of the domain
        Err(LoadsBytesError::Loads(e)) => Err(LoadFail::Other(WorkflowError::from_loads_error(&e))),
        // A variant added later: any other failure to decode is a ValueError here, uncaught as in Python.
        #[allow(unreachable_patterns)]
        Err(other) => Err(LoadFail::Other(WorkflowError::builtin(
            "ValueError",
            format!("{other:?}"),
        ))),
    }
}

/// `value.get(key)` of a decoded JSON object; `None` for a missing key or a non-object.
pub(crate) fn get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|o| o.get(key))
}

/// `repr(value.get(key))`.
pub(crate) fn repr_get(value: &Value, key: &str) -> String {
    py_repr_json(get(value, key).unwrap_or(&Value::Null))
}

/// `value.get(key) == expected` for a string `expected` (`None != "x"`).
pub(crate) fn get_is(value: &Value, key: &str, expected: &str) -> bool {
    matches!(get(value, key), Some(Value::String(s)) if s == expected)
}

/// `isinstance(x, int) and not isinstance(x, bool)` for a decoded JSON value
/// (floats never reach a value: D-007).
pub(crate) fn is_py_int(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Number(_)))
}

pub(crate) use crate::pyfmt::digest::sha256_hex;

// ---------------------------------------------------------------------------
// state_lock (workflow_state.py:1902).
// ---------------------------------------------------------------------------

/// `state_lock_path(repo_root, path)` (line 1762): `repo_root / path`.
pub fn state_lock_path(repo_root: &Path, path: &Path) -> PathBuf {
    py_join(repo_root, path)
}

struct StateLockCleanup {
    file: Option<File>,
    key: String,
    locked: bool,
}

impl Drop for StateLockCleanup {
    fn drop(&mut self) {
        if self.locked {
            if let Some(f) = &self.file {
                let _ = f.unlock(); // `fcntl.flock(fd, LOCK_UN)`
            }
        }
        self.file = None; // `os.close(fd)`
        registry().state_locks.remove(&self.key); // `_state_lock_held.discard(key)`
    }
}

/// `with state_lock(repo_root, lock_path=lock_path): body()` (line 1902).
///
/// 1. refuse a lock this process already holds (`StateLockReentrancyError`);
/// 2. `lock_path.parent.mkdir(parents=True, exist_ok=True)`;
/// 3. open `O_RDWR | O_CREAT | O_NOFOLLOW`, mode `0o600`;
/// 4. record the key, take `flock(LOCK_EX)` (blocking), record primitive `"2"`, run the body;
/// 5. on every exit: forget the primitive, `LOCK_UN`, close, forget the key.
pub fn state_lock<T>(
    repo_root: &Path,
    lock_path: &Path,
    body: impl FnOnce() -> Result<T, WorkflowError>,
) -> Result<T, WorkflowError> {
    let _held = acquire_state_lock(repo_root, lock_path)?;
    body()
}

/// `state_lock`'s lock held by a value instead of a block: steps 1 to 4 of [`state_lock`], undone
/// (step 5) when the guard is dropped. The step runner (`step_txn`, slice A2a) takes it at the
/// point the frozen body first takes the lock and holds it to the end of the step.
pub struct StateLockGuard {
    // Dropped in this order: the primitive is forgotten first, then `LOCK_UN`, close, the key.
    _primitive: PrimitiveHeld,
    _cleanup: StateLockCleanup,
}

/// Take the state lock as a [`StateLockGuard`] (`StateLockReentrancyError` when this process
/// already holds it).
pub fn acquire_state_lock(
    repo_root: &Path,
    lock_path: &Path,
) -> Result<StateLockGuard, WorkflowError> {
    let full = state_lock_path(repo_root, lock_path);
    let key = path_text(&full);
    if registry().state_locks.contains(&key) {
        return Err(WorkflowError::new(
            "StateLockReentrancyError",
            format!(
                "{full} is already held by this process -- nested state writes are refused rather than deadlocked",
                full = key
            ),
        ));
    }
    mkdir_parents_exist_ok(&py_parent(&full))?;
    let file = open_lock_file(&full, true)?;
    registry().state_locks.insert(key.clone());
    let mut cleanup = StateLockCleanup {
        file: Some(file),
        key: key.clone(),
        locked: false,
    };
    flock_blocking(cleanup.file.as_ref().unwrap(), false).map_err(|e| oserror(&e, None, None))?;
    cleanup.locked = true;
    Ok(StateLockGuard {
        _primitive: PrimitiveHeld::new("2", &key),
        _cleanup: cleanup,
    })
}

// ---------------------------------------------------------------------------
// _serialize_state, _publish_state_file (lines 1936, 1966).
// ---------------------------------------------------------------------------

/// `_serialize_state(state)` (line 1934): `json.dumps(state, indent=2,
/// ensure_ascii=False) + "\n"` as UTF-8, through the D-008 canonical writer.
pub fn serialize_state(state: &Value) -> Result<Vec<u8>, WorkflowError> {
    canonical_state_bytes(state).map_err(|e| WorkflowError::from_json_error(&e))
}

/// `_publish_state_file(full_path, state)` (line 1966). Crash safety: the target
/// is touched only by the final `rename`, so a crash leaves the old file (or
/// none) plus at most a `.<name>-XXXXXXXX.tmp` file, never a partial target.
///
/// 1. `full_path.parent.mkdir(parents=True, exist_ok=True)`
/// 2. `mkstemp(dir=parent, prefix=".<name>-", suffix=".tmp")` (`0600`)
/// 3. serialise, write, flush, `fsync` the temp file, close it
/// 4. `os.replace(tmp, full_path)` (no directory `fsync`)
/// 5. on any failure after step 2: unlink the temp file, re-raise
pub fn publish_state_file(
    full_path: &Path,
    state: &Value,
    temp: &dyn TempRoot,
) -> Result<(), WorkflowError> {
    let full_path = &py_normalize(full_path); // `Path("x.json/")` is `x.json`, `Path("")` is `.`
    let parent = py_parent(full_path);
    mkdir_parents_exist_ok(&parent)?;
    let prefix = format!(".{}-", py_name(full_path));
    let (tmp, mut file) = make_temp(temp, &parent, &prefix, ".tmp")?;
    let attempt = (|| -> Result<(), WorkflowError> {
        let payload = serialize_state(state)?;
        write_flush_fsync(&mut file, &payload).map_err(|e| oserror(&e, None, None))?;
        drop(file);
        replace(&tmp, full_path)
    })();
    if let Err(e) = attempt {
        unlink_missing_ok(&tmp)?;
        return Err(e);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// state_transaction (line 2036) and the pin-ledger check (line 1990).
// ---------------------------------------------------------------------------

/// `x.get(name)` where `x` must be dict-like: a truthy non-dict raises Python's `AttributeError`.
fn attr_get<'a>(x: &'a Value, name: &str) -> Result<Option<&'a Value>, WorkflowError> {
    match x {
        Value::Object(o) => Ok(o.get(name)),
        other => Err(WorkflowError::builtin(
            "AttributeError",
            format!("'{}' object has no attribute 'get'", py_type_name(other)),
        )),
    }
}

/// `(x or {})`: a falsy value becomes an empty dict.
fn or_empty(x: Option<&Value>) -> Value {
    match x {
        Some(v) if py_truthy(v) => v.clone(),
        _ => Value::Object(Map::new()),
    }
}

/// `x or []`.
fn or_empty_list(x: Option<&Value>) -> Value {
    match x {
        Some(v) if py_truthy(v) => v.clone(),
        _ => Value::Array(Vec::new()),
    }
}

/// CPython 3.14's `TypeError` for a list or dict used as a dict key.
fn unhashable(v: &Value) -> Option<WorkflowError> {
    match v {
        Value::Array(_) => Some(WorkflowError::builtin(
            "TypeError",
            "cannot use 'list' as a dict key (unhashable type: 'list')",
        )),
        Value::Object(_) => Some(WorkflowError::builtin(
            "TypeError",
            "cannot use 'dict' as a dict key (unhashable type: 'dict')",
        )),
        _ => None,
    }
}

/// `iter(x)` of a JSON value: list elements, dict keys, str characters; anything else is the
/// `TypeError` of a non-iterable.
fn py_iter(x: &Value) -> Result<Vec<Value>, WorkflowError> {
    match x {
        Value::Array(a) => Ok(a.clone()),
        Value::Object(o) => Ok(o.keys().map(|k| Value::String(k.clone())).collect()),
        Value::String(t) => Ok(t.chars().map(|c| Value::String(c.to_string())).collect()),
        other => Err(WorkflowError::builtin(
            "TypeError",
            format!("'{}' object is not iterable", py_type_name(other)),
        )),
    }
}

/// `len(x)`: an int or bool raises `TypeError`.
fn py_len(x: &Value) -> Result<usize, WorkflowError> {
    match x {
        Value::Array(a) => Ok(a.len()),
        Value::Object(o) => Ok(o.len()),
        Value::String(t) => Ok(t.chars().count()),
        other => Err(WorkflowError::builtin(
            "TypeError",
            format!("object of type '{}' has no len()", py_type_name(other)),
        )),
    }
}

/// `set(x)`: a list of unhashable elements raises; the result is only used for its emptiness.
fn py_set_of(x: &Value) -> Result<Vec<Value>, WorkflowError> {
    let items = py_iter(x)?;
    for v in &items {
        if let Some(e) = unhashable(v) {
            let msg = e.message().replace("as a dict key", "as a set element");
            return Err(WorkflowError::builtin("TypeError", msg));
        }
    }
    Ok(items)
}

/// `(item.get("technical_review_block_pins") or [])`; the container may be any truthy JSON value.
fn pins_of(item: &Value) -> Result<Value, WorkflowError> {
    Ok(or_empty_list(attr_get(
        item,
        "technical_review_block_pins",
    )?))
}

/// `{pin.get("bundle_id"): pin for pin in pins}`'s iteration: each element must be dict-like.
fn pin_elements(pins: &Value) -> Result<Vec<Value>, WorkflowError> {
    let items = py_iter(pins)?;
    for pin in &items {
        attr_get(pin, "bundle_id")?;
    }
    Ok(items)
}

/// `_assert_technical_review_block_pins_monotonic(previous_state, new_state)`
/// (line 1986): every pin of the pre-state stays, field-identical, and at most
/// one pin is appended per write.
///
/// Python iterates `set(prev) | set(new)` of work item ids, whose order depends on
/// the string hash seed; here ids are visited in the pre-state's order, then the
/// new ones. Only the choice of the first refusal can differ, when two work
/// items break the rule in one write.
/// Shared with slice 3c; do not port again.
pub fn assert_technical_review_block_pins_monotonic(
    previous_state: &Value,
    new_state: &Value,
) -> Result<(), WorkflowError> {
    let prev_work_items = or_empty(attr_get(&or_empty(Some(previous_state)), "work_items")?);
    let new_work_items = or_empty(attr_get(&or_empty(Some(new_state)), "work_items")?);
    // `set(prev) | set(new)`: a dict gives its keys, a list its elements, a str its characters;
    // anything else raises. Visited in that order (Python's depends on the hash seed).
    let mut ids: Vec<Value> = Vec::new();
    for items in [&prev_work_items, &new_work_items] {
        for k in py_set_of(items)? {
            if !ids.iter().any(|seen| py_eq(seen, &k)) {
                ids.push(k);
            }
        }
    }
    let item_of = |items: &Value, id: &Value| -> Result<Option<Value>, WorkflowError> {
        attr_get(items, "")?; // `items.get(...)`: only a dict has `get`
        Ok(match (items, id) {
            (Value::Object(o), Value::String(k)) => o.get(k).cloned(),
            _ => None,
        })
    };
    for work_item_id in ids {
        let shown = match &work_item_id {
            Value::String(t) => t.clone(),
            other => py_repr_json(other),
        };
        let prev_work_item = or_empty(item_of(&prev_work_items, &work_item_id)?.as_ref());
        let prev_pins_value = pins_of(&prev_work_item)?;
        let new_work_item = item_of(&new_work_items, &work_item_id)?;
        let Some(new_work_item) = new_work_item.filter(|v| !v.is_null()) else {
            if py_truthy(&prev_pins_value) {
                let n = py_len(&prev_pins_value)?;
                return Err(WorkflowError::new(
                    "PinLedgerMonotonicityError",
                    format!(
                        "{shown}: technical_review_block_pins had {n} entr{} in the pre-state but the work item is absent from the candidate state",
                        if n == 1 { "y" } else { "ies" }
                    ),
                ));
            }
            continue;
        };
        let new_pins_value = pins_of(&new_work_item)?;
        let new_pins = pin_elements(&new_pins_value)?;
        let work_item_id = shown;
        let mut new_by_bundle: Vec<(Value, Value)> = Vec::new();
        for pin in &new_pins {
            let bundle = attr_get(pin, "bundle_id")?.cloned().unwrap_or(Value::Null);
            if let Some(e) = unhashable(&bundle) {
                return Err(e);
            }
            if let Some(slot) = new_by_bundle.iter_mut().find(|(k, _)| py_eq(k, &bundle)) {
                slot.1 = pin.clone();
            } else {
                new_by_bundle.push((bundle, pin.clone()));
            }
        }
        let prev_pins = pin_elements(&prev_pins_value)?;
        for prev_pin in &prev_pins {
            let bundle_id = attr_get(prev_pin, "bundle_id")?
                .cloned()
                .unwrap_or(Value::Null);
            if let Some(e) = unhashable(&bundle_id) {
                return Err(e);
            }
            let new_pin = new_by_bundle
                .iter()
                .find(|(k, _)| py_eq(k, &bundle_id))
                .map(|(_, p)| p);
            let Some(new_pin) = new_pin.filter(|p| !p.is_null()) else {
                return Err(WorkflowError::new(
                    "PinLedgerMonotonicityError",
                    format!(
                        "{work_item_id}: technical_review_block_pins entry for bundle_id {} present in the pre-state is missing from the candidate state -- pins are append-only and permanent",
                        py_repr_json(&bundle_id)
                    ),
                ));
            };
            if !py_eq(new_pin, prev_pin) {
                return Err(WorkflowError::new(
                    "PinLedgerMonotonicityError",
                    format!(
                        "{work_item_id}: technical_review_block_pins entry for bundle_id {} was mutated -- pins must stay field-identical once written (was {}, now {})",
                        py_repr_json(&bundle_id),
                        py_repr_json(prev_pin),
                        py_repr_json(new_pin)
                    ),
                ));
            }
        }
        let added = new_pins.len() as i64 - prev_pins.len() as i64;
        if added != 0 && added != 1 {
            return Err(WorkflowError::new(
                "PinLedgerMonotonicityError",
                format!(
                    "{work_item_id}: technical_review_block_pins changed size by {added} in one state write -- at most one new pin may be appended per write"
                ),
            ));
        }
    }
    Ok(())
}

/// `before_publish`: receives the candidate state.
pub type BeforePublish<'a> = Box<dyn FnOnce(&Value) -> Result<(), WorkflowError> + 'a>;
/// `on_failure`: the undo of a side effect outside the state file.
pub type OnFailure<'a> = Box<dyn FnOnce() -> Result<(), WorkflowError> + 'a>;

/// The optional arguments of `state_transaction`.
pub struct TxOptions<'a> {
    /// `path=` (default `DEFAULT_STATE_PATH`), relative to the repository root.
    pub path: &'a Path,
    /// `before_publish=`: runs inside the lock after every check, immediately before the publish.
    pub before_publish: Option<BeforePublish<'a>>,
    /// `on_failure=`: runs inside the lock when anything after the re-read fails (an `Err` or a
    /// panic), before the failure propagates; its own `Err` is suppressed, never called on success.
    pub on_failure: Option<OnFailure<'a>>,
}

impl Default for TxOptions<'static> {
    fn default() -> Self {
        TxOptions {
            path: Path::new(DEFAULT_STATE_PATH),
            before_publish: None,
            on_failure: None,
        }
    }
}

/// `state_transaction(repo_root, mutator, path=..., before_publish=..., on_failure=...)`
/// (line 2036). Inside `state_lock(repo_root)`: re-read the state (`_load_json(path) or {}`),
/// call the mutator, check the pin ledger against the (possibly mutated in place)
/// pre-state, run `before_publish`, publish. Returns the new state.
///
/// The mutator gets the state by `&mut`: Python hands it the very dict it will
/// compare against, so a mutator that edits in place and returns the same object
/// passes the pin check trivially; the Rust mutator returns the new value and
/// the comparison is made against the (edited) argument, the same way.
pub fn state_transaction<M>(
    repo_root: &Path,
    mutator: M,
    options: TxOptions<'_>,
    temp: &dyn TempRoot,
) -> Result<Value, WorkflowError>
where
    M: FnOnce(&mut Value) -> Result<Value, WorkflowError>,
{
    let full_path = py_join(repo_root, options.path);
    let TxOptions {
        before_publish,
        on_failure,
        ..
    } = options;
    state_lock(repo_root, Path::new(STATE_LOCK_PATH), || {
        let mut before_publish = before_publish;
        let attempt = catch_unwind(AssertUnwindSafe(|| -> Result<Value, WorkflowError> {
            let mut state = match load_json(&full_path)? {
                Some(v) if py_truthy(&v) => v,
                _ => Value::Object(Map::new()),
            };
            let new_state = mutator(&mut state)?;
            assert_technical_review_block_pins_monotonic(&state, &new_state)?;
            if let Some(hook) = before_publish.take() {
                hook(&new_state)?;
            }
            publish_state_file(&full_path, &new_state, temp)?;
            Ok(new_state)
        }));
        match attempt {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => {
                if let Some(undo) = on_failure {
                    let _ = undo(); // `contextlib.suppress(Exception)`
                }
                Err(e)
            }
            Err(panic) => {
                if let Some(undo) = on_failure {
                    let _ = undo();
                }
                resume_unwind(panic)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp::{FixedRootTemp, SystemTempRoot};
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    fn scratch(tag: &str) -> PathBuf {
        SystemTempRoot
            .make_dir(&format!("wc-state-io-{tag}-"))
            .unwrap()
    }

    #[test]
    fn link_follows_source_and_preserves_errors() {
        use std::os::unix::fs::{symlink, MetadataExt};
        let root = scratch("link");
        let target = root.join("target");
        let source = root.join("source");
        let dest = root.join("dest");
        std::fs::write(&target, b"journal").unwrap();
        symlink(&target, &source).unwrap();
        link(&source, &dest).unwrap();
        assert!(!std::fs::symlink_metadata(&dest)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            std::fs::metadata(&dest).unwrap().ino(),
            std::fs::metadata(&target).unwrap().ino()
        );
        let regular = root.join("regular");
        link(&target, &regular).unwrap();
        assert_eq!(
            std::fs::metadata(&regular).unwrap().ino(),
            std::fs::metadata(&target).unwrap().ino()
        );
        let dangling = root.join("dangling");
        let missing_dest = root.join("missing-dest");
        symlink(root.join("missing"), &dangling).unwrap();
        let e = link(&dangling, &missing_dest).unwrap_err();
        assert_eq!(e.class(), "FileNotFoundError");
        assert_eq!(
            e.message(),
            format!(
                "[Errno 2] No such file or directory: '{}' -> '{}'",
                dangling.display(),
                missing_dest.display()
            )
        );
        let e = link(Path::new("a\0b"), &missing_dest).unwrap_err();
        assert_eq!(e.class(), "ValueError");
        assert_eq!(e.message(), "link: embedded null character in src");
        let e = link(&target, Path::new("a\0b")).unwrap_err();
        assert_eq!(e.message(), "link: embedded null character in dst");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn state_lock_creates_the_file_0600_and_runs_the_body() {
        let root = scratch("lock");
        let r = state_lock(&root, Path::new(STATE_LOCK_PATH), || {
            let path = root.join(STATE_LOCK_PATH);
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode & 0o177, 0, "0600 minus the umask: {mode:o}");
            assert!(held_primitives()
                .iter()
                .any(|(p, id)| p == "2" && id == &path_text(&path)));
            Ok(7)
        });
        assert_eq!(r.unwrap(), 7);
        assert!(!held_primitives()
            .iter()
            .any(|(_, id)| id.starts_with(&path_text(&root))));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn nested_state_lock_is_refused_then_released() {
        let root = scratch("nest");
        let lp = Path::new(STATE_LOCK_PATH);
        let r = state_lock(&root, lp, || state_lock(&root, lp, || Ok(())));
        let e = r.unwrap_err();
        assert_eq!(e.class(), "StateLockReentrancyError");
        assert_eq!(
            e.message(),
            format!(
                "{}/{STATE_LOCK_PATH} is already held by this process -- nested state writes are refused rather than deadlocked",
                path_text(&root)
            )
        );
        assert!(state_lock(&root, lp, || Ok(())).is_ok());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_lock_is_released_on_error_and_on_panic() {
        let root = scratch("release");
        let lp = Path::new(STATE_LOCK_PATH);
        let e = state_lock::<()>(&root, lp, || {
            Err(WorkflowError::new("CorruptJsonError", "x"))
        });
        assert_eq!(e.unwrap_err().class(), "CorruptJsonError");
        let p = catch_unwind(AssertUnwindSafe(|| {
            let _ = state_lock::<()>(&root, lp, || panic!("boom"));
        }));
        assert!(p.is_err());
        assert!(state_lock(&root, lp, || Ok(())).is_ok());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_symlinked_lock_file_is_refused() {
        let root = scratch("symlink");
        std::fs::create_dir_all(root.join(".ai-review/runtime")).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", root.join(STATE_LOCK_PATH)).unwrap();
        let e = state_lock(&root, Path::new(STATE_LOCK_PATH), || Ok(())).unwrap_err();
        assert_eq!(e.class(), "OSError");
        assert!(e
            .message()
            .starts_with("[Errno 40] Too many levels of symbolic links: '"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn publish_is_atomic_and_canonical() {
        let root = scratch("publish");
        let temp = FixedRootTemp::new(&root);
        let target = root.join("sub/state.json");
        let state = json!({"b": 1, "a": ["é", {"x": null}]});
        publish_state_file(&target, &state, &temp).unwrap();
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "{\n  \"b\": 1,\n  \"a\": [\n    \"é\",\n    {\n      \"x\": null\n    }\n  ]\n}\n"
        );
        let leftovers: Vec<_> = std::fs::read_dir(root.join("sub"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers.len(), 1, "no temp file stays: {leftovers:?}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_failed_publish_unlinks_its_temp_file_and_keeps_the_old_target() {
        let root = scratch("publish-fail");
        let temp = FixedRootTemp::new(&root);
        let target = root.join("state.json");
        std::fs::write(&target, "old").unwrap();
        // A directory at the target makes the final rename fail.
        let dir_target = root.join("dir.json");
        std::fs::create_dir(&dir_target).unwrap();
        let e = publish_state_file(&dir_target, &json!({}), &temp).unwrap_err();
        assert_eq!(e.class(), "IsADirectoryError");
        let names: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(!names.iter().any(|n| n.ends_with(".tmp")), "{names:?}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn transaction_rereads_mutates_publishes_and_returns() {
        let root = scratch("tx");
        let temp = FixedRootTemp::new(&root);
        let state_path = root.join(DEFAULT_STATE_PATH);
        std::fs::create_dir_all(state_path.parent().unwrap()).unwrap();
        std::fs::write(&state_path, "{\"n\": 1}").unwrap();
        let out = state_transaction(
            &root,
            |s| {
                let n = s["n"].as_i64().unwrap();
                Ok(json!({"n": n + 1}))
            },
            TxOptions::default(),
            &temp,
        )
        .unwrap();
        assert_eq!(out, json!({"n": 2}));
        assert_eq!(
            std::fs::read_to_string(&state_path).unwrap(),
            "{\n  \"n\": 2\n}\n"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn failure_runs_on_failure_and_publishes_nothing() {
        let root = scratch("tx-fail");
        let temp = FixedRootTemp::new(&root);
        let state_path = root.join(DEFAULT_STATE_PATH);
        std::fs::create_dir_all(state_path.parent().unwrap()).unwrap();
        std::fs::write(&state_path, "{\"n\": 1}").unwrap();
        let undone = std::cell::Cell::new(false);
        let opts = TxOptions {
            before_publish: Some(Box::new(|_| {
                Err(WorkflowError::new("CorruptJsonError", "hook"))
            })),
            on_failure: Some(Box::new(|| {
                undone.set(true);
                Err(WorkflowError::new("CorruptJsonError", "suppressed"))
            })),
            ..TxOptions::default()
        };
        let e = state_transaction(&root, |_| Ok(json!({"n": 9})), opts, &temp).unwrap_err();
        assert_eq!((e.class(), e.message()), ("CorruptJsonError", "hook"));
        assert!(undone.get());
        assert_eq!(std::fs::read_to_string(&state_path).unwrap(), "{\"n\": 1}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn pin_ledger_rules() {
        let pin = |b: &str, x: i64| json!({"bundle_id": b, "x": x});
        let st =
            |pins: Vec<Value>| json!({"work_items": {"w": {"technical_review_block_pins": pins}}});
        let ok = assert_technical_review_block_pins_monotonic(
            &st(vec![pin("a", 1)]),
            &st(vec![pin("a", 1), pin("b", 1)]),
        );
        assert!(ok.is_ok());
        let e = assert_technical_review_block_pins_monotonic(
            &st(vec![pin("a", 1)]),
            &st(vec![pin("a", 2)]),
        )
        .unwrap_err();
        assert_eq!(
            e.message(),
            "w: technical_review_block_pins entry for bundle_id 'a' was mutated -- pins must stay field-identical once written (was {'bundle_id': 'a', 'x': 1}, now {'bundle_id': 'a', 'x': 2})"
        );
        let e = assert_technical_review_block_pins_monotonic(
            &st(vec![pin("a", 1)]),
            &json!({"work_items": {}}),
        )
        .unwrap_err();
        assert_eq!(
            e.message(),
            "w: technical_review_block_pins had 1 entry in the pre-state but the work item is absent from the candidate state"
        );
        let e = assert_technical_review_block_pins_monotonic(
            &st(vec![]),
            &st(vec![pin("a", 1), pin("b", 1)]),
        )
        .unwrap_err();
        assert!(e.message().ends_with(
            "changed size by 2 in one state write -- at most one new pin may be appended per write"
        ));
    }

    #[test]
    fn loads_raw_marks_a_refusal_of_the_domain_and_nothing_python_raises() {
        let deep = format!("{}0{}", "[".repeat(1001), "]".repeat(1001));
        let refused: [&[u8]; 4] = [
            b"{\"x\": 1.5}",
            b"{\"x\": \"\\ud800\"}",
            b"{\"x\": \"\xed\xa0\x80\"}",
            deep.as_bytes(),
        ];
        for raw in refused {
            let Err(LoadFail::Other(e)) = loads_raw(raw) else {
                panic!("{raw:?} is refused")
            };
            assert_eq!(e.class(), "ValueError");
            assert!(e.is_domain_refusal(), "{raw:?}");
        }
        let digits = "1".repeat(4301);
        let Err(LoadFail::Other(e)) = loads_raw(digits.as_bytes()) else {
            panic!("the digit limit raises")
        };
        assert_eq!(e.class(), "ValueError");
        assert!(!e.is_domain_refusal());
        assert!(matches!(loads_raw(b"{bad"), Err(LoadFail::Decode(_))));
        assert!(matches!(loads_raw(b"\xff"), Err(LoadFail::Unicode(_))));
    }
}
