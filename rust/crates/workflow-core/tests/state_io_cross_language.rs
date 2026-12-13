//! Cross-language lock interoperability (port slice 3d): a Python process
//! holding a lock blocks the Rust side, and the other way round. Both use
//! `flock(2)` on the same file, so the kernel serialises them.
//!
//! Every wait has a timeout and the Python child is killed on every exit path,
//! so a regression fails the test instead of hanging it.

mod frozen;

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use serde_json::Value;
use workflow_core::ids::SequenceIds;
use workflow_core::plan_guard::{
    acquire_plan_approval_guard, guard_held_by_another_process, release_plan_approval_guard,
    AcquireArgs,
};
use workflow_core::state_io::state_lock;
use workflow_core::temp::{FixedRootTemp, SystemTempRoot, TempRoot};

const WAIT: Duration = Duration::from_secs(20);
const SETTLE: Duration = Duration::from_millis(600);

/// The frozen `scripts/` (the parity oracle, `tests/frozen/mod.rs`).
fn scripts_dir() -> PathBuf {
    frozen::scripts().expect("the frozen scripts/ (rust/parity/oracle.py scripts-dir)")
}

/// True (after a loud message from `frozen`) when the frozen Python is unavailable and the test
/// must skip, as the other frozen readers do; `scripts_dir()` is safe to call after a false.
fn skip_without_frozen() -> bool {
    frozen::scripts().is_none()
}

struct Py {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
}

impl Py {
    /// Runs `body` after `import workflow_state as ws` with `ROOT` set; every line it prints
    /// reaches [`Py::expect`].
    fn spawn(root: &Path, body: &str) -> Py {
        let program = format!(
            "import sys\nsys.path.insert(0, {scripts:?})\nimport workflow_state as ws\nfrom pathlib import Path\nROOT = Path({root:?})\n{body}",
            scripts = scripts_dir().to_string_lossy(),
            root = root.to_string_lossy(),
        );
        let mut child = Command::new("python3")
            .arg("-I")
            .arg("-B")
            .arg("-c")
            .arg(program)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("python3 is installed");
        let stdin = child.stdin.take();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Py {
            child,
            stdin,
            lines: rx,
        }
    }

    fn expect(&self, want: &str) {
        let got = self
            .lines
            .recv_timeout(WAIT)
            .unwrap_or_else(|e| panic!("no line {want:?} from Python: {e}"));
        assert_eq!(got, want);
    }

    fn silent_for(&self, how_long: Duration) {
        match self.lines.recv_timeout(how_long) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            other => panic!("Python spoke when it should be blocked: {other:?}"),
        }
    }

    /// One newline on its stdin: the "release now" signal the scripts wait for.
    fn signal(&mut self) {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
    }

    fn finish(mut self) {
        drop(self.stdin.take());
        let status = self.child.wait().unwrap();
        assert!(status.success(), "python exited with {status}");
    }
}

impl Drop for Py {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn scratch(tag: &str) -> PathBuf {
    SystemTempRoot
        .make_dir(&format!("wc-xlang-{tag}-"))
        .unwrap()
}

const LOCK: &str = ".ai-review/runtime/WORKFLOW_STATE.lock";

#[test]
fn a_python_holder_blocks_rust_until_it_releases() {
    if skip_without_frozen() {
        return;
    }
    let root = scratch("py-holds");
    let mut py = Py::spawn(
        &root,
        "with ws.state_lock(ROOT):\n    print('HELD', flush=True)\n    sys.stdin.readline()\nprint('RELEASED', flush=True)\n",
    );
    py.expect("HELD");
    let (tx, rx) = mpsc::channel();
    let r = root.clone();
    let rust = thread::spawn(move || {
        let out = state_lock(&r, Path::new(LOCK), || Ok(()));
        tx.send(()).unwrap();
        out
    });
    assert!(
        rx.recv_timeout(SETTLE).is_err(),
        "Rust took the lock while Python held it"
    );
    py.signal();
    rx.recv_timeout(WAIT)
        .expect("Rust did not get the lock after Python released it");
    rust.join().unwrap().unwrap();
    py.expect("RELEASED");
    py.finish();
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_rust_holder_blocks_python_until_it_releases() {
    if skip_without_frozen() {
        return;
    }
    let root = scratch("rust-holds");
    let result = state_lock(&root, Path::new(LOCK), || {
        let py = Py::spawn(
            &root,
            "print('TRYING', flush=True)\nwith ws.state_lock(ROOT):\n    print('ACQUIRED', flush=True)\n",
        );
        py.expect("TRYING");
        py.silent_for(SETTLE); // blocked in flock(LOCK_EX)
        Ok(py)
    });
    let py = result.unwrap(); // the Rust lock is released here
    py.expect("ACQUIRED");
    py.finish();
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_rust_holder_does_not_block_a_python_reader_of_another_lock_file() {
    if skip_without_frozen() {
        return;
    }
    // The identity lock and the state lock are different files: no cross-talk.
    let root = scratch("independent");
    let result = state_lock(&root, Path::new(LOCK), || {
        let py = Py::spawn(
            &root,
            "with ws.identity_document_lock(ROOT):\n    print('IDENTITY', flush=True)\n",
        );
        py.expect("IDENTITY");
        Ok(py)
    });
    result.unwrap().finish();
    std::fs::remove_dir_all(&root).unwrap();
}

fn journal(root: &Path, owner: &str) {
    let mut j = serde_json::Map::new();
    for f in workflow_core::constants::_PLAN_APPROVAL_JOURNAL_REQUIRED_STR_FIELDS {
        j.insert((*f).into(), Value::String("x".into()));
    }
    j.insert("owner_token".into(), Value::String(owner.into()));
    j.insert("schema_version".into(), Value::from(3));
    j.insert("applicable_paths".into(), Value::Array(vec![]));
    j.insert("fifth_member_applies".into(), Value::Bool(false));
    j.insert("takeover_count".into(), Value::from(0));
    j.insert("previous_owner_tokens".into(), Value::Array(vec![]));
    let p = root.join(workflow_core::constants::PLAN_APPROVAL_JOURNAL_PATH);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, serde_json::to_string(&Value::Object(j)).unwrap()).unwrap();
}

#[test]
fn rust_sees_the_holder_lock_of_a_live_python_guard_and_a_crashed_one_holds_nothing() {
    if skip_without_frozen() {
        return;
    }
    let root = scratch("guard-py");
    journal(&root, "0000000000000000000000000000a001");
    let mut py = Py::spawn(
        &root,
        "lease = ws.acquire_plan_approval_guard(ROOT, holder_owner_token='0000000000000000000000000000a001', step='step-5-declaration-pin', now='t')\nprint(lease['lease_id'], flush=True)\nsys.stdin.readline()\n",
    );
    let lease_id = py
        .lines
        .recv_timeout(WAIT)
        .expect("the Python guard's lease id");
    let guard = root.join(workflow_core::constants::PLAN_APPROVAL_GUARD_PATH);
    // The probe takes LOCK_SH|LOCK_NB: Python's LOCK_EX on the guard inode refuses it.
    assert!(guard_held_by_another_process(&guard, &lease_id, None).unwrap());
    // A Rust acquire by the same owner meets that live guard and refuses it.
    let temp = FixedRootTemp::new(&root);
    let e = acquire_plan_approval_guard(
        &root,
        &AcquireArgs::new(
            "0000000000000000000000000000a001",
            "step-5-declaration-pin",
            "t2",
        ),
        &SequenceIds::starting_after(0x1000),
        &temp,
    )
    .unwrap_err();
    assert_eq!(e.class(), "PlanApprovalGuardHeldError");
    assert!(e.message().contains("is still running"), "{}", e.message());
    // A crashed holder holds nothing: kill Python, the kernel drops the lock.
    py.child.kill().unwrap();
    py.child.wait().unwrap();
    assert!(!guard_held_by_another_process(&guard, &lease_id, None).unwrap());
    // The leftover guard is now this owner's own and is reclaimed.
    let lease = acquire_plan_approval_guard(
        &root,
        &AcquireArgs::new(
            "0000000000000000000000000000a001",
            "step-5-declaration-pin",
            "t3",
        ),
        &SequenceIds::starting_after(0x2100),
        &temp,
    )
    .unwrap();
    release_plan_approval_guard(
        &root,
        &lease,
        Path::new(workflow_core::constants::PLAN_APPROVAL_GUARD_PATH),
    )
    .unwrap();
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn python_sees_the_holder_lock_of_a_live_rust_guard() {
    if skip_without_frozen() {
        return;
    }
    let root = scratch("guard-rust");
    journal(&root, "0000000000000000000000000000a001");
    let temp = FixedRootTemp::new(&root);
    let lease = acquire_plan_approval_guard(
        &root,
        &AcquireArgs::new(
            "0000000000000000000000000000a001",
            "step-5-declaration-pin",
            "t",
        ),
        &SequenceIds::starting_after(0x3000),
        &temp,
    )
    .unwrap();
    let lease_id = lease["lease_id"].as_str().unwrap().to_owned();
    let mut py = Py::spawn(
        &root,
        "g = ROOT / '.ai-review/runtime/PLAN_APPROVAL_MUTATION.lease'\nprint(ws._guard_held_by_another_process(g, 'not-ours'), flush=True)\ntry:\n    ws.acquire_plan_approval_guard(ROOT, holder_owner_token='0000000000000000000000000000a001', step='step-5-declaration-pin', now='t')\nexcept ws.PlanApprovalGuardHeldError as exc:\n    print('HELD-ERROR', flush=True)\n",
    );
    py.expect("True");
    py.expect("HELD-ERROR");
    py.signal();
    py.finish();
    // Keep the guard's inode open across the release: the release unlinks the path, but the
    // inode (and its flock) outlives it, so it can be probed afterwards.
    let guard_path = root.join(workflow_core::constants::PLAN_APPROVAL_GUARD_PATH);
    let probe = std::fs::File::open(&guard_path).unwrap();
    assert!(
        matches!(probe.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
        "the live Rust guard must hold the flock before release"
    );
    release_plan_approval_guard(
        &root,
        &lease,
        Path::new(workflow_core::constants::PLAN_APPROVAL_GUARD_PATH),
    )
    .unwrap();
    // Released: Python no longer sees a holder.
    let py = Py::spawn(
        &root,
        "g = ROOT / '.ai-review/runtime/PLAN_APPROVAL_MUTATION.lease'\nprint(ws._guard_held_by_another_process(g, 'x'), flush=True)\n",
    );
    py.expect("False");
    py.finish();
    // The kept inode is no longer locked by anyone: a fresh non-blocking flock succeeds.
    probe
        .try_lock()
        .expect("release must drop the guard's flock");
    let _ = lease_id;
    std::fs::remove_dir_all(&root).unwrap();
}

/// `plan_approval_owner_token_ok` against Workflow 2.29.20's own function over the boundary of
/// the minted shape. The table sits on each boundary a change of the pattern or of the call
/// would move: the length (31/32/33), the character class (uppercase, `g`, Unicode digits),
/// the match method (`fullmatch` versus `match`, `match` with `$`, or `search`: a final or a
/// leading newline, a leading character), white space, the empty string and non-strings.
#[test]
fn the_owner_token_shape_check_answers_as_python_does() {
    if skip_without_frozen() {
        return;
    }
    use workflow_core::plan_guard::plan_approval_owner_token_ok;

    let hex32 = "0123456789abcdef0123456789abcdef";
    let hex31 = &hex32[..31];
    let tokens: Vec<Value> = vec![
        Value::from(hex32),
        Value::from("0".repeat(32)),
        Value::from("f".repeat(32)),
        Value::from("b703e9d8227626939829fb65b2e03575"),
        Value::from(hex31),
        Value::from(format!("{hex32}0")),
        Value::from("0123456789abcdef".repeat(4)),
        Value::from(hex32.to_uppercase()),
        Value::from(format!("{hex31}A")),
        Value::from(format!("A{hex31}")),
        Value::from("g".repeat(32)),
        Value::from(format!("{hex31}g")),
        Value::from(format!("{hex32}\n")),
        Value::from(format!("\n{hex32}")),
        Value::from(format!("{hex31}\n")),
        Value::from(format!("{hex32}\r\n")),
        Value::from(format!("{hex32} ")),
        Value::from(format!(" {hex32}")),
        Value::from(format!("{hex31} ")),
        Value::from(format!(" {hex31}")),
        Value::from(format!("{hex31}\t")),
        Value::from(format!("x{hex32}")),
        Value::from(format!("{hex32}x")),
        Value::from(format!("{hex31}\u{0}")),
        Value::from("\u{ff10}".repeat(32)),
        Value::from("\u{0660}".repeat(32)),
        Value::from("\u{e9}".repeat(16)),
        Value::from(format!("{hex31}\u{ff41}")),
        Value::from(""),
        Value::Null,
        Value::from(7),
        Value::from(true),
        Value::from(false),
        Value::from(0.5),
        serde_json::json!([hex32]),
        serde_json::json!({ "owner_token": hex32 }),
    ];
    let program = format!(
        "import json, sys\nsys.path.insert(0, {scripts:?})\nimport workflow_state as ws\n\
         print(json.dumps([ws.plan_approval_owner_token_ok(t) for t in json.load(sys.stdin)]))\n",
        scripts = scripts_dir().to_string_lossy(),
    );
    let mut child = Command::new("python3")
        .arg("-I")
        .arg("-B")
        .arg("-c")
        .arg(program)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("python3 is installed");
    {
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all(serde_json::to_string(&tokens).unwrap().as_bytes())
            .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "python exited with {}", out.status);
    let python: Vec<bool> = serde_json::from_slice(&out.stdout).unwrap();
    let rust: Vec<bool> = tokens.iter().map(plan_approval_owner_token_ok).collect();
    assert_eq!(python.len(), tokens.len());
    for ((token, py), rs) in tokens.iter().zip(&python).zip(&rust) {
        assert_eq!(py, rs, "token {token}: Python says {py}, Rust says {rs}");
    }
    // The table holds both answers, so it cannot pass on a constant.
    assert_eq!(python.iter().filter(|ok| **ok).count(), 4);
}
