//! `notifications --test` and `--version` as whole processes, where the parity cases cannot reach:
//! the key of an event is made from the time and the process, so a recording hides it, and a program
//! without build information is no side of a case.
//!
//! The hub is a server of this test on the loopback, and the key is made up.

#[allow(dead_code)] // the tests of the sender use the rest
mod notify_hub;
mod scratch_repo;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use notify_hub::{Hub, Step};
use scratch_repo::Folder;
use workflow_controller::identity::SOURCE_PIN_NAME;

/// Built without build information, as every build of the tests.
const UNKNOWN: &str = env!("CARGO_BIN_EXE_workflow-controller");
const KEY: &str = "c24c2-made-up-key";
/// The start of the key of the event that `--test` sends.
const TEST_KEY: &str = "wc-milestone_started-notifications-test-";

/// A home of its own, and settings that name the hub, a key file and one second for the retries.
struct Scene(Folder);

impl Scene {
    fn new(hub: &Hub) -> Self {
        let folder = Folder::new();
        for name in ["home", "tmp", "bin", "signalhub"] {
            fs::create_dir(folder.path().join(name)).unwrap();
        }
        let key = folder.write("lane.key", format!("{KEY}\n"));
        fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
        let settings = format!(
            r#"{{"schema_version": 1, "notifications": {{"url": "{}", "api_key_file": "{}", "retry_seconds": 1}}}}"#,
            hub.url,
            key.to_str().unwrap()
        );
        folder.write("settings.json", settings);
        Scene(folder)
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_program(UNKNOWN, args)
    }

    fn run_program(&self, program: &str, args: &[&str]) -> Output {
        Command::new(program)
            .args(args)
            .current_dir(self.0.path())
            .env_clear()
            .env("HOME", self.at("home"))
            .env("TMPDIR", self.at("tmp"))
            .env("PATH", self.at("bin"))
            .env("SIGNALHUB_CONFIG_DIR", self.at("signalhub"))
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }
}

fn out(done: &Output) -> String {
    String::from_utf8(done.stdout.clone()).unwrap()
}

fn shown(done: &Output) -> String {
    format!("{} {}", out(done), String::from_utf8_lossy(&done.stderr))
}

const TEST: [&str; 4] = ["--settings", "settings.json", "notifications", "--test"];

#[test]
fn a_second_test_is_a_new_event() {
    let hub = Hub::new();
    let scene = Scene::new(&hub);
    for _ in 0..2 {
        let done = scene.run(&TEST);
        assert_eq!(done.status.code(), Some(0), "{}", shown(&done));
        assert!(out(&done).contains("sent"), "{}", shown(&done));
        assert!(!shown(&done).contains(KEY));
    }
    let seen = hub.take();
    assert_eq!(seen.len(), 2);
    let keys: Vec<&String> = seen
        .iter()
        .map(|one| &one.headers["idempotency-key"])
        .collect();
    assert_ne!(keys[0], keys[1]);
    for one in &seen {
        assert!(
            one.headers["idempotency-key"].starts_with(TEST_KEY),
            "{one:?}"
        );
        assert_eq!(one.headers["authorization"], format!("Bearer {KEY}"));
        assert!(one.body.contains(r#""test":true"#) || one.body.contains(r#""test": true"#));
    }
}

#[test]
fn a_test_writes_nothing_under_the_runtime_root() {
    let hub = Hub::new();
    let scene = Scene::new(&hub);
    let args = [&["--runtime-dir", "runtime"][..], &TEST[..]].concat();
    let done = scene.run(&args);
    assert_eq!(done.status.code(), Some(0), "{}", shown(&done));
    assert_eq!(hub.take().len(), 1);
    assert!(!scene.at("runtime").exists());
    // Nor a copy of the program anywhere else in the scene.
    assert_eq!(fs::read_dir(scene.at("home")).unwrap().count(), 0);
}

#[test]
fn a_test_that_every_attempt_fails_exits_three() {
    let hub = Hub::new();
    let scene = Scene::new(&hub);
    hub.queue([Step::Status(500), Step::Status(500), Step::Status(500)]);
    let done = scene.run(&TEST);
    assert_eq!(done.status.code(), Some(3), "{}", shown(&done));
    assert!(out(&done).contains("failed"), "{}", shown(&done));
    let seen = hub.take();
    assert!(!seen.is_empty());
    // Every attempt is the same event.
    let first = &seen[0].headers["idempotency-key"];
    assert!(seen
        .iter()
        .all(|one| &one.headers["idempotency-key"] == first));
}

/// Python's test makes the pin fail; here a pin beside the program says nothing of it.
#[test]
fn a_program_that_cannot_say_what_it_is_still_answers_version() {
    let hub = Hub::new();
    let scene = Scene::new(&hub);
    fs::create_dir(scene.at("copy")).unwrap();
    let program = scene.at("copy/workflow-controller");
    if fs::hard_link(UNKNOWN, &program).is_err() {
        // Another process writes it, else a child of another test could still have it open.
        let copied = Command::new("cp").arg(UNKNOWN).arg(&program).status();
        assert!(copied.unwrap().success());
    }
    fs::write(scene.at("copy").join(SOURCE_PIN_NAME), "{}\n").unwrap();
    let done = scene.run_program(
        program.to_str().unwrap(),
        &["--runtime-dir", "rt", "--version"],
    );
    assert_eq!(done.status.code(), Some(0), "{}", shown(&done));
    assert!(done.stderr.is_empty(), "{}", shown(&done));
    let text = out(&done);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(lines[0].starts_with("workflow-controller "), "{text}");
    assert!(
        lines[1].starts_with("runtime: unidentified (the copy of the Controller at "),
        "{text}"
    );
    assert!(
        lines[1].ends_with("it may have been tampered with)"),
        "{text}"
    );
    assert!(!scene.at("rt").exists());
    assert!(hub.take().is_empty());

    // Without the pin it is a program that nobody installed, and says so.
    let done = scene.run(&["--runtime-dir", "rt", "--version"]);
    assert_eq!(done.status.code(), Some(0), "{}", shown(&done));
    assert!(
        out(&done)
            .lines()
            .nth(1)
            .unwrap()
            .starts_with("runtime: binary ("),
        "{}",
        shown(&done)
    );
    assert!(!scene.at("rt").exists());
}
