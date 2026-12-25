//! What no parity case can show: a Ctrl-C while the program waits for Git, for the release's
//! retention script or for the release source. It ends the program as a Ctrl-C does, and nothing
//! is reported as a finding.

use std::fs;
use std::io::Read;
use std::net::TcpListener;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use workflow_manager::install::{bootstrap, Origin};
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

/// The repository `target`, installed from the release directory `release` of version 1.0.0.
fn installed(name: &str) -> Scratch {
    let folder = std::env::temp_dir().join(format!("wm-int-{name}-{}", std::process::id()));
    fs::create_dir(&folder).unwrap();
    let scratch = Scratch(folder);
    let release = scratch.0.join("release");
    fs::create_dir(&release).unwrap();
    let marker = scratch.0.join("started");
    let script = format!(
        "import time\nopen({:?}, 'w').close()\ntime.sleep({SLEEP})\n",
        marker.to_str().unwrap()
    );
    let listed = |target: &str, content: &str| {
        let location = target.replace('/', "_");
        fs::write(release.join(&location), content).unwrap();
        let digest = sha256(&release.join(&location));
        format!(
            r#"{{"target_path":"{target}","location":"{location}","sha256":"{digest}","size":{},"executable":false,"category":"distribution"}}"#,
            content.len()
        )
    };
    // Files of this test's own release, not of the repository.
    let installed = |name: &str, content: &str| listed(&format!("scripts/{name}"), content);
    let artifacts = [
        installed("workflow_retention.py", &script),
        installed("workflow_forge.py", "# the forge\n"),
    ];
    let templates: Vec<String> = STATE_TEMPLATES
        .iter()
        .chain(&[GITIGNORE_TEMPLATE, CLAUDE_TEMPLATE])
        .map(|target| listed(target, "x\n"))
        .collect();
    let manifest = format!(
        r#"{{"workflow_version":"1.0.0","upstream":{{}},"artifacts":[{}],"templates":[{}]}}"#,
        artifacts.join(","),
        templates.join(",")
    );
    fs::write(release.join("manifest.json"), manifest).unwrap();
    let target = scratch.0.join("target");
    fs::create_dir(&target).unwrap();
    sh(r#"git init -q "$1""#, &[&target]);
    let release = Release::new(&release).unwrap();
    let from = Origin {
        release: &release,
        source: &Value::None,
    };
    let now = Some("2000-01-01T00:00:00Z");
    bootstrap(&target, from, "full", false, now, &Interrupts::never()).unwrap();
    fs::write(
        scratch.0.join("pins.json"),
        r#"{"schema_version":1,"repository":"a/b","releases":{}}"#,
    )
    .unwrap();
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
    path: Option<String>,
    alone: bool,
    mut started: impl FnMut() -> bool,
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
    if let Some(path) = path {
        command.env("PATH", path);
    }
    let mut child = command.spawn().unwrap();
    let begun = Instant::now();
    while !started() {
        if child.try_wait().unwrap().is_some() {
            panic!("ended by itself: {:?}", child.wait_with_output().unwrap());
        }
        assert!(begun.elapsed() < Duration::from_secs(30), "never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    let id = child.id();
    let whom = if alone {
        format!("{id}")
    } else {
        format!("-{id}")
    };
    let sent = Command::new("kill")
        .args(["-s", "INT", "--", &whom])
        .status()
        .unwrap();
    assert!(sent.success());
    let done = child.wait_with_output().unwrap();
    assert!(begun.elapsed() < Duration::from_secs(45), "waited it out");
    assert_eq!(done.status.signal(), Some(SIGINT), "{done:?}");
    let said = String::from_utf8_lossy(&done.stderr);
    assert!(!said.contains("error:"), "{said}");
    String::from_utf8_lossy(&done.stdout).into_owned()
}

#[test]
fn a_ctrl_c_during_git_is_no_finding() {
    let scratch = installed("git");
    let bin = scratch.0.join("bin");
    fs::create_dir(&bin).unwrap();
    let marker = scratch.0.join("git-started");
    let fake =
        format!(r#"printf '#!/bin/sh\n: >"%s"\nexec sleep {SLEEP}\n' "$2" >"$1"; chmod 755 "$1""#);
    sh(&fake, &[&bin.join("git"), &marker]);
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let arguments = ["--release-dir", "release", "doctor", "target"];
    let printed = interrupted(&scratch, &arguments, Some(path), false, || marker.exists());
    assert!(!printed.contains("matches"), "{printed}");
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
    let printed = interrupted(&scratch, &arguments, None, false, || marker.exists());
    assert!(!printed.contains("retention:"), "{printed}");
}

#[test]
fn a_ctrl_c_during_a_download_ends_the_resolve() {
    let scratch = installed("resolve");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let source = format!("http://{address}/v{{version}}/");
    let arguments = ["--release-source", &source, "status", "target"];
    let mut held = Vec::new();
    let printed = interrupted(&scratch, &arguments, None, true, || {
        // The request is read and never answered.
        if let Ok((mut connection, _)) = listener.accept() {
            connection.set_nonblocking(false).unwrap();
            let mut first = [0; 1];
            connection.read_exact(&mut first).unwrap();
            held.push(connection);
        }
        !held.is_empty()
    });
    assert!(!printed.contains("matches"), "{printed}");
}
