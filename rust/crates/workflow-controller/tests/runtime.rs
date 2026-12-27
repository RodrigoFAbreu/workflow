//! What a parity case cannot show about the runtime files: exact modes under a chosen umask, a
//! write that fails half way, locks between processes, and races. Mirrors `tests/test_runtime.py`
//! together with the `c2-` parity cases.

#[allow(dead_code)] // `answers` and `report` are for other test files
#[path = "../../workflow-pyvalue/tests/python/mod.rs"]
mod python;

mod namespace;

use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::json;
use workflow_controller::runtime;
use workflow_controller::value::Value;

const SHIM: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-shim");

/// One test at a time: a child that another test is starting holds a copy of every descriptor
/// until its `exec`, and so could keep a lock that has just been released.
fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A new directory, removed at the end, a failed assertion included.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wc-c2-runtime-{}-{n}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Scratch(dir.canonicalize().unwrap())
    }

    fn names(&self) -> Vec<String> {
        let entries = std::fs::read_dir(&self.0).unwrap();
        let mut names: Vec<String> = entries
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn mode(path: &Path) -> u32 {
    std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o7777
}

/// Run one parity operation in `dir`, in a shell that ran `setup` first; returns its frame.
fn shim(dir: &Path, setup: &str, op: &str, args: serde_json::Value) -> String {
    let mut child = Command::new("sh")
        .args(["-c", &format!("{setup}; exec \"$0\""), SHIM])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let request = json!({"op": op, "args": args}).to_string();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(request.as_bytes()).unwrap();
    drop(stdin);
    let done = child.wait_with_output().unwrap();
    assert!(done.status.success(), "{op}: {:?}", done.status);
    String::from_utf8(done.stdout).unwrap()
}

/// The write functions, each with a target `t`.
fn writers() -> Vec<(&'static str, serde_json::Value)> {
    vec![
        ("runtime.write_json", json!([".", "t", {}])),
        ("runtime.write_bytes", json!([".", "t", "data"])),
        ("runtime.create_json", json!([".", "t", {}])),
        ("runtime.write_private_bytes", json!([".", "t", "data"])),
        ("runtime.write_private_json_nofollow", json!([".", "t", {}])),
        (
            "runtime.replace_external_file",
            json!(["t", "data", "0o640"]),
        ),
        (
            "runtime.write_carried_file",
            json!([".", "t", "data", "0o755"]),
        ),
        ("runtime.create_log_file", json!([".", "t"])),
        ("runtime.append_jsonl", json!([".", "t", {}])),
        ("runtime.open_lock_file", json!([".", "t"])),
    ]
}

/// The mode is Python's `os.open` mode less the umask; two functions set it afterwards.
#[test]
fn new_files_have_exactly_the_modes_of_python() {
    let _alone = alone();
    let expected = |op: &str, umask: u32| match op.trim_start_matches("runtime.") {
        "write_json" | "write_bytes" | "create_json" => 0o644 & !umask,
        "replace_external_file" => 0o640,
        "write_carried_file" => 0o755,
        _ => 0o600 & !umask,
    };
    for umask in [0, 0o027, 0o277] {
        for (op, args) in writers() {
            let dir = Scratch::new();
            let frame = shim(&dir.0, &format!("umask {umask:o}"), op, args);
            assert!(frame.starts_with("#json"), "{op}: {frame}");
            assert_eq!(
                mode(&dir.0.join("t")),
                expected(op, umask),
                "{op} {umask:o}"
            );
        }
    }
    let dir = Scratch::new();
    shim(
        &dir.0,
        "umask 0",
        "runtime.write_json",
        json!([".", "a/b/t", {}]),
    );
    assert_eq!(
        (mode(&dir.0.join("a")), mode(&dir.0.join("a/b"))),
        (0o777, 0o777)
    );
}

/// `test_atomic_write_survives_a_simulated_interruption`, with a real failure: the file size limit
/// stops the write after the temporary file was created.
#[test]
fn a_failed_write_leaves_the_target_and_no_temporary_file() {
    let _alone = alone();
    for (op, args) in writers().into_iter().take(7) {
        let dir = Scratch::new();
        if op != "runtime.create_json" {
            std::fs::write(dir.0.join("t"), "old").unwrap();
        }
        let before = dir.names();
        let frame = shim(&dir.0, "trap '' XFSZ; ulimit -f 0", op, args);
        assert_eq!(
            frame, "#exception\nOSError: [Errno 27] File too large",
            "{op}"
        );
        assert_eq!(dir.names(), before, "{op}");
        if op != "runtime.create_json" {
            assert_eq!(std::fs::read(dir.0.join("t")).unwrap(), b"old", "{op}");
        }
    }
}

/// The parity cases fix the random part of a temporary name; in use it is 16 new hex digits.
#[test]
fn a_temporary_name_is_random() {
    let _alone = alone();
    let dir = Scratch::new();
    std::fs::create_dir(dir.0.join("d")).unwrap();
    let token = || {
        let error = runtime::write_bytes(&dir.0, "d", b"x").unwrap_err();
        assert!(error.is_a("OSError") && error.class_name() == "IsADirectoryError");
        let text = error.to_string();
        let (_, rest) = text.split_once("/.d.").unwrap();
        rest.split_once(".tmp'").unwrap().0.to_owned()
    };
    let (first, second) = (token(), token());
    for token in [&first, &second] {
        let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        assert!(token.len() == 16 && token.bytes().all(hex), "{token}");
    }
    assert_ne!(first, second);
    assert_eq!(dir.names(), ["d"]);
}

#[test]
fn only_one_of_many_creators_wins() {
    let _alone = alone();
    let dir = Scratch::new();
    let won: Vec<i64> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|n| {
                let root = &dir.0;
                scope.spawn(move || (n, runtime::create_json(root, "r", &Value::int(n))))
            })
            .collect();
        threads
            .into_iter()
            .filter_map(|thread| match thread.join().unwrap() {
                (n, Ok(_)) => Some(n),
                (_, Err(e)) => {
                    assert_eq!(e.class_name(), "FileExistsError");
                    None
                }
            })
            .collect()
    });
    assert_eq!(won.len(), 1);
    let text = std::fs::read_to_string(dir.0.join("r")).unwrap();
    assert_eq!(text, format!("{}\n", won[0]));
    assert_eq!(dir.names(), ["r"]);
}

/// `UsageLockTest`, against Python's `flock` in both directions, for the three locks.
#[test]
fn the_locks_exclude_python_and_are_released_on_drop() {
    let _alone = alone();
    if !python::available() {
        return;
    }
    let dir = Scratch::new();
    let take = "import fcntl, sys\n\
                file = open(sys.argv[1])\n\
                try:\n    fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)\n\
                except BlockingIOError:\n    sys.exit(45)";
    let python_can_take = |file: &str| {
        let python = Command::new("python3")
            .args(["-c", take])
            .arg(dir.0.join(file))
            .status();
        match python.unwrap().code() {
            Some(0) => true,
            Some(45) => false,
            other => panic!("the Python process ended with {other:?}"),
        }
    };
    let settings = dir.0.join("settings.json");
    let usage = runtime::usage_lock(&dir.0).unwrap();
    let builds = runtime::builds_lock(&dir.0, runtime::BUILDS_LOCK_NAME).unwrap();
    let held = runtime::settings_lock(&settings).unwrap();
    assert_eq!(held.path(), settings);
    let files = [
        runtime::USAGE_LOCK_NAME,
        runtime::BUILDS_LOCK_NAME,
        "settings.json.lock",
    ];
    assert_eq!(files.map(python_can_take), [false; 3]);
    drop((usage, builds, held));
    assert_eq!(files.map(python_can_take), [true; 3]);

    // The other direction: Rust waits for Python, which holds the lock for half a second.
    let hold = "import fcntl, sys, time\n\
                file = open(sys.argv[1])\n\
                fcntl.flock(file, fcntl.LOCK_EX)\n\
                print('held', flush=True)\n\
                time.sleep(0.5)\n\
                open(sys.argv[2], 'w').close()";
    let mut python = Command::new("python3")
        .args(["-c", hold])
        .args([dir.0.join(files[0]), dir.0.join("done")])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = [0; 5];
    std::io::Read::read_exact(python.stdout.as_mut().unwrap(), &mut said).unwrap();
    let _usage = runtime::usage_lock(&dir.0).unwrap();
    assert!(dir.0.join("done").exists(), "the lock did not wait");
    assert!(python.wait().unwrap().success());
}

#[test]
fn a_second_holder_waits_for_the_first() {
    let _alone = alone();
    let dir = Scratch::new();
    let first = runtime::usage_lock(&dir.0).unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let _second = runtime::usage_lock(&dir.0).unwrap();
            sender.send(()).unwrap();
        });
        assert!(receiver.recv_timeout(Duration::from_millis(200)).is_err());
        drop(first);
        receiver.recv_timeout(Duration::from_secs(30)).unwrap();
    });
}

#[test]
fn the_own_process_group_is_never_signalable() {
    let _alone = alone();
    if !python::available() {
        return;
    }
    // A child is in this process's group.
    let own = Command::new("python3")
        .args(["-c", "import os; print(os.getpgrp())"])
        .output()
        .unwrap();
    let own = String::from_utf8(own.stdout).unwrap().trim().to_owned();
    assert!(!runtime::signalable_group(&Value::Int(own.clone())));
    let other = own.parse::<i64>().unwrap() + 1;
    assert!(runtime::signalable_group(&Value::int(other)));

    // In a pid namespace with the outer /proc the group has two ids; `getpgrp` is the inner one.
    let script = r#"
import json, os, subprocess, sys
os.setpgid(0, 0)
own = os.getpgrp()
for pgid in (own, own + 1):
    request = json.dumps({"op": "runtime.signalable_group", "args": [pgid]}).encode()
    print(subprocess.run([sys.argv[1]], input=request, capture_output=True).stdout.decode().split()[1])
"#;
    let made = namespace::unshare(&["--pid", "--fork"], "[ $$ = 1 ]");
    let made = made.expect("no PID namespace can be made here; this test must not pass without");
    let done = Command::new(made[0])
        .args(&made[1..])
        // `sudo` has a search path of its own.
        .args(["env", &format!("PATH={}", std::env::var("PATH").unwrap())])
        .args(["sh", "-c", "python3 -c \"$1\" \"$2\"; exit $?", "sh"])
        .args([script, SHIM])
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{errors}");
    assert_eq!(String::from_utf8(done.stdout).unwrap(), "false\ntrue\n");
}

#[test]
fn a_copy_leaves_out_what_is_not_a_file_a_directory_or_a_link() {
    let _alone = alone();
    let dir = Scratch::new();
    let src = dir.0.join("src");
    std::fs::create_dir(&src).unwrap();
    let fifo = Command::new("mkfifo").arg(src.join("fifo")).status();
    assert!(fifo.unwrap().success());
    let _socket = std::os::unix::net::UnixListener::bind(src.join("socket")).unwrap();
    std::fs::write(src.join("file"), "x").unwrap();
    std::fs::set_permissions(src.join("file"), PermissionsExt::from_mode(0o6751)).unwrap();
    // A name that is not UTF-8 sorts by its surrogate escape, after U+D7FF and before U+E000.
    let odd = std::ffi::OsStr::from_bytes(b"\xff");
    std::fs::write(src.join(odd), "odd").unwrap();
    std::fs::write(src.join("\u{d7ff}"), "").unwrap();
    std::fs::write(src.join("\u{e000}"), "").unwrap();
    let mut asked = Vec::new();
    let dst = runtime::copy_tree(&dir.0, &src, "dst", &mut |rel, _| {
        asked.push(rel.to_owned());
        false
    })
    .unwrap();
    let expected: [&[u8]; 6] = [
        b"fifo",
        b"file",
        b"socket",
        "\u{d7ff}".as_bytes(),
        b"\xff",
        "\u{e000}".as_bytes(),
    ];
    let asked: Vec<&[u8]> = asked.iter().map(|rel| rel.as_bytes()).collect();
    assert_eq!(asked, expected);
    assert_eq!(std::fs::read_dir(&dst).unwrap().count(), 4);
    assert_eq!(mode(&dst.join("file")), 0o6751);
    assert_eq!(std::fs::read(dst.join(odd)).unwrap(), b"odd");
}

#[test]
fn a_best_effort_write_survives_a_broken_stderr() {
    let _alone = alone();
    let dir = Scratch::new();
    let args = json!([".", "../x", {}]);
    let frame = shim(&dir.0, "exec 2>/dev/full", "runtime.best_effort", args);
    assert!(frame.starts_with("#json\n[[false,false],"), "{frame}");
}

/// `~` without `HOME` is the password entry's directory. Nothing is opened there.
#[test]
fn home_without_the_variable_is_the_password_entry() {
    let _alone = alone();
    if !python::available() {
        return;
    }
    let script = "import os\nos.environ.pop('HOME', None)\n\
                  print(os.path.realpath(os.path.expanduser('~/no-such-c2')), end='')";
    let expected = Command::new("python3")
        .args(["-c", script])
        .output()
        .unwrap();
    let dir = Scratch::new();
    let args = json!(["~/no-such-c2"]);
    let frame = shim(&dir.0, "unset HOME", "runtime.settings_target", args);
    let expected = String::from_utf8(expected.stdout).unwrap();
    assert_eq!(frame, format!("#str\n{expected}"));
    // An empty `HOME` counts: it is the root directory.
    let args = json!(["~/no-such-c2"]);
    let frame = shim(&dir.0, "export HOME=", "runtime.settings_target", args);
    assert_eq!(frame, "#str\n/no-such-c2");
}

/// The link comes before the removal, so an existing destination loses nothing on either side.
#[test]
fn an_exclusive_rename_moves_a_file_and_never_replaces_one() {
    let _alone = alone();
    let dir = Scratch::new();
    let read = |name: &str| std::fs::read_to_string(dir.0.join(name)).unwrap();
    std::fs::write(dir.0.join("a"), "a").unwrap();
    std::fs::write(dir.0.join("b"), "b").unwrap();
    let error = runtime::rename_exclusive(&dir.0, "a", "b").unwrap_err();
    assert!(error.is_a("FileExistsError"));
    assert_eq!((read("a"), read("b")), ("a".to_owned(), "b".to_owned()));
    runtime::rename_exclusive(&dir.0, "a", "c").unwrap();
    assert_eq!(dir.names(), ["b", "c"]);
    assert_eq!(read("c"), "a");
}

/// `test_an_absolute_path_inside_the_root_is_removed_and_one_outside_refused`, the first half.
#[test]
fn an_absolute_path_inside_the_root_is_removed() {
    let _alone = alone();
    let dir = Scratch::new();
    std::fs::create_dir_all(dir.0.join("in/x/y")).unwrap();
    runtime::remove_tree(&dir.0, dir.0.join("in/x"), &[]).unwrap();
    assert_eq!(dir.names(), ["in"]);
    assert_eq!(std::fs::read_dir(dir.0.join("in")).unwrap().count(), 0);
}

/// Python's docstring promises to refuse it; the code gives the directory the mode.
#[test]
fn restrict_to_owner_accepts_a_directory() {
    let _alone = alone();
    let dir = Scratch::new();
    std::fs::create_dir(dir.0.join("d")).unwrap();
    runtime::restrict_to_owner(&dir.0, "d").unwrap();
    assert_eq!(mode(&dir.0.join("d")), 0o600);
}
