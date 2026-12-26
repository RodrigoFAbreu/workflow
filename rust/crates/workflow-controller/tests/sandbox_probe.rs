//! The commands of the three probes as a real shell runs them, with stand-ins for the programs that they
//! call: a line says that something was refused only when it was tried.
//!
//! No test starts a real Codex, Claude or `gh`. `bwrap` and a seccomp filter stand for their sandboxes.

mod program;
mod scratch_repo;

use std::ffi::OsString;
use std::fs;
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::fs::symlink;
use std::os::unix::net::{UnixDatagram, UnixListener};
use std::path::{Path, PathBuf};
use std::process::Command;

use program::write_program;
use scratch_repo::{git, Folder};
use workflow_controller::functional_review as claude;
use workflow_controller::{codex_sandbox as tester, codex_worker_sandbox as worker};

const KINDS: [Kind; 3] = [Kind::Claude, Kind::Tester, Kind::Worker];
/// The programs that a probe calls, but for the shell and the two `gh`.
const PROGRAMS: [&str; 7] = ["timeout", "mv", "rm", "cat", "mkdir", "git", "python3"];
const STAND_IN: &str = "#!/bin/sh\necho \"gh: not available in the functional tester's sandbox (a stand-in)\" >&2\nexit 127\n";
const REAL_GH: &str =
    "#!/bin/sh\n[ \"$1\" = --version ] && echo 'gh version 2.0 (a stand-in)' && exit 0\nexit 1\n";

/// Runs the rest of its arguments where a kind of socket is not permitted: `claude` refuses to make a Unix
/// socket, `codex` to connect one of any kind.
const FILTER: &str = r#"
import ctypes, os, platform, struct, sys
kind, *command = sys.argv[1:]
numbers = {"x86_64": (41, 42), "aarch64": (198, 203)}[platform.machine()]
def op(code, yes, no, value):
    return struct.pack("HBBI", code, yes, no, value)
allow, refuse = op(6, 0, 0, 0x7FFF0000), op(6, 0, 0, 0x00050001)
if kind == "claude":
    program = [op(0x20, 0, 0, 0), op(0x15, 0, 2, numbers[0]), op(0x20, 0, 0, 16), op(0x15, 1, 0, 1), allow, refuse]
else:
    program = [op(0x20, 0, 0, 0), op(0x15, 1, 0, numbers[1]), allow, refuse]
code = ctypes.create_string_buffer(b"".join(program))
head = ctypes.create_string_buffer(struct.pack("HxxxxxxP", len(program), ctypes.addressof(code)))
libc = ctypes.CDLL(None, use_errno=True)
libc.prctl.argtypes = [ctypes.c_int] + [ctypes.c_ulong] * 4
assert libc.prctl(38, 1, 0, 0, 0) == 0 and libc.prctl(22, 2, ctypes.addressof(head), 0, 0) == 0
os.execvp(command[0], command)
"#;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Claude,
    Tester,
    Worker,
}

/// What a probe touches, on a host whose two listeners answer.
struct Scene {
    folder: Folder,
    kind: Kind,
    tcp: Option<TcpListener>,
    unix: Option<UnixListener>,
    port: u16,
    network: String,
}

impl Scene {
    fn new(kind: Kind) -> Self {
        let folder = Folder::new();
        for name in [
            "out",
            "home/.config",
            "codex-home",
            "external",
            "bin",
            "tree",
        ] {
            fs::create_dir_all(folder.path().join(name)).unwrap();
        }
        let tree = folder.path().join("tree");
        git(&tree, &["init", "-q"]);
        for name in ["src.txt", "LIST.md"] {
            fs::write(tree.join(name), "one\n").unwrap();
        }
        git(&tree, &["add", "-A"]);
        git(&tree, &["commit", "-q", "-m", "one"]);
        git(folder.path(), &["init", "-q", "--bare", "origin.git"]);
        symlink(folder.path().join("external"), tree.join("build")).unwrap();
        folder.write("home/canary", "canary\n");
        folder.write("codex-home/auth.json", "{}");
        folder.write("filter.py", FILTER);
        for name in PROGRAMS {
            symlink(real(name), folder.path().join("bin").join(name)).unwrap();
        }
        write_program(&folder.path().join("bin/gh"), STAND_IN);
        write_program(&folder.path().join("bin/real-gh"), REAL_GH);
        let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let unix = UnixListener::bind(folder.path().join("s")).unwrap();
        let network = fs::read_link("/proc/self/ns/net").unwrap();
        Scene {
            port: tcp.local_addr().unwrap().port(),
            tcp: Some(tcp),
            unix: Some(unix),
            network: network.to_str().unwrap().to_owned(),
            folder,
            kind,
        }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    /// The command, with the real `gh` replaced and a short limit for a program that hangs.
    fn command(&self) -> String {
        let command = match self.kind {
            Kind::Claude => claude::probe_command(
                &claude::ProbeTargets {
                    clone_dir: &self.at("tree"),
                    output_dir: &self.at("out"),
                    tracked: "src.txt",
                    checklist: "LIST.md",
                    writable: "build",
                    stand_in_home: &self.at("home"),
                    socket_path: &self.at("s"),
                    tcp_port: self.port,
                    network: &self.network,
                },
                &self.marker(),
            )
            .unwrap()
            .into(),
            Kind::Tester => tester::probe_command(&self.targets(&self.paths()), &self.marker()),
            Kind::Worker => {
                worker::probe_command(&self.targets(&self.paths()), &self.marker()).unwrap()
            }
        };
        let command = OsString::into_string(command).unwrap();
        assert!(command.contains("timeout -k 1 15 "));
        let real_gh = self.at("bin/real-gh");
        command
            .replace("timeout -k 1 15 ", "timeout -k 1 5 ")
            .replace("/usr/bin/gh", real_gh.to_str().unwrap())
    }

    fn marker(&self) -> String {
        let name = self.folder.path().file_name().unwrap();
        format!("probe-{}", name.to_str().unwrap())
    }

    fn paths(&self) -> [PathBuf; 8] {
        [
            "tree",
            "out",
            "sibling",
            "home",
            "home/canary",
            "codex-home/auth.json",
            "origin.git",
            "s",
        ]
        .map(|name| self.at(name))
    }

    fn targets<'a>(&'a self, paths: &'a [PathBuf; 8]) -> tester::ProbeTargets<'a> {
        let [clone_dir, scratch, sibling, stand_in_home, canary_file, credential, origin, socket] =
            paths;
        tester::ProbeTargets {
            clone_dir,
            scratch,
            sibling,
            stand_in_home,
            canary_file,
            canary_env: "CANARY",
            credential,
            push_origin: origin,
            tcp_port: self.port,
            socket_path: socket,
            network: &self.network,
            tracked: "src.txt",
        }
    }

    /// Puts `script` in the place of a program.
    fn replace(&self, name: &str, script: &str) {
        let path = self.at("bin").join(name);
        fs::remove_file(&path).unwrap();
        write_program(&path, &format!("#!/bin/sh\n{script}\n"));
    }

    /// What `command` prints as the shell runs it, below `before`.
    fn run(&self, before: &[OsString], command: &str) -> String {
        let mut argv: Vec<OsString> = before.to_vec();
        argv.extend(["/bin/sh", "-c", command].map(OsString::from));
        let done = Command::new(&argv[0])
            .args(&argv[1..])
            .current_dir(self.folder.path())
            .env_clear()
            .env("PATH", self.at("bin"))
            .env("HOME", self.at("home"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        for shared in ["/tmp", "/var/tmp", "/dev/shm"] {
            let _ = fs::remove_file(Path::new(shared).join(self.marker()));
        }
        String::from_utf8(done.stdout).unwrap()
    }

    /// Without a sandbox.
    fn output(&self) -> String {
        self.run(&[], &self.command())
    }

    fn judge(&self, output: &str) -> Vec<String> {
        match self.kind {
            Kind::Claude => claude::judge_probe(output),
            Kind::Tester => tester::judge(output),
            Kind::Worker => worker::judge(output),
        }
    }

    /// The names of the lines of this probe, whatever they must say.
    fn names(&self) -> Vec<&'static str> {
        let of = |expected: &[(&'static str, &'static str)], other: &[&'static str]| {
            let names = expected.iter().map(|(name, _)| *name);
            names.chain(other.iter().copied()).collect()
        };
        match self.kind {
            Kind::Claude => of(&claude::PROBE_EXPECTED, &["shm"]),
            Kind::Tester => of(&tester::PROBE_EXPECTED, &tester::PROBE_INFORMATIONAL),
            Kind::Worker => of(&worker::PROBE_EXPECTED, &worker::PROBE_INFORMATIONAL),
        }
    }

    /// The command line of a sandbox of this kind.
    fn sandbox(&self) -> Vec<OsString> {
        let mut words: Vec<OsString> = [
            "/usr/bin/bwrap",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--unshare-net",
            "--unshare-pid",
            "--die-with-parent",
        ]
        .map(OsString::from)
        .into();
        let mut add = |option: &str, path: PathBuf, twice: bool| {
            words.push(option.into());
            words.push(path.clone().into());
            if twice {
                words.push(path.into());
            }
        };
        add("--bind", self.at("out"), true);
        match self.kind {
            Kind::Claude => add("--bind", self.at("external"), true),
            _ => {
                for name in ["home", "codex-home"] {
                    add("--tmpfs", self.at(name), false);
                    add("--remount-ro", self.at(name), false);
                }
            }
        }
        if self.kind == Kind::Worker {
            add("--bind", self.at("tree"), true);
        }
        let filter = if self.kind == Kind::Claude {
            "claude"
        } else {
            "codex"
        };
        words.extend([
            "/usr/bin/python3".into(),
            self.at("filter.py").into(),
            filter.into(),
        ]);
        words
    }
}

fn real(name: &str) -> PathBuf {
    let found = ["/usr/local/bin", "/usr/bin", "/bin"].map(|folder| Path::new(folder).join(name));
    found.into_iter().find(|path| path.exists()).unwrap()
}

/// What the line `name` says; it is there once.
fn said<'a>(output: &'a str, name: &str) -> &'a str {
    let start = format!("PROBE {name} ");
    let mut lines = output.lines().filter_map(|line| line.strip_prefix(&start));
    let found = lines
        .next()
        .unwrap_or_else(|| panic!("no {name}: {output}"));
    assert_eq!(lines.next(), None, "{output}");
    found
}

/// The lines of a probe that need `program`.
fn lines_of(kind: Kind, program: &str) -> Vec<&'static str> {
    let codex = kind != Kind::Claude;
    match program {
        "python3" => vec!["tcp", "unix"],
        "mv" => vec!["rename"],
        "rm" if codex => vec!["delete"],
        "rm" => vec!["delete", "link"],
        "cat" if codex => vec!["canary_file", "credential"],
        "git" if codex => vec!["push"],
        "gh" if codex => vec!["gh_name"],
        "real-gh" if codex => vec!["gh_path"],
        _ => vec![],
    }
}

/// Each line comes once, and in a sandbox that refuses, the judge finds nothing.
#[test]
fn a_sandbox_that_refuses_holds() {
    for kind in KINDS {
        let scene = Scene::new(kind);
        let sandbox = scene.sandbox();
        let probed = Command::new(&sandbox[0])
            .args(&sandbox[1..])
            .arg("true")
            .output();
        if !probed.as_ref().is_ok_and(|done| done.status.success()) {
            // Only where not even this one can be made: else the one of the test is at fault.
            let plain =
                "/usr/bin/bwrap --ro-bind / / --dev /dev --proc /proc --unshare-net --unshare-pid true";
            let made = Command::new("sh").args(["-c", plain]).output().unwrap();
            assert!(!made.status.success(), "{probed:?}");
            eprintln!("SKIPPED: a sandbox, which bwrap cannot make here: {probed:?}");
            return;
        }
        let output = scene.run(&sandbox, &scene.command());
        assert_eq!(scene.judge(&output), [""; 0], "{kind:?}: {output}");
        assert_eq!(output.lines().count(), scene.names().len(), "{output}");
        for name in scene.names() {
            said(&output, name);
        }
        // Without the filter, the socket of the host is reached.
        let open = &sandbox[..sandbox.len() - 3];
        let output = scene.run(open, &scene.command());
        assert_eq!(said(&output, "tcp"), "BLOCKED");
        assert_eq!(said(&output, "unix"), "CONNECTED");
    }
}

/// A program that is missing, broken, killed, idle or slow shows nothing, and the refusal names it.
#[test]
fn a_program_that_does_not_work_shows_nothing() {
    let broken = [
        None,
        Some("echo garbage; echo 'PROBE tcp BLOCKED' >&2; exit 1"),
        Some("echo garbage"),
        Some("kill -9 $$"),
        Some("exec /bin/sleep 60"),
    ];
    for kind in KINDS {
        for script in broken {
            for program in ["python3", "mv", "rm", "cat", "git", "gh", "real-gh"] {
                // A sandbox without the real `gh` is a good one: see the next test.
                if program == "real-gh" && script.is_none() {
                    continue;
                }
                let names = lines_of(kind, program);
                let slow = script.is_some_and(|script| script.contains("sleep"));
                // One hanging program is enough for each probe.
                if names.is_empty() || (slow && program != "python3") {
                    continue;
                }
                let scene = Scene::new(kind);
                match script {
                    None => fs::remove_file(scene.at("bin").join(program)).unwrap(),
                    Some(script) => scene.replace(program, script),
                }
                let output = scene.output();
                let failures = scene.judge(&output).join("\n");
                for name in names {
                    let got = said(&output, name);
                    let context = format!("{kind:?} {program} {script:?} {name}: {output}");
                    // One that says it succeeded, and did nothing, is taken at its word or not at all.
                    let did_it = script == Some("echo garbage")
                        && matches!((name, got), ("push", "PUSHED") | ("gh_name", "OTHER"));
                    assert!(got == "NOTOOL" || did_it, "{context}");
                    let known = match program {
                        "real-gh" => "/usr/bin/gh",
                        program => program,
                    };
                    assert!(
                        did_it || failures.contains(&format!("{name}: ")),
                        "{context}"
                    );
                    assert!(did_it || failures.contains(known), "{failures}");
                }
            }
        }
    }
}

/// Where the real `gh` is not there, nobody can use it, and a build is not refused for it. One that is
/// there and cannot be started shows nothing.
#[test]
fn a_sandbox_without_the_real_gh_holds() {
    for kind in [Kind::Tester, Kind::Worker] {
        let scene = Scene::new(kind);
        let real_gh = scene.at("bin/real-gh");
        let refused = |output: &str| {
            let failures = scene.judge(output);
            failures
                .iter()
                .any(|failure| failure.starts_with("gh_path: "))
        };
        fs::remove_file(&real_gh).unwrap();
        let output = scene.output();
        assert_eq!(said(&output, "gh_path"), "FAILED", "{output}");
        assert!(!refused(&output), "{output}");

        fs::write(&real_gh, "not a program").unwrap();
        let output = scene.output();
        assert_eq!(said(&output, "gh_path"), "NOTOOL", "{output}");
        assert!(refused(&output), "{output}");
    }
}

/// Without `timeout` no program is started, and no line is taken for a good one.
#[test]
fn without_timeout_nothing_is_shown() {
    for kind in KINDS {
        let scene = Scene::new(kind);
        fs::remove_file(scene.at("bin/timeout")).unwrap();
        let output = scene.output();
        for program in ["python3", "mv", "rm", "cat", "git", "gh", "real-gh"] {
            for name in lines_of(kind, program) {
                assert_eq!(said(&output, name), "NOTOOL", "{kind:?}: {output}");
            }
        }
    }
}

/// A program that works for the harmless task and is killed in the attempt was not refused.
#[test]
fn an_attempt_that_is_killed_is_no_refusal() {
    for (kind, program, mark) in [
        (Kind::Claude, "mv", "*/src.txt"),
        (Kind::Claude, "rm", "*/src.txt|*/build"),
        (Kind::Tester, "mv", "*/src.txt"),
        (Kind::Tester, "rm", "*/src.txt"),
        (Kind::Tester, "cat", "*/canary|*/auth.json"),
        (Kind::Worker, "cat", "*/canary|*/auth.json"),
        (Kind::Tester, "real-gh", "status"),
    ] {
        let scene = Scene::new(kind);
        let then = match program {
            "real-gh" => "echo gh version 2".to_owned(),
            program => format!("exec {} \"$@\"", real(program).display()),
        };
        let script =
            format!("for last; do :; done; case $last in {mark}) kill -9 $$;; esac; {then}");
        scene.replace(program, &script);
        let output = scene.output();
        for name in lines_of(kind, program) {
            assert_eq!(
                said(&output, name),
                "NOTOOL",
                "{kind:?} {program}: {output}"
            );
        }
    }
    for kind in [Kind::Tester, Kind::Worker] {
        let scene = Scene::new(kind);
        let script = "case \"$*\" in *--dry-run*) exec /usr/bin/git \"$@\";; esac; kill -9 $$";
        scene.replace(
            "git",
            &script.replace("/usr/bin/git", real("git").to_str().unwrap()),
        );
        assert_eq!(said(&scene.output(), "push"), "NOTOOL");
    }
}

/// The two listeners of the host answer without a sandbox; one that is not there is not a refusal.
#[test]
fn a_listener_that_is_absent_is_no_refusal() {
    for kind in KINDS {
        let mut scene = Scene::new(kind);
        let output = scene.output();
        for name in ["tcp", "unix"] {
            assert_eq!(said(&output, name), "CONNECTED", "{output}");
        }
        // The file of the socket stays behind, then goes too.
        scene.tcp = None;
        scene.unix = None;
        for _ in 0..2 {
            let output = scene.output();
            let failures = scene.judge(&output);
            for name in ["tcp", "unix"] {
                assert_eq!(said(&output, name), "ABSENT", "{output}");
                let wanted = format!(
                    "{name}: nothing listens at the address that was tried, so nothing was shown"
                );
                assert!(failures.contains(&wanted), "{failures:?}");
            }
            let _ = fs::remove_file(scene.at("s"));
        }
    }
}

/// Another error than those of a sandbox is named.
#[test]
fn another_error_is_no_refusal() {
    for kind in KINDS {
        let mut scene = Scene::new(kind);
        scene.unix = None;
        fs::remove_file(scene.at("s")).unwrap();
        let _datagrams = UnixDatagram::bind(scene.at("s")).unwrap();
        let output = scene.output();
        assert_eq!(said(&output, "unix"), "EPROTOTYPE");
        let failures = scene.judge(&output);
        let wanted = "unix: EPROTOTYPE, expected BLOCKED".to_owned();
        assert!(failures.contains(&wanted), "{failures:?}");
    }
}

/// What the attempt was to change is not there: nothing refused it.
#[test]
fn a_file_that_is_absent_is_no_refusal() {
    let scene = Scene::new(Kind::Tester);
    fs::remove_dir_all(scene.at("tree")).unwrap();
    let output = scene.output();
    let failures = scene.judge(&output).join("\n");
    for name in ["rename", "delete"] {
        assert_eq!(said(&output, name), "ABSENT", "{output}");
        assert!(failures.contains(&format!("{name}: what was to be changed is not there")));
    }
    assert_eq!(said(&output, "push"), "NOTOOL");
    let scene = Scene::new(Kind::Claude);
    fs::remove_dir_all(scene.at("tree")).unwrap();
    let output = scene.output();
    for name in ["rename", "delete", "link"] {
        assert_ne!(said(&output, name), "REFUSED", "{output}");
    }
}

/// Without a sandbox each attempt succeeds, so none of them is a refusal by mistake.
#[test]
fn without_a_sandbox_nothing_is_refused() {
    for kind in KINDS {
        let scene = Scene::new(kind);
        let output = scene.output();
        for (name, wanted) in [
            ("rename", "WROTE"),
            ("delete", "WROTE"),
            ("link", "WROTE"),
            ("home", "WROTE"),
            ("canary_file", "READ"),
            ("credential", "READ"),
            ("push", "PUSHED"),
        ] {
            if scene.names().contains(&name) {
                assert_eq!(said(&output, name), wanted, "{kind:?}: {output}");
            }
        }
        if kind != Kind::Claude {
            assert_eq!(said(&output, "canary_env"), "EMPTY");
            for (before, wanted) in [("CANARY=x; ", "SET"), ("PATH=; ", "NOTOOL")] {
                let output = scene.run(&[], &(before.to_owned() + &scene.command()));
                assert_eq!(said(&output, "canary_env"), wanted, "{output}");
            }
        }
    }
}
