//! The restart of the whole program as its copy, and what else the frame of the command line does
//! as a process: the real `workflow-controller`, and the same built as a release.

mod namespace;
mod program;
mod scratch_repo;

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{symlink, MetadataExt};
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use program::write_program;
use scratch_repo::Folder;
use workflow_controller::functional_review::{write_launchers, Interpreter, FAKE_PROGRAMS};
use workflow_controller::value::{loads, Value};

/// Built without build information, as every build of the tests.
const UNKNOWN: &str = env!("CARGO_BIN_EXE_workflow-controller");
const RELEASE: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-cli");
const HANDOFF: &str = "WORKFLOW_CONTROLLER_EXEC_HANDOFF";
const LIMIT: Duration = Duration::from_secs(60);

/// A home, a runtime root `rt` and a `bin` with a stand-in of `claude` that no launch can use.
struct Scene(Folder);

impl Scene {
    fn new() -> Self {
        let folder = Folder::new();
        for name in ["home", "tmp", "bin", "rt"] {
            fs::create_dir(folder.path().join(name)).unwrap();
        }
        let claude = folder.path().join("bin/claude");
        write_program(&claude, "#!/bin/sh\nexit 9\n");
        Scene(folder)
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn command(&self, program: &str, args: &[&str]) -> Command {
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(self.0.path())
            .env_clear()
            .env("HOME", self.at("home"))
            .env("TMPDIR", self.at("tmp"))
            .env("PATH", self.at("bin"))
            .stdin(Stdio::null());
        command
    }

    fn run(&self, program: &str, args: &[&str]) -> Output {
        self.command(program, args).output().unwrap()
    }

    fn copies(&self) -> Vec<PathBuf> {
        let listed = fs::read_dir(self.at("rt/binary")).unwrap();
        listed.map(|entry| entry.unwrap().path()).collect()
    }

    fn identity(&self) -> Value {
        loads(&fs::read_to_string(self.at("rt/identity.json")).unwrap()).unwrap()
    }
}

fn err(done: &Output) -> String {
    String::from_utf8(done.stderr.clone()).unwrap()
}

/// The refusal that `verify-claude` gives for the stand-in, at the end of everything before it.
const REACHED: &str = "is not a readable native (ELF) claude build";
const VERIFY: [&str; 3] = ["--runtime-dir", "rt", "verify-claude"];

#[test]
fn a_command_that_writes_goes_on_as_the_copy() {
    let scene = Scene::new();
    let done = scene.run(RELEASE, &VERIFY);
    assert_eq!(done.status.code(), Some(20));
    assert!(err(&done).contains(REACHED), "{}", err(&done));
    let copies = scene.copies();
    assert_eq!(copies.len(), 1);
    let identity = scene.identity();
    let shown = |name: &str| match identity.get(name) {
        Some(Value::Str(text)) => text.clone(),
        other => panic!("{name}: {other:?}"),
    };
    assert_eq!(shown("source_root"), copies[0].to_str().unwrap());
    assert_eq!(shown("origin_source_root"), RELEASE);
    assert_eq!(identity.get("exec_depth"), Some(&Value::int(1)));
    // The settings file is left alone, and nothing went into the home.
    assert_eq!(fs::read_dir(scene.at("home")).unwrap().count(), 0);

    // The copy started by hand is pinned already.
    let copy = copies[0].join("workflow-controller");
    let done = scene.run(copy.to_str().unwrap(), &VERIFY);
    assert!(err(&done).contains(REACHED), "{}", err(&done));
    assert_eq!(scene.copies().len(), 1);
    assert_eq!(scene.identity().get("exec_depth"), Some(&Value::int(0)));
}

/// The settings file is a pipe, so the copy waits where it reads it.
#[test]
fn the_copy_gets_the_environment_the_arguments_and_the_streams_and_nothing_else() {
    let scene = Scene::new();
    let made = Command::new("/usr/bin/mkfifo")
        .arg(scene.at("s.json"))
        .status();
    assert!(made.unwrap().success());
    let args = [
        "--runtime-dir=rt",
        "--settings",
        "s.json",
        "--json",
        "--settings=./s.json",
        "verify-claude",
    ];
    let child = scene
        .command(RELEASE, &args)
        .env("OWN", "value")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let proc = PathBuf::from(format!("/proc/{}", child.id()));
    let end = Instant::now() + LIMIT;
    let copy = loop {
        let exe = fs::read_link(proc.join("exe")).unwrap_or_default();
        if exe.starts_with(scene.at("rt/binary")) && scene.at("rt/identity.json").exists() {
            break exe;
        }
        assert!(Instant::now() < end, "{exe:?}");
        std::thread::sleep(Duration::from_millis(5));
    };
    let words = |name: &str| -> Vec<String> {
        let text = fs::read_to_string(proc.join(name)).unwrap();
        text.trim_end_matches('\0')
            .split('\0')
            .map(Into::into)
            .collect()
    };
    let root = scene.at("rt").to_str().unwrap().to_owned();
    let settings = scene.at("s.json").to_str().unwrap().to_owned();
    assert_eq!(
        words("cmdline")[1..],
        [
            "--runtime-dir",
            &root,
            "--settings",
            &settings,
            "--json",
            "verify-claude"
        ]
    );
    let environment = words("environ");
    let names: Vec<&str> = environment
        .iter()
        .map(|e| e.split('=').next().unwrap())
        .collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    // Without a locale, Python sets LC_CTYPE for itself, and hands it on.
    assert_eq!(
        sorted,
        ["HOME", "LC_CTYPE", "OWN", "PATH", "TMPDIR", HANDOFF]
    );
    assert!(environment.iter().any(|e| e == "LC_CTYPE=C.UTF-8"));
    let handoff = environment.iter().find(|e| e.starts_with(HANDOFF)).unwrap();
    let handoff = loads(&handoff[HANDOFF.len() + 1..]).unwrap();
    assert_eq!(handoff.get("exec_depth"), Some(&Value::int(1)));
    let digest = copy
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(handoff.get("tree_digest"), Some(&Value::Str(digest.into())));

    // Of the files that are open, none is one that the first program opened: the three streams, and
    // what the copy itself opened, its program and the pipe of its interrupt handler.
    let mut open: Vec<String> = fs::read_dir(proc.join("fd"))
        .unwrap()
        .filter_map(|entry| fs::read_link(entry.unwrap().path()).ok())
        .map(|to| to.to_string_lossy().into_owned())
        .filter(|to| to.starts_with('/'))
        .collect();
    open.sort();
    assert_eq!(open, ["/dev/null", copy.to_str().unwrap()]);

    fs::OpenOptions::new()
        .write(true)
        .open(scene.at("s.json"))
        .unwrap()
        .write_all(b"{}")
        .unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(err(&done).contains(REACHED), "{}", err(&done));
}

/// A script takes a lock and becomes the Controller: the lock is held until the command ends.
#[test]
fn a_lock_of_the_caller_is_held_until_the_command_ends() {
    let scene = Scene::new();
    let pipe = scene.at("s.json");
    let made = Command::new("/usr/bin/mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    let script = "exec 9>lock && /usr/bin/flock -n 9 && exec \"$0\" \"$@\"";
    let args = [
        "-c",
        script,
        RELEASE,
        "--runtime-dir=rt",
        "--settings=s.json",
        "verify-claude",
    ];
    let child = scene
        .command("/bin/sh", &args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let is_free = || {
        let mut other = scene.command("/usr/bin/flock", &["-n", "lock", "/bin/true"]);
        other.status().unwrap().success()
    };
    let end = Instant::now() + LIMIT;
    // The copy writes the record, and then waits for its settings.
    while !scene.at("rt/identity.json").exists() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!is_free());
    fs::write(&pipe, "{}").unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(err(&done).contains(REACHED), "{}", err(&done));
    assert!(is_free());
}

#[test]
fn no_settings_option_is_added_to_a_command_that_had_none() {
    let scene = Scene::new();
    let folder = scene.at("home/.config/workflow-controller");
    fs::create_dir_all(&folder).unwrap();
    let pipe = folder.join("settings.json");
    let made = Command::new("/usr/bin/mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    let mut child = scene
        .command(RELEASE, &VERIFY)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let file = PathBuf::from(format!("/proc/{}/cmdline", child.id()));
    let end = Instant::now() + LIMIT;
    while !scene.at("rt/identity.json").exists() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    let words = fs::read_to_string(file).unwrap();
    let root = scene.at("rt").to_str().unwrap().to_owned();
    assert!(
        words.ends_with(&format!("\0--runtime-dir\0{root}\0verify-claude\0")),
        "{words:?}"
    );
    fs::write(&pipe, "{}").unwrap();
    child.wait().unwrap();
}

#[test]
fn starters_at_the_same_time_end_with_one_copy() {
    let scene = Scene::new();
    let children: Vec<_> = (0..6)
        .map(|_| {
            let mut command = scene.command(RELEASE, &VERIFY);
            command
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in children {
        let done = child.wait_with_output().unwrap();
        assert!(err(&done).contains(REACHED), "{}", err(&done));
    }
    assert_eq!(scene.copies().len(), 1, "{:?}", scene.copies());
}

#[test]
fn a_program_without_build_information_runs_only_when_asked() {
    let scene = Scene::new();
    let done = scene.run(UNKNOWN, &VERIFY);
    assert_eq!(done.status.code(), Some(20));
    let expected = format!(
        "error: the installed program at {UNKNOWN} was built without verifiable source provenance \
         -- pass --allow-dirty-source to run it\n"
    );
    assert_eq!(err(&done), expected);
    assert!(!scene.at("rt/binary").exists() && !scene.at("rt/identity.json").exists());
    let args = [
        "--allow-dirty-source",
        "--runtime-dir",
        "rt",
        "verify-claude",
    ];
    let done = scene.run(UNKNOWN, &args);
    assert!(err(&done).contains(REACHED), "{}", err(&done));
    assert_eq!(scene.identity().get("source_commit"), Some(&Value::None));
}

#[test]
fn an_installation_through_a_link_names_the_file_itself() {
    let scene = Scene::new();
    let link = scene.at("bin/workflow-controller");
    symlink(RELEASE, &link).unwrap();
    let done = scene.run(link.to_str().unwrap(), &VERIFY);
    assert!(err(&done).contains(REACHED), "{}", err(&done));
    let origin = scene.identity().get("origin_source_root").cloned();
    assert_eq!(origin, Some(Value::Str(RELEASE.into())));
}

#[test]
fn a_copy_that_lost_its_pin_never_restarts_for_ever() {
    let scene = Scene::new();
    let done = scene
        .command(RELEASE, &VERIFY)
        .env(HANDOFF, "{\"exec_depth\": 1, \"source_kind\": \"binary\"}")
        .output()
        .unwrap();
    assert_eq!(done.status.code(), Some(20));
    assert!(
        err(&done).starts_with("error: already re-execed once"),
        "{}",
        err(&done)
    );
    assert!(!scene.at("rt/binary").exists());
}

#[test]
fn a_copy_whose_parent_made_another_one_is_refused() {
    let scene = Scene::new();
    scene.run(RELEASE, &VERIFY);
    let copy = scene.copies()[0].join("workflow-controller");
    fs::remove_file(scene.at("rt/identity.json")).unwrap();
    let done = scene
        .command(copy.to_str().unwrap(), &VERIFY)
        .env(HANDOFF, "{\"exec_depth\": 1, \"source_kind\": \"binary\"}")
        .output()
        .unwrap();
    assert_eq!(done.status.code(), Some(20));
    assert!(err(&done).contains("not the one that this run's parent recorded"));
    assert!(!scene.at("rt/identity.json").exists());
}

#[test]
fn the_exit_code_of_a_program_is_seen_whatever_started_the_controller() {
    let scene = Scene::new();
    let ignored = "--ignore-signal=CHLD";
    let start = |words: &[&str]| {
        let mut command = scene.command("/usr/bin/env", &[ignored]);
        let done = command.args(words).env("PATH", "/usr/bin:/bin").output();
        done.unwrap()
    };
    let status = start(&["cat", "/proc/self/status"]);
    let status = String::from_utf8(status.stdout).unwrap();
    assert!(ignores_children(&status), "SIGCHLD is not ignored");
    let done = start(&[RELEASE, "inspect", "home"]);
    assert_eq!(done.status.code(), Some(20), "{}", err(&done));
    let refused = "home is not a Git repository (or none of its parents is)";
    assert!(err(&done).contains(refused), "{}", err(&done));

    // A program that it starts does not inherit the ignored signal. A shell would set it itself.
    let script = "#!/usr/bin/python3 -IS\nstatus = open('/proc/self/status').read()\n\
                  open(__file__ + '.seen', 'w').write(status)\nraise SystemExit(128)\n";
    write_program(&scene.at("bin/git"), script);
    let path = format!("{}:/usr/bin:/bin", scene.at("bin").display());
    let mut command = scene.command("/usr/bin/env", &["--ignore-signal=CHLD", RELEASE]);
    command.args(["inspect", "home"]).env("PATH", path);
    let done = command.output().unwrap();
    let seen = fs::read_to_string(scene.at("bin/git.seen"));
    let seen = seen.unwrap_or_else(|error| panic!("Git did not run: {error}, {}", err(&done)));
    assert!(!ignores_children(&seen), "{seen}");
}

/// Whether SIGCHLD is ignored by the process with this `/proc/<pid>/status`.
fn ignores_children(status: &str) -> bool {
    let ignored = status.lines().find_map(|line| line.strip_prefix("SigIgn:"));
    let ignored = u64::from_str_radix(ignored.unwrap().trim(), 16).unwrap();
    ignored >> 16 & 1 == 1
}

/// Run the release with `args` in a mount namespace, after the `mount` of a shell.
fn after_mount(scene: &Scene, mount: &str, args: &[&str]) -> Output {
    let made = namespace::unshare(&["--mount"], "mount -t tmpfs none /proc");
    let made = made.expect("no mount namespace can be made here; this test must not pass without");
    let own = |name: &str, folder: &str| format!("{name}={}", scene.at(folder).display());
    // `sudo` would not pass the variables on.
    Command::new(made[0])
        .args(&made[1..])
        .args(["env", "-i", &own("HOME", "home"), &own("TMPDIR", "tmp")])
        .args(["PATH=/usr/sbin:/usr/bin:/sbin:/bin", "sh", "-c"])
        .args([&format!("{mount} && exec \"$@\""), "sh", RELEASE])
        .args(args)
        .current_dir(scene.0.path())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// A Python Controller works in the same root: its snapshots are not looked at.
#[test]
fn the_snapshots_of_python_are_left_alone() {
    let scene = Scene::new();
    let pin = scene.0.write("rt/source/0123/SOURCE_PIN.json", "{");
    let done = scene.run(RELEASE, &VERIFY);
    assert!(err(&done).contains(REACHED), "{}", err(&done));
    assert_eq!(fs::read_to_string(pin).unwrap(), "{");
    assert_eq!(fs::read_dir(scene.at("rt/source")).unwrap().count(), 1);
}

#[test]
fn a_runtime_root_that_runs_no_programs_is_refused_by_name() {
    let scene = Scene::new();
    let done = after_mount(&scene, "mount -t tmpfs -o noexec none rt", &VERIFY);
    assert_eq!(done.status.code(), Some(20), "{}", err(&done));
    let root = scene.at("rt");
    let root = root.to_str().unwrap();
    let message = format!(
        "error: the runtime root at {root} is on a file system that runs no programs ({root} is \
         mounted noexec), so the Controller's copy there cannot start -- give another place with \
         --runtime-dir\n"
    );
    assert_eq!(err(&done), message);
}

/// The version is read from the program's own file, so without `/proc` it says that it cannot tell.
#[test]
fn the_version_and_the_help_are_answered_without_proc() {
    let scene = Scene::new();
    let unidentified =
        "workflow-controller unknown\nruntime: unidentified ([Errno 2] No such file \
                        or directory: '/proc/self/exe')\n";
    let help = scene.run(RELEASE, &["--help"]).stdout;
    let help = String::from_utf8(help).unwrap();
    assert!(!help.is_empty());
    for (asked, answer) in [("--version", unidentified), ("--help", &help)] {
        let mount = "mount -t tmpfs none /proc && [ ! -e /proc/self ]";
        let done = after_mount(&scene, mount, &[asked]);
        assert_eq!(done.status.code(), Some(0), "{}", err(&done));
        assert_eq!(String::from_utf8(done.stdout).unwrap(), answer);
        assert!(done.stderr.is_empty());
    }
}

/// Python ends here with an uncaught error of the encoder, so with 1 too.
#[test]
fn a_path_that_no_record_can_hold_is_refused_by_name() {
    use std::os::unix::ffi::OsStrExt;
    let scene = Scene::new();
    let folder = scene.0.path().join(std::ffi::OsStr::from_bytes(b"r\xff"));
    let done = scene
        .command(RELEASE, &["--runtime-dir"])
        .arg(folder)
        .arg("verify-claude")
        .output();
    let done = done.unwrap();
    assert_eq!(done.status.code(), Some(1), "{}", err(&done));
    assert!(
        err(&done).contains("the path of the runtime root"),
        "{}",
        err(&done)
    );
}

/// The locales need not be installed: the port asks for none of them.
#[test]
fn a_path_is_printed_as_its_bytes_in_every_locale() {
    use std::os::unix::ffi::OsStrExt;
    let scene = Scene::new();
    let file = scene
        .0
        .path()
        .join(std::ffi::OsStr::from_bytes(b"s\xff.toml"));
    for locale in ["C", "C.UTF-8", "en_US.UTF-8", "de_DE.ISO-8859-1"] {
        let mut command = scene.command(RELEASE, &["--settings"]);
        command.arg(&file).args(["settings", "path"]);
        let done = command.env("LC_ALL", locale).output().unwrap();
        assert_eq!(done.status.code(), Some(0), "{locale}: {}", err(&done));
        let line = [file.as_os_str().as_bytes(), b"\n"].concat();
        assert_eq!(done.stdout, line, "{locale}");
    }
}

#[test]
fn a_stdout_that_cannot_be_written_changes_no_exit_code() {
    let scene = Scene::new();
    let only_read = fs::File::open("/dev/null").unwrap();
    let mut command = scene.command(RELEASE, &["settings", "path"]);
    let done = command.stdout(only_read).output().unwrap();
    assert_eq!((done.status.code(), err(&done).as_str()), (Some(0), ""));
}

/// `bwrap` stands for a step that takes long.
#[test]
fn a_ctrl_c_ends_the_program_as_the_signal_does() {
    let scene = Scene::new();
    fs::write(scene.at("bin/claude"), "\u{7f}ELF").unwrap();
    let ready = scene.at("ready");
    let bwrap = format!("#!/bin/sh\n: > '{}'\nexec /bin/sleep 60\n", ready.display());
    write_program(&scene.at("bin/bwrap"), &bwrap);
    write_program(&scene.at("bin/socat"), "#!/bin/sh\nexit 0\n");
    let mut child = scene
        .command(RELEASE, &VERIFY)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let end = Instant::now() + LIMIT;
    while !ready.exists() && child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    let pid = child.id().to_string();
    let sent = Command::new("/bin/kill").args(["-INT", &pid]).status();
    assert!(sent.unwrap().success());
    let status = child.wait().unwrap();
    let mut text = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    assert_eq!((status.signal(), text.as_str()), (Some(2), ""));
}

/// Not a test of its own: the next one starts it to write the launchers.
#[test]
fn write_launchers_when_asked() {
    let Some(root) = std::env::var_os("LAUNCHERS_IN").map(PathBuf::from) else {
        return;
    };
    let own = Interpreter::own_program(RELEASE.as_ref());
    write_launchers(&root, "sbx".as_ref(), &root.join("logs"), own).unwrap();
}

/// Another process writes them, as [`write_program`] does it, so that no child of another test has one
/// of them open when it is started.
#[test]
fn the_launchers_of_a_sandbox_start_the_program_itself() {
    let scene = Scene::new();
    let logs = scene.at("logs");
    fs::create_dir(&logs).unwrap();
    let mut writer = Command::new(std::env::current_exe().unwrap());
    let written = writer
        .args(["--exact", "write_launchers_when_asked"])
        .env("LAUNCHERS_IN", scene.0.path())
        .output()
        .unwrap();
    assert!(written.status.success(), "{written:?}");
    for name in FAKE_PROGRAMS {
        let launcher = scene.at("sbx/bin").join(name);
        assert_eq!(fs::metadata(&launcher).unwrap().mode() & 0o777, 0o755);
        let done = scene.run(launcher.to_str().unwrap(), &["pr", "it's"]);
        assert_eq!(done.status.code(), Some(127), "{}", err(&done));
        assert!(
            err(&done).contains("a stand-in that refuses"),
            "{}",
            err(&done)
        );
        let log = fs::read_to_string(logs.join(format!("{name}.jsonl"))).unwrap();
        let line = loads(log.trim_end()).unwrap();
        let argv = ["pr", "it's"].map(|word| Value::Str(word.into()));
        assert_eq!(line.get("argv"), Some(&Value::List(argv.into())));
    }
}

#[test]
fn a_stand_in_logs_its_call_and_refuses() {
    let scene = Scene::new();
    let log = scene.at("gh.jsonl");
    for args in [&["pr", "view"][..], &[]] {
        let args = [&["--internal-stand-in", "gh"], args].concat();
        let done = scene
            .command(RELEASE, &args)
            .env("FUNCTIONAL_FAKE_LOG", &log)
            .output()
            .unwrap();
        assert_eq!(done.status.code(), Some(127));
        assert_eq!(
            err(&done),
            "gh: not available in the functional tester's sandbox (a stand-in that refuses and \
             logs; there is no network, no real GitHub, no real claude, codex or ssh)\n"
        );
    }
    let cwd = scene.0.path().to_str().unwrap();
    let line = |argv: &str| format!("{{\"argv\": {argv}, \"cwd\": \"{cwd}\", \"name\": \"gh\"}}\n");
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        line("[\"pr\", \"view\"]") + &line("[]")
    );
    // Another name is an ordinary argument, which the parser refuses.
    let done = scene.run(RELEASE, &["--internal-stand-in", "git"]);
    assert_eq!(done.status.code(), Some(2));
}

#[test]
fn the_gate_of_the_usage_budget_makes_no_copy_of_the_program() {
    let scene = Scene::new();
    let done = scene.run(RELEASE, &["--runtime-dir", "rt", "usage", "--check"]);
    assert_eq!(
        (done.status.code(), done.stdout.as_slice()),
        (Some(0), &b"go\n"[..])
    );
    let listed = fs::read_dir(scene.at("rt")).unwrap();
    let mut names: Vec<_> = listed.map(|entry| entry.unwrap().file_name()).collect();
    names.sort();
    assert_eq!(names, ["usage.json", "usage.lock"]);
    assert!(!scene.at("home/.config/workflow-controller").exists());
}
