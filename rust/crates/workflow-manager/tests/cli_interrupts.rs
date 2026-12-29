//! What no parity case can show: a Ctrl-C while the program waits for Git, for the release's
//! retention script or for the release source, while it writes an installation and while it
//! unpacks a package. It ends the program as a Ctrl-C does, and nothing is reported as a
//! finding. Once an installation is being written it is written completely.
//! And that no program which it starts gets a file that it inherited, and that the signal settings
//! of the caller change nothing.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use workflow_manager::install::{bootstrap, verify, Origin};
use workflow_manager::release::{Release, CLAUDE_TEMPLATE, GITIGNORE_TEMPLATE, STATE_TEMPLATES};
use workflow_platform::process::Interrupts;
use workflow_pyvalue::value::Value;

const SIGINT: i32 = 2;
/// Far longer than a test may take: what waits here is ended by the Ctrl-C.
const SLEEP: &str = "60";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sh(script: &str, arguments: &[&Path]) {
    let done = Command::new("/bin/sh")
        .args(["-c", script, "sh"])
        .args(arguments)
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
}

/// A release directory of `version` whose artifacts are these target paths, all with `content`.
fn release(folder: &Path, version: &str, artifacts: &[String], content: &str) {
    fs::create_dir(folder).unwrap();
    // Every artifact is the one file.
    fs::write(folder.join("payload"), content).unwrap();
    // With the marker, so that an update finds the section of the installed `CLAUDE.md` again.
    let template = "x\n<!-- workflow-manager:end -->\n";
    fs::write(folder.join("template"), template).unwrap();
    let record = |target: &str, location: &str, content: &str, digest: &str| {
        format!(
            r#"{{"target_path":"{target}","location":"{location}","sha256":"{digest}","size":{},"executable":false,"category":"distribution"}}"#,
            content.len()
        )
    };
    let payload = sha256(&folder.join("payload"));
    let artifacts: Vec<String> = artifacts
        .iter()
        .map(|target| record(target, "payload", content, &payload))
        .collect();
    let blank = sha256(&folder.join("template"));
    let templates: Vec<String> = STATE_TEMPLATES
        .iter()
        .chain(&[GITIGNORE_TEMPLATE, CLAUDE_TEMPLATE])
        .map(|target| record(target, "template", template, &blank))
        .collect();
    let manifest = format!(
        r#"{{"workflow_version":"{version}","upstream":{{}},"artifacts":[{}],"templates":[{}]}}"#,
        artifacts.join(","),
        templates.join(",")
    );
    fs::write(folder.join("manifest.json"), manifest).unwrap();
}

/// A folder with the release `release` of version 1.0.0, whose retention script sleeps, the
/// empty repository `target` and a pin file without releases.
fn prepared(name: &str) -> Scratch {
    let folder = std::env::temp_dir().join(format!("wm-int-{name}-{}", std::process::id()));
    fs::create_dir(&folder).unwrap();
    let scratch = Scratch(folder);
    let marker = scratch.0.join("started");
    let script = format!(
        "import time\nopen({:?}, 'w').close()\ntime.sleep({SLEEP})\n",
        marker.to_str().unwrap()
    );
    // Files of this test's own release, not of the repository.
    let installed = |name: &str| format!("scripts/{name}");
    let artifacts = [
        installed("workflow_retention.py"),
        installed("workflow_forge.py"),
    ];
    release(&scratch.0.join("release"), "1.0.0", &artifacts, &script);
    let target = scratch.0.join("target");
    fs::create_dir(&target).unwrap();
    sh(r#"git init -q "$1""#, &[&target]);
    fs::write(
        scratch.0.join("pins.json"),
        r#"{"schema_version":1,"repository":"a/b","releases":{}}"#,
    )
    .unwrap();
    scratch
}

/// [`prepared`], with `target` installed from the release.
fn installed(name: &str) -> Scratch {
    let scratch = prepared(name);
    let release = Release::new(&scratch.0.join("release")).unwrap();
    let from = Origin {
        release: &release,
        source: &Value::None,
    };
    let now = Some("2000-01-01T00:00:00Z");
    let target = scratch.0.join("target");
    bootstrap(&target, from, "full", false, now, &Interrupts::never()).unwrap();
    scratch
}

fn sha256(path: &Path) -> String {
    let done = Command::new("sha256sum").arg(path).output().unwrap();
    String::from_utf8(done.stdout).unwrap()[..64].to_owned()
}

/// Runs the program in its own process group, waits for `started`, sends SIGINT and checks how
/// it ended. `alone` sends it to the program only, not to what it started.
fn interrupted(
    scratch: &Scratch,
    arguments: &[&str],
    environment: &[(&str, String)],
    alone: bool,
    started: impl FnMut() -> bool,
) -> String {
    signalled(scratch, arguments, environment, alone, started, || {})
}

/// [`interrupted`], with `sent` called as soon as the signal is on its way.
fn signalled(
    scratch: &Scratch,
    arguments: &[&str],
    environment: &[(&str, String)],
    alone: bool,
    mut started: impl FnMut() -> bool,
    sent: impl FnOnce(),
) -> String {
    let program = env!("CARGO_BIN_EXE_workflow-manager-parity-cli");
    let mut command = Command::new("env");
    command
        .args(["--default-signal=INT", program, "--pins", "pins.json"])
        .args(["--release-cache", "cache"])
        .args(arguments)
        .current_dir(&scratch.0)
        .env_remove("WORKFLOW_MANAGER_PINNED_ONLY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    command.envs(environment.iter().map(|(name, value)| (name, value)));
    let mut child = command.spawn().unwrap();
    let begun = Instant::now();
    while !started() {
        if child.try_wait().unwrap().is_some() {
            panic!("ended by itself: {:?}", child.wait_with_output().unwrap());
        }
        assert!(begun.elapsed() < Duration::from_secs(30), "never started");
        std::thread::sleep(Duration::from_millis(1));
    }
    let id = child.id();
    let whom = if alone {
        format!("{id}")
    } else {
        format!("-{id}")
    };
    let killed = Command::new("kill")
        .args(["-s", "INT", "--", &whom])
        .status()
        .unwrap();
    sent();
    assert!(killed.success());
    let done = child.wait_with_output().unwrap();
    assert!(begun.elapsed() < Duration::from_secs(45), "waited it out");
    assert_eq!(done.status.signal(), Some(SIGINT), "{done:?}");
    let said = String::from_utf8_lossy(&done.stderr);
    assert!(!said.contains("error:"), "{said}");
    String::from_utf8_lossy(&done.stdout).into_owned()
}

/// A `git` that says in `started` that it runs, and then only sleeps: the environment to find it.
fn sleeping_git(scratch: &Scratch) -> ((&'static str, String), PathBuf) {
    let bin = scratch.0.join("bin");
    fs::create_dir(&bin).unwrap();
    let marker = scratch.0.join("git-started");
    let fake =
        format!(r#"printf '#!/bin/sh\n: >"%s"\nexec sleep {SLEEP}\n' "$2" >"$1"; chmod 755 "$1""#);
    sh(&fake, &[&bin.join("git"), &marker]);
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    (("PATH", path), marker)
}

/// The names in `folder`, without `.git`, and the bytes of each file: what a command could change.
fn contents(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(next) = folders.pop() {
        for entry in fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.ends_with(".git") {
                continue;
            }
            if path.is_dir() {
                folders.push(path.clone());
                found.push((path, Vec::new()));
            } else {
                let data = fs::read(&path).unwrap();
                found.push((path, data));
            }
        }
    }
    found.sort();
    found
}

#[test]
fn a_ctrl_c_during_git_is_no_finding() {
    let scratch = installed("git");
    let (path, marker) = sleeping_git(&scratch);
    let arguments = ["--release-dir", "release", "doctor", "target"];
    let printed = interrupted(&scratch, &arguments, &[path], false, || marker.exists());
    assert!(!printed.contains("matches"), "{printed}");
}

/// As Python's `close_fds`: whoever starts the program may have files open that are not for Git.
#[test]
fn a_file_that_the_program_inherited_goes_to_no_program() {
    let scratch = installed("open-files");
    let program = env!("CARGO_BIN_EXE_workflow-manager-parity-cli");
    // The shell writes the stand-in: a program that another test starts could hold a file that
    // this process has open for writing, and `git` could not be started then.
    let script = r#"cd "$1"; mkdir bin; printf '#!/bin/sh\n%s\nexit 1\n' "$3" >bin/git; chmod 755 bin/git
export WM_TEST_CALLS="$1/calls" PATH="$1/bin:$PATH"
exec 9>inherited; "$2" --pins pins.json --release-cache cache --release-dir release doctor target || :"#;
    let git = r#"echo "called $(readlink /proc/$$/fd/9)" >>"$WM_TEST_CALLS""#;
    sh(script, &[&scratch.0, Path::new(program), Path::new(git)]);
    let calls = fs::read_to_string(scratch.0.join("calls")).unwrap();
    assert!(!calls.is_empty());
    assert!(calls.lines().all(|line| line == "called "), "{calls}");
}

/// Git is asked before the first write of each command that writes.
#[test]
fn a_ctrl_c_before_the_first_write_changes_nothing() {
    for command in ["bootstrap", "update", "uninstall"] {
        let name = format!("before-{command}");
        let scratch = match command {
            "bootstrap" => prepared(&name),
            _ => installed(&name),
        };
        let target = scratch.0.join("target");
        let before = contents(&target);
        let (path, marker) = sleeping_git(&scratch);
        let arguments = match command {
            "uninstall" => vec!["uninstall", "target"],
            _ => vec!["--release-dir", "release", command, "target"],
        };
        let printed = interrupted(&scratch, &arguments, &[path], false, || marker.exists());
        assert_eq!(printed, "", "{command}");
        assert_eq!(contents(&target), before, "{command}");
    }
}

/// Far more files than are written while the signal is sent.
const MANY: usize = 4000;
/// What the record of the new release holds.
const NEW: &str = r#""workflow_version": "2.0.0""#;

/// SIGINT once the first of many files is there: the installation is completed, its record
/// last, and what was done is said.
#[test]
fn a_ctrl_c_during_the_writes_leaves_a_complete_installation() {
    for command in ["bootstrap", "update"] {
        let name = format!("writes-{command}");
        let scratch = match command {
            "bootstrap" => prepared(&name),
            _ => installed(&name),
        };
        let files: Vec<String> = (0..MANY).map(|n| format!("many/{n:05}")).collect();
        release(&scratch.0.join("many"), "2.0.0", &files, "x\n");
        let target = scratch.0.join("target");
        let record = target.join(".workflow-manager/installation.json");
        let written = || fs::read_to_string(&record).unwrap_or_default();
        let arguments = ["--release-dir", "many", command, "target"];
        // The record must still be the old one when the signal has been sent.
        let mut early = false;
        let printed = signalled(
            &scratch,
            &arguments,
            &[],
            true,
            || target.join(&files[0]).exists(),
            || early = !written().contains(NEW),
        );
        assert!(early, "{command}: the signal came after the record");
        assert!(written().contains(NEW), "{command}: no record");
        assert!(printed.contains("next: run"), "{command}: {printed}");
        assert!(target.join(&files[MANY - 1]).exists(), "{command}");
        let release = Release::new(&scratch.0.join("many")).unwrap();
        let problems = verify(&target, &release).unwrap();
        assert!(problems.is_empty(), "{command}: {problems:?}");
    }
}

#[test]
fn a_ctrl_c_during_a_resolve_writes_nothing() {
    let scratch = prepared("fetch");
    let target = scratch.0.join("target");
    let (source, listener) = silent_source();
    let arguments = [
        "--release-source",
        &source,
        "--release-version",
        "1.0.0",
        "bootstrap",
        "target",
    ];
    let printed = interrupted(&scratch, &arguments, &[], true, asked(&listener, ""));
    assert_eq!(printed, "");
    assert_eq!(contents(&target), []);
}

#[test]
fn a_ctrl_c_while_a_package_is_unpacked_removes_the_folder() {
    let scratch = prepared("unpack");
    let temporary = scratch.0.join("tmp");
    fs::create_dir(&temporary).unwrap();
    let pack = r#"cd "$1" && mkdir -m 755 workflow-1.0.0 && head -c 60000000 /dev/zero >workflow-1.0.0/big \
        && chmod 644 workflow-1.0.0/big && tar -czf big.tar.gz workflow-1.0.0 && rm -r workflow-1.0.0"#;
    sh(pack, &[&scratch.0]);
    let unpacking = || fs::read_dir(&temporary).unwrap().next().is_some();
    let environment = [("TMPDIR", temporary.to_str().unwrap().to_owned())];
    let arguments = ["package", "verify", "big.tar.gz"];
    let printed = interrupted(&scratch, &arguments, &environment, true, unpacking);
    assert_eq!(printed, "");
    assert_eq!(fs::read_dir(&temporary).unwrap().count(), 0);
}

#[test]
fn a_ctrl_c_during_the_retention_script_ends_the_command() {
    let scratch = installed("script");
    let marker = scratch.0.join("started");
    let arguments = [
        "--release-dir",
        "release",
        "status",
        "target",
        "--retention",
    ];
    let printed = interrupted(&scratch, &arguments, &[], false, || marker.exists());
    assert!(!printed.contains("retention:"), "{printed}");
}

/// A release source that reads a request and never answers it.
fn silent_source() -> (String, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    (format!("http://{address}/v{{version}}/"), listener)
}

/// Whether the source has been asked, and gave this `answer`; the connections stay open.
fn asked<'a>(listener: &'a TcpListener, answer: &'a str) -> impl FnMut() -> bool + 'a {
    let mut held = Vec::new();
    move || {
        if let Ok((mut connection, _)) = listener.accept() {
            connection.set_nonblocking(false).unwrap();
            let mut first = [0; 1];
            connection.read_exact(&mut first).unwrap();
            connection.write_all(answer.as_bytes()).unwrap();
            if !answer.is_empty() {
                // Until the program reads the body.
                std::thread::sleep(Duration::from_millis(300));
            }
            held.push(connection);
        }
        !held.is_empty()
    }
}

#[test]
fn a_ctrl_c_during_a_download_ends_the_resolve() {
    for answer in ["", "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\npart"] {
        let scratch = installed(&format!("resolve-{}", answer.len()));
        let (source, listener) = silent_source();
        let arguments = ["--release-source", &source, "status", "target"];
        let started = asked(&listener, answer);
        let printed = interrupted(&scratch, &arguments, &[], true, started);
        assert!(!printed.contains("matches"), "{printed}");
    }
}

#[test]
fn the_signal_settings_of_the_caller_change_nothing() {
    let scratch = installed("signals");
    let doctor = |action: &str| {
        let program = env!("CARGO_BIN_EXE_workflow-manager-parity-cli");
        let done = Command::new("env")
            .args([action, program, "--pins", "pins.json"])
            .args(["--release-cache", "cache", "--release-dir", "release"])
            .args(["doctor", "target"])
            .current_dir(&scratch.0)
            .env("HOME", &scratch.0)
            .output()
            .unwrap();
        (done.status.code(), done.stdout, done.stderr)
    };
    let usual = doctor("--default-signal=CHLD");
    assert!(!usual.1.is_empty(), "{usual:?}");
    assert_eq!(doctor("--ignore-signal=CHLD"), usual);
}
