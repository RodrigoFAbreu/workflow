//! The self-copy of the Controller: the steps of [`materialise`], what a crash after each leaves,
//! the start of a copy, and what the copy checks of itself. The whole restart of the real program
//! is in `cli_restart.rs`.

mod program;
mod scratch_repo;

use std::fs::{self, File};
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use program::write_program;
use scratch_repo::Folder;
use workflow_controller::binary_info::Given;
use workflow_controller::errors::ErrorKind;
use workflow_controller::handoff::detect;
use workflow_controller::identity::{
    ControllerIdentity, RUNTIME_KIND_BINARY, SOURCE_KIND_BINARY, SOURCE_KIND_UNPINNED,
};
use workflow_controller::runtime::Raised;
use workflow_controller::self_copy::{
    identity, materialise, start, Copy, NotStarted, OwnProgram, Step, PROGRAM, STEPS,
};
use workflow_controller::value::{loads, Value};
use workflow_core::clock::FixedClock;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_platform::process::Interrupts;

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const RELEASE: Given = Given {
    version: Some("2.3.4"),
    commit: Some(COMMIT),
    dirty: Some("false"),
    release_tag: Some("v2.3.4"),
};
const DIRTY: Given = Given {
    dirty: None,
    release_tag: None,
    ..RELEASE
};
static BLOCK: [u8; RELEASE.size()] = RELEASE.block();
static DIRTY_BLOCK: [u8; DIRTY.size()] = DIRTY.block();

/// The variables that tell this test program to crash in the middle of a copy.
const CRASH_AFTER: &str = "C23A_CRASH_AFTER";
const CRASH_IN: &str = "C23A_CRASH_IN";

fn clock() -> FixedClock {
    FixedClock::from_stamp("2026-01-02T03:04:05Z").unwrap()
}

/// An installed program, which prints its arguments, and an empty runtime root.
struct Scene(Folder);

impl Scene {
    fn new() -> Self {
        let folder = Folder::new();
        fs::create_dir(folder.path().join("rt")).unwrap();
        install(&folder.path().join("installed"), "one");
        Scene(folder)
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn own(&self) -> OwnProgram {
        own(&self.at("installed"), &BLOCK)
    }

    fn copy(&self) -> Result<Copy, Raised> {
        materialise(&self.own(), &self.at("rt"), false, &clock(), &|_| {})
    }

    /// The names below `binary/`.
    fn copies(&self) -> Vec<String> {
        let listed = fs::read_dir(self.at("rt/binary")).unwrap();
        let mut names: Vec<String> = listed
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

fn install(path: &Path, word: &str) {
    write_program(path, &format!("#!/bin/sh\necho {word} \"$@\"\n"));
}

fn own(path: &Path, block: &[u8]) -> OwnProgram {
    OwnProgram::of(File::open(path).unwrap(), path.to_owned(), block).unwrap()
}

fn refusal(error: Raised) -> String {
    match error {
        Raised::Refusal(error) => {
            assert_eq!(error.kind, ErrorKind::SourceSnapshotError, "{error}");
            error.message
        }
        Raised::Exception(error) => panic!("not a refusal: {error:?}"),
    }
}

/// What found the fault: the start that wanted a copy, or the copy itself.
fn found_by(error: &Raised) -> String {
    let Raised::Refusal(error) = error else {
        panic!("not a refusal: {error:?}");
    };
    text(&Value::Dict(error.evidence.clone()), "raised_by").to_owned()
}

fn pin_of(copy: &Copy) -> Value {
    let path = copy.program.with_file_name("SOURCE_PIN.json");
    loads(&fs::read_to_string(path).unwrap()).unwrap()
}

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    match value.get(name) {
        Some(Value::Str(text)) => text,
        other => panic!("{name}: {other:?}"),
    }
}

#[test]
fn a_copy_has_the_bytes_the_name_and_the_pin_of_the_program() {
    let scene = Scene::new();
    let copy = scene.copy().unwrap();
    let bytes = fs::read(scene.at("installed")).unwrap();
    assert_eq!(fs::read(&copy.program).unwrap(), bytes);
    assert_eq!(copy.digest, sha256_hex(&bytes));
    let place = scene.at("rt/binary").join(&copy.digest).join(PROGRAM);
    assert_eq!(copy.program, fs::canonicalize(place).unwrap());
    let mode = fs::metadata(&copy.program).unwrap().mode() & 0o777;
    assert_eq!(mode, 0o500);
    let pin = pin_of(&copy);
    assert_eq!(text(&pin, "tree_digest"), copy.digest);
    assert_eq!(text(&pin, "source_commit"), COMMIT);
    assert_eq!(text(&pin, "version"), "2.3.4");
    let origin = scene.at("installed");
    assert_eq!(text(&pin, "origin_source_root"), origin.to_str().unwrap());
    assert_eq!(scene.copies(), [copy.digest]);
}

#[test]
fn a_second_start_uses_the_copy_again_and_names_its_own_origin() {
    let scene = Scene::new();
    let first = scene.copy().unwrap();
    let inode = fs::metadata(&first.program).unwrap().ino();
    let elsewhere = scene.at("elsewhere");
    fs::copy(scene.at("installed"), &elsewhere).unwrap();
    let other = own(&elsewhere, &BLOCK);
    let second = materialise(&other, &scene.at("rt"), false, &clock(), &|_| {}).unwrap();
    assert_eq!(fs::metadata(&second.program).unwrap().ino(), inode);
    let pin = pin_of(&second);
    assert_eq!(
        text(&pin, "origin_source_root"),
        elsewhere.to_str().unwrap()
    );
    assert_eq!(scene.copies(), [second.digest]);
}

#[test]
fn a_pin_that_cannot_be_renewed_leaves_the_copy_as_it_was() {
    let scene = Scene::new();
    let copy = scene.copy().unwrap();
    let folder = copy.program.parent().unwrap();
    let names = || -> Vec<_> {
        let listed = fs::read_dir(folder).unwrap();
        let mut names: Vec<_> = listed.map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let before = names();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
    let failed = scene.copy();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(failed.is_err());
    assert_eq!(names(), before);
    assert_eq!(scene.copies(), [copy.digest.as_str()]);
    assert_eq!(scene.copy().unwrap().digest, copy.digest);
}

#[test]
fn an_upgrade_makes_a_copy_beside_the_old_one() {
    let scene = Scene::new();
    let old = scene.copy().unwrap();
    install(&scene.at("new"), "two");
    fs::rename(scene.at("new"), scene.at("installed")).unwrap();
    let new = scene.copy().unwrap();
    assert_ne!(old.digest, new.digest);
    assert_eq!(scene.copies().len(), 2);
    assert!(old.program.exists());
}

#[test]
fn a_program_that_was_replaced_after_its_start_is_not_copied() {
    let scene = Scene::new();
    let running = scene.own();
    let refused = || {
        let result = materialise(&running, &scene.at("rt"), false, &clock(), &|_| {});
        refusal(result.unwrap_err())
    };
    install(&scene.at("new"), "two");
    fs::rename(scene.at("new"), scene.at("installed")).unwrap();
    assert!(refused().contains("run the command again"));
    fs::remove_file(scene.at("installed")).unwrap();
    assert!(refused().contains("run the command again"));
    assert!(!scene.at("rt/binary").exists());
}

#[test]
fn a_build_that_no_commit_names_needs_the_option() {
    let scene = Scene::new();
    let program = own(&scene.at("installed"), &DIRTY_BLOCK);
    let copy = |allow| materialise(&program, &scene.at("rt"), allow, &clock(), &|_| {});
    let Err(Raised::Refusal(refused)) = copy(false) else {
        panic!("it was copied");
    };
    assert_eq!(refused.kind, ErrorKind::DirtyControllerSourceError);
    let message = "was built from uncommitted changes -- pass --allow-dirty-source to run it";
    assert!(refused.message.ends_with(message), "{}", refused.message);
    assert!(!scene.at("rt/binary").exists());
    // Then the pin claims no commit.
    let pin = pin_of(&copy(true).unwrap());
    assert_eq!(pin.get("source_commit"), Some(&Value::None));
}

#[test]
fn nothing_is_written_through_a_link_out_of_the_runtime_root() {
    let scene = Scene::new();
    fs::create_dir(scene.at("outside")).unwrap();
    symlink(scene.at("outside"), scene.at("rt/binary")).unwrap();
    match scene.copy() {
        Err(Raised::Refusal(error)) => {
            assert_eq!(error.kind, ErrorKind::RuntimeContainmentError);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(fs::read_dir(scene.at("outside")).unwrap().count(), 0);
}

#[test]
fn a_copy_that_somebody_changed_is_refused_and_left_alone() {
    type Change = fn(&Path);
    let changes: [(&str, Change); 9] = [
        ("cut short", |program| {
            fs::set_permissions(program, fs::Permissions::from_mode(0o700)).unwrap();
            let file = File::options().write(true).open(program).unwrap();
            file.set_len(5).unwrap();
        }),
        ("another program", |program| {
            fs::remove_file(program).unwrap();
            install(program, "evil");
        }),
        (
            "another program with its own digest in the pin",
            |program| {
                let old = sha256_hex(&fs::read(program).unwrap());
                fs::remove_file(program).unwrap();
                install(program, "evil");
                let new = sha256_hex(&fs::read(program).unwrap());
                let pin = program.with_file_name("SOURCE_PIN.json");
                let text = fs::read_to_string(&pin).unwrap();
                fs::write(&pin, text.replace(&old, &new)).unwrap();
            },
        ),
        ("a folder", |program| {
            fs::remove_file(program).unwrap();
            fs::create_dir(program).unwrap();
        }),
        ("a link to the same bytes", |program| {
            let moved = program.with_file_name("moved");
            fs::rename(program, &moved).unwrap();
            symlink(moved, program).unwrap();
        }),
        ("a FIFO without a writer", |program| {
            fs::remove_file(program).unwrap();
            assert!(Command::new("mkfifo")
                .arg(program)
                .status()
                .unwrap()
                .success());
        }),
        ("gone", |program| fs::remove_file(program).unwrap()),
        ("no pin", |program| {
            fs::remove_file(program.with_file_name("SOURCE_PIN.json")).unwrap();
        }),
        ("the pin of another", |program| {
            let pin = program.with_file_name("SOURCE_PIN.json");
            fs::write(pin, "{\"tree_digest\": \"0\"}").unwrap();
        }),
    ];
    for (name, change) in changes {
        let scene = Scene::new();
        let copy = scene.copy().unwrap();
        change(&copy.program);
        let error = scene.copy().unwrap_err();
        assert_eq!(found_by(&error), "materialise", "{name}");
        let message = refusal(error);
        assert!(
            message.contains("fails re-verification"),
            "{name}: {message}"
        );
        assert_eq!(scene.copies(), [copy.digest], "{name}");
    }
}

#[test]
fn something_else_in_the_place_of_the_copy_is_refused() {
    for make in [
        (|place: &Path| fs::create_dir(place).unwrap()) as fn(&Path),
        |place| fs::write(place, "").unwrap(),
        |place| symlink("/nowhere", place).unwrap(),
    ] {
        let scene = Scene::new();
        let digest = sha256_hex(&fs::read(scene.at("installed")).unwrap());
        fs::create_dir(scene.at("rt/binary")).unwrap();
        make(&scene.at("rt/binary").join(&digest));
        let message = refusal(scene.copy().unwrap_err());
        assert!(message.contains("fails re-verification"), "{message}");
        assert_eq!(scene.copies(), [digest]);
    }
}

/// Another starter names its copy while this one is about to.
#[test]
fn the_loser_of_a_race_uses_the_copy_of_the_winner() {
    let scene = Scene::new();
    let during = |step| {
        if step == Step::Pinned {
            scene.copy().unwrap();
        }
    };
    let own = scene.own();
    let copy = materialise(&own, &scene.at("rt"), false, &clock(), &during).unwrap();
    assert_eq!(scene.copies(), [copy.digest]);
}

#[test]
fn an_error_in_the_middle_leaves_no_temporary_folder() {
    let scene = Scene::new();
    let spoil = |step| {
        if step == Step::Copied {
            let names = scene.copies();
            let program = scene.at("rt/binary").join(&names[0]).join(PROGRAM);
            fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
            fs::write(&program, "spoilt").unwrap();
        }
    };
    let result = materialise(&scene.own(), &scene.at("rt"), false, &clock(), &spoil);
    let message = refusal(result.unwrap_err());
    assert!(message.contains("does not match the program"), "{message}");
    assert!(scene.copies().is_empty());
}

/// Not a test of its own: the next one starts it to crash.
#[test]
fn crash_when_asked() {
    let (Ok(after), Some(root)) = (std::env::var(CRASH_AFTER), std::env::var_os(CRASH_IN)) else {
        return;
    };
    let root = PathBuf::from(root);
    let crash = |step| {
        if format!("{step:?}") == after {
            let own = std::process::id().to_string();
            Command::new("/bin/kill")
                .args(["-9", &own])
                .status()
                .unwrap();
        }
    };
    let own = own(&root.join("installed"), &BLOCK);
    let _ = materialise(&own, &root.join("rt"), false, &clock(), &crash);
}

#[test]
fn after_a_crash_at_any_step_the_next_start_succeeds() {
    for step in STEPS {
        let scene = Scene::new();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "crash_when_asked"])
            .env(CRASH_AFTER, format!("{step:?}"))
            .env(CRASH_IN, scene.0.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.signal(), Some(9), "{step:?}");
        let digest = sha256_hex(&fs::read(scene.at("installed")).unwrap());
        // Only a whole copy ever has the name.
        let named = scene.copies().contains(&digest);
        assert_eq!(named, step == Step::Published, "{step:?}");
        let copy = scene.copy().unwrap();
        assert_eq!(copy.digest, digest);
        let left = scene.copies().len();
        let is_stray = matches!(step, Step::Copied | Step::Checked | Step::Pinned);
        assert_eq!(left, 1 + usize::from(is_stray), "{step:?}");
        let copied = own(&copy.program, &BLOCK);
        assert_eq!(
            identity(&copied, &clock()).unwrap().tree_digest,
            Some(digest)
        );
    }
}

#[test]
fn the_copy_knows_itself_and_the_installed_program_is_unpinned() {
    let scene = Scene::new();
    let installed = identity(&scene.own(), &clock()).unwrap();
    assert_eq!(installed.source_kind, SOURCE_KIND_UNPINNED);
    assert_eq!(installed.runtime_kind, RUNTIME_KIND_BINARY);
    assert_eq!(installed.origin_source_root, Some(scene.at("installed")));
    assert_eq!((installed.generation, installed.tree_digest), (None, None));

    let copy = scene.copy().unwrap();
    let pinned = identity(&own(&copy.program, &BLOCK), &clock()).unwrap();
    assert_eq!(pinned.source_kind, SOURCE_KIND_BINARY);
    assert_eq!(pinned.source_commit.as_deref(), Some(COMMIT));
    assert_eq!(pinned.origin_source_root, Some(scene.at("installed")));
    assert_eq!(pinned.generation, Some(Value::int(1)));
    assert_eq!(pinned.tree_digest, Some(copy.digest));
    assert_eq!(pinned.source_root, copy.program.parent().unwrap());
}

#[test]
fn a_copy_refuses_to_run_when_its_name_its_pin_or_its_bytes_changed() {
    let changed = |change: &dyn Fn(&Path) -> PathBuf| {
        let scene = Scene::new();
        let copy = scene.copy().unwrap();
        let program = change(&copy.program);
        let error = identity(&own(&program, &BLOCK), &clock()).unwrap_err();
        assert_eq!(found_by(&error), "pin");
        refusal(error)
    };
    let edit_pin = |program: &Path, from: &str, to: &str| {
        let pin = program.with_file_name("SOURCE_PIN.json");
        let text = fs::read_to_string(&pin).unwrap();
        assert!(text.contains(from), "{from}");
        fs::write(&pin, text.replace(from, to)).unwrap();
        program.to_owned()
    };
    let renamed = changed(&|program| {
        let folder = program.parent().unwrap();
        let other = folder.with_file_name("0".repeat(64));
        fs::rename(folder, &other).unwrap();
        other.join(PROGRAM)
    });
    assert!(renamed.contains("may have been tampered with"), "{renamed}");
    let rewritten = changed(&|program| {
        fs::remove_file(program).unwrap();
        install(program, "evil");
        program.to_owned()
    });
    assert!(rewritten.contains("may have been tampered with"));
    let commit = changed(&|program| edit_pin(program, COMMIT, &"f".repeat(40)));
    assert!(commit.contains("another"), "{commit}");
    let version =
        changed(&|program| edit_pin(program, "\"version\": \"2.3.4\"", "\"version\": \"9\""));
    assert!(version.contains("another"), "{version}");
    let generation =
        changed(&|program| edit_pin(program, "\"generation\": 1", "\"generation\": 2"));
    assert!(generation.contains("another"), "{generation}");
}

/// Not a test of its own: the next ones start it to become the copy.
#[test]
fn start_when_asked() {
    let Some(root) = std::env::var_os("C23A_START_IN").map(PathBuf::from) else {
        return;
    };
    let own = own(&root.join("installed"), &BLOCK);
    let copy = materialise(&own, &root.join("rt"), false, &clock(), &|_| {}).unwrap();
    let busy = std::env::var_os("C23A_BUSY").is_some();
    let mut writer = busy.then(|| {
        fs::set_permissions(&copy.program, fs::Permissions::from_mode(0o700)).unwrap();
        // It holds the file open for writing, and lets it go by itself.
        Command::new("/bin/sh")
            .args(["-c", "exec 3>>\"$1\"; echo; exec sleep \"$2\"", "sh"])
            .arg(&copy.program)
            .arg(std::env::var_os("C23A_BUSY").unwrap())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    });
    if let Some(writer) = &mut writer {
        use std::io::Read;
        let mut line = [0];
        writer
            .stdout
            .as_mut()
            .unwrap()
            .read_exact(&mut line)
            .unwrap();
    }
    let args = ["a b".into(), "".into()];
    let ended = start(&copy, &root.join("rt"), &args, 1, &Interrupts::never());
    if let Some(mut writer) = writer {
        let _ = writer.kill();
        let _ = writer.wait();
    }
    match ended {
        Err(NotStarted::Raised(error)) => eprintln!("REFUSED {error}"),
        other => eprintln!("OTHER {other:?}"),
    }
}

fn started(scene: &Scene, busy: Option<&str>) -> (String, String) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "start_when_asked", "--nocapture", "-q"])
        .env("C23A_START_IN", scene.0.path());
    if let Some(busy) = busy {
        command.env("C23A_BUSY", busy);
    }
    let done = command.output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (text(done.stdout), text(done.stderr))
}

#[test]
fn the_start_waits_for_a_file_that_somebody_still_writes_but_not_for_ever() {
    let scene = Scene::new();
    let (out, _) = started(&scene, Some("0.3"));
    assert!(out.ends_with("one a b \n"), "{out}");
    let (out, err) = started(&scene, Some("30"));
    assert!(!out.contains("one a b"), "{out}");
    assert!(
        err.contains("could not be started: Text file busy"),
        "{err}"
    );
}

/// The program that was installed since, as a [`Given`] with another generation in its block.
fn installed_with(path: &Path, given_block: &[u8], generation: &str, before: &[u8]) {
    let block = String::from_utf8(given_block.to_vec()).unwrap();
    let block = block.replace(
        "\"generation\":1}",
        &format!("\"generation\":{generation}}}"),
    );
    fs::write(path, [before, block.as_bytes(), b"\0rest"].concat()).unwrap();
}

#[test]
fn a_handoff_is_read_from_the_bytes_of_the_installed_program() {
    let scene = Scene::new();
    let copy = scene.copy().unwrap();
    let pinned: ControllerIdentity = identity(&own(&copy.program, &BLOCK), &clock()).unwrap();
    let origin = scene.at("installed");
    // The same bytes: nobody looks for a block, and here is none.
    assert_eq!(detect(&pinned, &origin).unwrap(), None);
    installed_with(&origin, &BLOCK, "1", b"new ");
    assert_eq!(detect(&pinned, &origin).unwrap(), None);
    installed_with(&origin, &BLOCK, "2", b"new ");
    let handoff = detect(&pinned, &origin).unwrap().unwrap();
    assert_eq!(handoff.to_generation, Value::int(2));
    assert_eq!(handoff.to_commit.as_deref(), Some(COMMIT));
    assert_eq!(handoff.to_version.as_deref(), Some("2.3.4"));
    assert_eq!(handoff.from_version.as_deref(), Some("2.3.4"));
    installed_with(&origin, &DIRTY_BLOCK, "2", b"new ");
    assert_eq!(detect(&pinned, &origin).unwrap().unwrap().to_commit, None);
    installed_with(&origin, &BLOCK, "0", b"old ");
    match detect(&pinned, &origin) {
        Err(Raised::Refusal(error)) => {
            assert_eq!(error.kind, ErrorKind::GenerationHandoffPendingError);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_installed_program_that_cannot_be_read_is_refused() {
    let scene = Scene::new();
    let copy = scene.copy().unwrap();
    let pinned = identity(&own(&copy.program, &BLOCK), &clock()).unwrap();
    let origin = scene.at("installed");
    let refused = || refusal(detect(&pinned, &origin).unwrap_err());
    fs::write(&origin, "no Controller").unwrap();
    assert!(refused().contains("holds 0 blocks"));
    installed_with(&origin, &BLOCK, "2", &BLOCK);
    assert!(refused().contains("holds 2 blocks"));
    fs::write(&origin, &BLOCK[..BLOCK.len() - 1]).unwrap();
    assert!(refused().contains("cut short"));
    fs::remove_file(&origin).unwrap();
    assert!(refused().contains("cannot be read"));
}
