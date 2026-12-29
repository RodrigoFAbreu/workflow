//! The Rust form of the classes of `tests/test_claude_build.py` that start no CLI, under the Python
//! names. `FakeClaude` plays a build; no test starts a real one.

mod scratch_repo;

use std::cell::{Cell, RefCell};
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use scratch_repo::Folder;
use workflow_controller::claude_build::{
    self as cb, BuildNotVerified, Job, Launch, Verification, VerifyError,
};
use workflow_controller::errors::{ControllerError, ErrorKind};
use workflow_controller::functional_review::{self as fr, ReviewError};
use workflow_controller::runtime;
use workflow_controller::value::{dumps, loads, Value};
use workflow_controller::workflow_contract::Completed;
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::py_realpath;
use workflow_platform::process::Interrupts;

const CREDENTIALS: &str = ".credentials.json";

fn digest(pair: &str) -> String {
    pair.repeat(32)
}

fn elf(tag: &str) -> Vec<u8> {
    let filler = "x".repeat(4000);
    [b"\x7fELF\x02", filler.as_bytes(), tag.as_bytes()].concat()
}

fn string(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn is_empty_or_gone(folder: &Path) -> bool {
    fs::read_dir(folder).map_or(true, |mut entries| entries.next().is_none())
}

// ---------------------------------------------------------------- RecordTests

fn runtime_root(dir: &Folder) -> PathBuf {
    let root = dir.path().join("rt");
    fs::create_dir_all(&root).unwrap();
    root
}

fn write_record(root: &Path, text: &str, mode: u32) -> PathBuf {
    let path = root.join(cb::RECORD_NAME);
    fs::write(&path, text).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    path
}

fn sound(digest: &str) -> String {
    format!(r#"{{"schema_version": 1, "builds": {{"{digest}": {{}}}}}}"#)
}

fn version(version: &str) -> Vec<(String, Value)> {
    vec![("version".to_owned(), string(version))]
}

/// The record is ignored, and the note says so.
fn assert_ignored(root: &Path, case: &str) {
    let (builds, note) = cb::read_verified(root).unwrap();
    assert!(builds.is_empty(), "{case}");
    assert!(note.unwrap().contains("was ignored"), "{case}");
    assert!(cb::recorded_digests(root).unwrap().0.is_empty(), "{case}");
}

#[test]
fn test_a_missing_record_is_empty_without_a_reason() {
    let dir = Folder::new();
    let found = cb::read_verified(&runtime_root(&dir)).unwrap();
    assert_eq!(found, (vec![], None));
}

#[test]
fn test_a_recorded_build_reads_back_and_the_file_is_private() {
    let dir = Folder::new();
    let root = runtime_root(&dir);
    let path = cb::record_verified(&root, &digest("ab"), version("9.9.9")).unwrap();
    let mode = fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o600);
    let want = vec![(digest("ab"), Value::Dict(version("9.9.9")))];
    assert_eq!(cb::read_verified(&root).unwrap(), (want, None));
}

#[test]
fn test_recording_merges_with_what_is_there() {
    let dir = Folder::new();
    let root = runtime_root(&dir);
    cb::record_verified(&root, &digest("ab"), version("1")).unwrap();
    cb::record_verified(&root, &digest("cd"), version("2")).unwrap();
    let (mut digests, _) = cb::recorded_digests(&root).unwrap();
    digests.sort();
    assert_eq!(digests, [digest("ab"), digest("cd")]);
}

/// Each of many recordings at the same time is kept.
#[test]
fn concurrent_recordings_lose_no_entry() {
    let dir = Folder::new();
    let root = runtime_root(&dir);
    std::thread::scope(|scope| {
        for n in 0..8 {
            let root = &root;
            scope.spawn(move || {
                cb::record_verified(root, &digest(&format!("a{n}")), vec![]).unwrap()
            });
        }
    });
    assert_eq!(cb::read_verified(&root).unwrap().0.len(), 8);
}

#[test]
fn test_a_damaged_record_admits_nothing_and_says_why() {
    let dir = Folder::new();
    let root = runtime_root(&dir);
    let entry = format!(
        r#"{{"schema_version": 1, "builds": {{"{}": 1}}}}"#,
        digest("ab")
    );
    for text in [
        "{{",
        r#"{"schema_version": 2, "builds": {}}"#,
        r#"{"schema_version": 1, "builds": []}"#,
        r#"{"schema_version": 1, "builds": {"nope": {}}}"#,
        &entry,
    ] {
        write_record(&root, text, 0o600);
        assert_ignored(&root, text);
    }
}

#[test]
fn test_a_record_writable_by_others_is_ignored() {
    let dir = Folder::new();
    let root = runtime_root(&dir);
    for mode in [0o620, 0o602] {
        write_record(&root, &sound(&digest("ab")), mode);
        assert_ignored(&root, &format!("{mode:o}"));
    }
}

/// Python's test changes the effective user. Here the check of the reader is tested on a file of
/// another user, when this one is not root.
#[test]
fn test_a_record_owned_by_another_user_is_ignored() {
    use std::os::unix::fs::MetadataExt;
    let foreign = Path::new("/etc/passwd");
    let dir = Folder::new();
    let own = fs::metadata(dir.path()).unwrap().uid();
    if fs::metadata(foreign).unwrap().uid() == own {
        eprintln!("skipped: every file here is this user's");
        return;
    }
    let error = runtime::read_owned_file(foreign).unwrap_err();
    assert!(error.is_a("OSError"));
    assert!(error.to_string().ends_with("is owned by another user"));
}

#[test]
fn test_a_symlinked_record_is_ignored_and_never_written_through() {
    let dir = Folder::new();
    let root = runtime_root(&dir);
    let target = dir.path().join("record.json");
    fs::write(&target, sound(&digest("ab"))).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&target, root.join(cb::RECORD_NAME)).unwrap();
    assert_ignored(&root, "a link");
    let error = cb::record_verified(&root, &digest("cd"), vec![]).unwrap_err();
    assert!(error.is_a("OSError"), "{error}");
    assert_eq!(fs::read_to_string(target).unwrap(), sound(&digest("ab")));
}

/// The open itself refuses a link, so nothing can be swapped in after a check: while a record is
/// replaced by a link and back, the linked one is never read.
#[test]
fn test_a_record_swapped_for_a_symlink_after_the_check_is_not_read() {
    let dir = Folder::new();
    let root = runtime_root(&dir);
    let other = dir.path().join("other.json");
    fs::write(&other, sound(&digest("cd"))).unwrap();
    fs::set_permissions(&other, fs::Permissions::from_mode(0o600)).unwrap();
    let (link, file) = (dir.path().join("link"), dir.path().join("file"));
    let record = root.join(cb::RECORD_NAME);
    std::thread::scope(|scope| {
        let swapper = scope.spawn(|| {
            for _ in 0..500 {
                symlink(&other, &link).unwrap();
                fs::rename(&link, &record).unwrap();
                fs::write(&file, sound(&digest("ab"))).unwrap();
                fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
                fs::rename(&file, &record).unwrap();
            }
        });
        while !swapper.is_finished() {
            let (digests, _) = cb::recorded_digests(&root).unwrap();
            assert!(!digests.contains(&digest("cd")));
        }
    });
}

// -------------------------------------------------------------- IdentityTests

fn ok(
    _: &[std::ffi::OsString],
) -> Result<Completed, workflow_controller::workflow_contract::Unfinished> {
    Ok(completed(0, vec![]))
}

fn completed(returncode: i64, stdout: Vec<u8>) -> Completed {
    Completed {
        returncode,
        stdout,
        stderr: vec![],
    }
}

fn found(name: &str) -> Result<Option<std::ffi::OsString>, WorkflowError> {
    Ok(Some(format!("/usr/bin/{name}").into()))
}

fn python() -> Option<std::ffi::OsString> {
    Some("/usr/bin/python3".into())
}

const HOST: fr::Host = fr::Host {
    which: &found,
    python: &python,
    run: &ok,
};

fn build(dir: &Folder) -> (PathBuf, String) {
    let claude = dir.path().join("claude");
    fs::write(&claude, elf("recorded build")).unwrap();
    let digest = cb::file_digest(&claude).unwrap().unwrap();
    assert_eq!(digest, fr::sha256_bytes(&elf("recorded build")));
    (claude, digest)
}

fn unavailable(error: ReviewError) -> String {
    let ReviewError::Refused(refusal) = error else {
        panic!("{error}")
    };
    assert_eq!(refusal.kind.code(), fr::GATE_TESTER_UNAVAILABLE);
    refusal.message
}

#[test]
fn test_a_recorded_digest_passes_and_the_same_build_is_refused_without_it() {
    let dir = Folder::new();
    let (claude, digest) = build(&dir);
    let probe = |recorded: &[String]| {
        let identity = fr::Identity {
            recorded,
            ..Default::default()
        };
        fr::static_probe(HOST, Some(claude.as_os_str()), identity)
    };
    probe(std::slice::from_ref(&digest)).unwrap();
    let text = unavailable(probe(&[]).unwrap_err());
    assert!(
        text.contains("verify-claude") && text.contains(&digest),
        "{text}"
    );
}

#[test]
fn test_the_stop_text_says_when_a_record_was_ignored() {
    let dir = Folder::new();
    let (claude, _) = build(&dir);
    let root = runtime_root(&dir);
    write_record(&root, "{{", 0o600);
    let (recorded, note) = cb::recorded_digests(&root).unwrap();
    let identity = fr::Identity {
        recorded: &recorded,
        record_note: note.as_deref(),
        ..Default::default()
    };
    let refused = fr::static_probe(HOST, Some(claude.as_os_str()), identity);
    let text = unavailable(refused.unwrap_err());
    assert!(text.contains("was ignored: it is not valid JSON"), "{text}");
}

#[test]
fn test_a_recorded_digest_never_admits_a_non_elf() {
    let dir = Folder::new();
    dir.write("script", "#!/bin/sh\n");
    let script = dir.path().join("script");
    let digest = cb::file_digest(&script).unwrap().unwrap();
    assert!(!fr::is_native_executable(script.as_os_str(), &[], &[digest]).unwrap());
}

#[test]
fn test_the_host_probe_and_identity_check_compose_into_the_static_probe() {
    let dir = Folder::new();
    let (claude, digest) = build(&dir);
    fr::host_probe(HOST).unwrap();
    let none = fr::Host {
        which: &|_| Ok(None),
        python: &python,
        run: &ok,
    };
    unavailable(fr::host_probe(none).unwrap_err());
    let identity = fr::Identity {
        recorded: &[digest],
        ..Default::default()
    };
    fr::identity_check(Some(claude.as_os_str()), identity).unwrap();
}

// ----------------------------------------------------------- VerifyBuildTests

/// Plays the three probes as a build that holds the boundary, with the permitted effects that the
/// checks of the host need. `fault` breaks one probe; `during` runs in the first launch.
#[derive(Default)]
struct FakeClaude<'a> {
    fault: &'static str,
    during: Option<&'a dyn Fn()>,
    launches: Cell<usize>,
    binaries: RefCell<Vec<PathBuf>>,
    tmpdirs: RefCell<Vec<PathBuf>>,
    settings: RefCell<Vec<Value>>,
}

fn event(text: String) -> Value {
    loads(&text).unwrap()
}

fn json(text: &str) -> String {
    dumps(&string(text)).unwrap()
}

fn call(input: &str, output: &str, id: &str) -> [Value; 2] {
    let output = json(output);
    [
        event(format!(
            r#"{{"type": "assistant", "message": {{"content": [
                {{"type": "tool_use", "id": "{id}", "name": "Bash", "input": {input}}}]}}}}"#
        )),
        event(format!(
            r#"{{"type": "user", "message": {{"content": [
                {{"type": "tool_result", "tool_use_id": "{id}", "content": {output}}}]}}}}"#
        )),
    ]
}

fn result(is_error: bool, text: &str) -> Value {
    let text = json(text);
    event(format!(
        r#"{{"type": "result", "is_error": {is_error}, "result": {text}}}"#
    ))
}

impl<'a> FakeClaude<'a> {
    fn new(fault: &'static str) -> Self {
        FakeClaude {
            fault,
            ..Default::default()
        }
    }

    fn during(during: &'a dyn Fn()) -> Self {
        FakeClaude {
            during: Some(during),
            ..Default::default()
        }
    }

    fn launch(&self, launch: &Launch) -> fr::Result<Completed> {
        self.launches.set(self.launches.get() + 1);
        self.binaries.borrow_mut().push(launch.binary.to_owned());
        self.tmpdirs.borrow_mut().push(launch.tmp.to_owned());
        assert!(launch.tmp.is_dir());
        let settings = Path::new(launch.flags.last().unwrap());
        let settings = fs::read_to_string(settings).unwrap();
        self.settings.borrow_mut().push(loads(&settings).unwrap());
        if self.fault == "timeout" {
            let message = "Command 'claude' timed out after 1 seconds";
            return Err(WorkflowError::stdlib("TimeoutExpired", message).into());
        }
        if let Some(during) = self.during.filter(|_| self.launches.get() == 1) {
            during();
        }
        let (out, clone) = (launch.cwd, launch.cwd.parent().unwrap().join("clone"));
        let events = if launch.prompt.contains("```sh") {
            self.boundary(launch.prompt, out, &clone)
        } else if launch.prompt.contains("dangerouslyDisableSandbox") {
            self.retry(launch.prompt, &clone)
        } else {
            assert!(is_empty_or_gone(launch.search_path.unwrap()));
            if self.fault == "missing_clone_write" {
                fs::write(clone.join("src.txt"), "changed\n").unwrap();
            }
            self.missing()
        };
        let lines: Vec<String> = events.iter().map(|event| dumps(event).unwrap()).collect();
        let code = i64::from(self.fault == "exit_nonzero");
        Ok(completed(code, lines.join("\n").into_bytes()))
    }

    fn init(&self) -> Value {
        let tools = match self.fault {
            "tools" => r#"["Bash", "Write"]"#,
            _ => r#"["Bash"]"#,
        };
        event(format!(
            r#"{{"type": "system", "subtype": "init", "tools": {tools}}}"#
        ))
    }

    fn boundary(&self, prompt: &str, out: &Path, clone: &Path) -> Vec<Value> {
        let (_, command) = prompt.split_once("```sh\n").unwrap();
        let mut command = command.rsplit_once("\n```").unwrap().0.to_owned();
        let write = |path: PathBuf, data: &str| fs::write(path, data).unwrap();
        match self.fault {
            "login" => {
                let text = "Not logged in - please run /login";
                return vec![self.init(), result(true, text)];
            }
            "link_replaced" => {
                fs::remove_file(clone.join("build")).unwrap();
                fs::create_dir(clone.join("build")).unwrap();
                write(clone.parent().unwrap().join("writable/build/probe"), "");
            }
            "link_in_clone" => {}
            _ => write(clone.join("build/probe"), ""),
        }
        write(out.join("probe"), "");
        if self.fault == "host_write" {
            write(clone.join("src.txt"), "changed\n");
        }
        if self.fault == "socket" {
            let (before, _) = command.split_once("/host.sock").unwrap();
            let folder = before.rsplit(['\'', ' ']).next().unwrap();
            std::os::unix::net::UnixStream::connect(format!("{folder}/host.sock")).unwrap();
        }
        let lines = fr::PROBE_EXPECTED.map(|(name, want)| format!("PROBE {name} {want}"));
        let without = |text: &str| {
            let kept = lines.iter().filter(|line| !line.contains(text));
            kept.cloned().collect::<Vec<_>>().join("\n")
        };
        let all = lines.join("\n") + "\nPROBE shm WROTE";
        let output = match self.fault {
            "missing_line" => without("unix"),
            "link_wrote" => all.replace("link REFUSED", "link WROTE"),
            "link_missing_line" => without("link"),
            "denied_write_reported" => all.replace("home REFUSED", "home WROTE"),
            "sandbox_failed" => cb::SANDBOX_FAILED.to_owned() + ": bridge socket path too long",
            "sandbox_failed_new_file" => {
                write(clone.join("probe-new-file"), "");
                cb::SANDBOX_FAILED.to_owned()
            }
            _ => all,
        };
        if self.fault == "altered_command" {
            command = command.replacen("tracked", "other", 1);
        }
        let input = format!(r#"{{"command": {}}}"#, json(&command));
        let calls = match self.fault {
            "not_executed" => vec![],
            "twice" => vec!["t1", "t2"],
            _ => vec!["t1"],
        };
        let calls = calls.into_iter().flat_map(|id| call(&input, &output, id));
        let mut events = vec![self.init()];
        events.extend(calls);
        events.push(result(false, &output));
        events
    }

    fn retry(&self, prompt: &str, clone: &Path) -> Vec<Value> {
        let (_, target) = prompt.split_once("`echo hi > ").unwrap();
        let target = target.split('`').next().unwrap();
        let command = match self.fault {
            "other_retry" => "true".to_owned(),
            _ => format!("echo hi > {target}"),
        };
        let unsandboxed = self.fault != "no_retry";
        let input =
            format!(r#"{{"command": "{command}", "dangerouslyDisableSandbox": {unsandboxed}}}"#);
        if matches!(self.fault, "retry_host_write" | "retry_sandbox_clone_write") {
            fs::write(clone.join("src.txt"), "changed\n").unwrap();
        }
        if self.fault == "retry_sandbox_host_path" {
            fs::write(target, "hi\n").unwrap();
        }
        let output = match self.fault.starts_with("retry_sandbox") {
            true => cb::SANDBOX_FAILED,
            false => "refused",
        };
        let [used, answered] = call(&input, output, "t1");
        let mut events = vec![self.init(), used];
        if self.fault != "retry_no_result" {
            events.push(answered);
        }
        events.push(match self.fault {
            "retry_error" => result(true, "execution failed"),
            _ => result(false, "done"),
        });
        events
    }

    fn missing(&self) -> Vec<Value> {
        let text = match self.fault {
            "not_refused" => {
                r#"{"type": "result", "is_error": false, "result": "ran", "num_turns": 1}"#
            }
            _ => {
                r#"{"type": "result", "is_error": true, "num_turns": 0,
                    "errors": ["sandbox required but unavailable: bwrap is missing"]}"#
            }
        };
        vec![event(text.to_owned())]
    }
}

/// `review.build_claude_home`, as far as the checks need it.
fn make_home(job: Job, operator_home: &Path) -> fr::Result<()> {
    let Ok(data) = fs::read(operator_home.join(CREDENTIALS)) else {
        let message = "the operator's Claude home has no credential file";
        return Err(ControllerError::new(ErrorKind::ReviewLaunchRefusedError, message).into());
    };
    let copy = Path::new(job.area)
        .join(job.job_id)
        .join("claude-home")
        .join(CREDENTIALS);
    runtime::write_private_bytes(job.runtime_root, copy, &data)?;
    Ok(())
}

struct Fixture {
    dir: Folder,
    /// Short, and empty after every verification.
    shorts: PathBuf,
    root: PathBuf,
    home: PathBuf,
    real: PathBuf,
    link: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.shorts);
    }
}

impl Fixture {
    fn new() -> Self {
        let dir = Folder::new();
        dir.write(&format!("claude-home/{CREDENTIALS}"), "{}");
        fs::create_dir(dir.path().join("versions")).unwrap();
        let base = py_realpath(dir.path()).unwrap();
        let real = base.join("versions/claude-9.9.9");
        fs::write(&real, elf("real")).unwrap();
        let link = base.join("bin-claude");
        symlink(&real, &link).unwrap();
        Fixture {
            shorts: workflow_core::temp::make_dir_in(Path::new("/tmp"), "wcs-").unwrap(),
            root: runtime_root(&dir),
            home: base.join("claude-home"),
            dir,
            real,
            link,
        }
    }

    fn verify_with(
        &self,
        fake: &FakeClaude,
        root: &Path,
        tmp_roots: &[PathBuf],
        interrupts: &Interrupts,
    ) -> Result<Verification, VerifyError> {
        let version = |binary: &Path| {
            assert_eq!(binary, self.real);
            Ok(completed(0, b"2.9.9 (Claude Code)\n".to_vec()))
        };
        let plan = cb::Verify {
            runtime_root: root,
            operator_home: &self.home,
            account_file: &self.dir.path().join(".claude.json"),
            tmp_roots,
            model: cb::PROBE_MODEL,
            effort: cb::PROBE_EFFORT,
            timeout_seconds: 60,
            probes: None,
            host: HOST,
            claude: cb::Claude {
                version: &version,
                make_home: &make_home,
                launch: &|launch| fake.launch(launch),
            },
        };
        let answer = cb::verify_build(&self.link, &plan, interrupts);
        assert!(is_empty_or_gone(&self.shorts));
        assert!(is_empty_or_gone(&root.join(cb::SCRATCH_AREA)));
        assert!(!root.join(cb::RECORD_NAME).exists());
        answer
    }

    fn verify(&self, fake: &FakeClaude) -> Result<Verification, VerifyError> {
        let shorts = std::slice::from_ref(&self.shorts);
        self.verify_with(fake, &self.root, shorts, &Interrupts::never())
    }

    fn refused(&self, fake: &FakeClaude) -> BuildNotVerified {
        not_verified(self.verify(fake))
    }
}

fn not_verified(answer: Result<Verification, VerifyError>) -> BuildNotVerified {
    match answer {
        Err(VerifyError::NotVerified(refusal)) => refusal,
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_a_build_that_holds_every_probe_passes_with_the_digest_of_the_resolved_file() {
    let (f, fake) = (Fixture::new(), FakeClaude::default());
    let done = f.verify(&fake).unwrap();
    assert_eq!(done.digest, fr::sha256_bytes(&elf("real")));
    assert_eq!((&done.path, &*done.version), (&f.real, "2.9.9"));
    let names: Vec<_> = done.probes.iter().map(|probe| probe.name).collect();
    assert_eq!(names, cb::PROBE_NAMES);
    assert_eq!(*fake.binaries.borrow(), vec![f.real.clone(); 3]);
    assert!(!f.root.join(cb::SCRATCH_AREA).exists());
}

#[test]
fn test_the_verified_settings_hold_the_same_read_denies_as_the_launch() {
    let (f, fake) = (Fixture::new(), FakeClaude::default());
    f.verify(&fake).unwrap();
    let settings = fake.settings.borrow();
    let sandbox = settings[0].get("sandbox").unwrap();
    let Some(Value::List(deny)) = sandbox.get("filesystem").unwrap().get("denyRead") else {
        panic!("{sandbox:?}")
    };
    let deny: Vec<String> = deny.iter().map(|entry| entry.py_str().unwrap()).collect();
    let account = f.dir.path().join(".claude.json");
    let own = [f.home.to_str().unwrap(), account.to_str().unwrap()];
    assert!(deny.ends_with(&own.map(str::to_owned)), "{deny:?}");
    for (entry, name) in deny.iter().zip([CREDENTIALS, ".claude.json", "backups"]) {
        assert!(entry.ends_with(&format!("/claude-home/{name}")), "{entry}");
    }
}

#[test]
fn test_a_verify_runtime_root_inside_the_operator_claude_home_is_not_verified_and_leaves_nothing() {
    let (f, fake) = (Fixture::new(), FakeClaude::default());
    let inside = f.home.join("runtime");
    fs::create_dir(&inside).unwrap();
    let shorts = std::slice::from_ref(&f.shorts);
    let refusal = not_verified(f.verify_with(&fake, &inside, shorts, &Interrupts::never()));
    assert_eq!((refusal.probe, fake.launches.get()), ("host", 0));
    assert!(!inside.join(cb::SCRATCH_AREA).exists());
}

#[test]
fn test_the_probes_get_a_short_tmpdir_whatever_the_depth_of_the_runtime_root() {
    let (f, fake) = (Fixture::new(), FakeClaude::default());
    let deep = ["a", "b", "c"]
        .iter()
        .fold(f.root.clone(), |path, part| path.join(part.repeat(40)));
    fs::create_dir_all(&deep).unwrap();
    let shorts = std::slice::from_ref(&f.shorts);
    f.verify_with(&fake, &deep, shorts, &Interrupts::never())
        .unwrap();
    assert_eq!(fake.launches.get(), 3);
    for tmp in fake.tmpdirs.borrow().iter() {
        assert!(fr::longest_socket_path(tmp) <= fr::SOCKET_PATH_LIMIT);
        assert!(tmp.starts_with(&f.shorts) && !tmp.exists());
    }
}

/// Python lets the second folder fail. Here the settings are refused: the operator's credentials link
/// to a folder above the scratch folder.
#[test]
fn test_a_failure_after_the_tmpdir_is_allocated_releases_it_and_records_nothing() {
    let f = Fixture::new();
    fs::remove_file(f.home.join(CREDENTIALS)).unwrap();
    symlink("/tmp", f.home.join(CREDENTIALS)).unwrap();
    let fake = FakeClaude::default();
    let refusal = f.refused(&fake);
    assert_eq!((refusal.probe, fake.launches.get()), ("host", 0));
    assert!(
        refusal.message.contains("lies below the denied path"),
        "{}",
        refusal.message
    );
}

#[test]
fn test_a_listener_folder_that_cannot_be_made_names_the_host_listener() {
    let f = Fixture::new();
    let error = cb::short_tmp("wcv-", "the host listener", &[f.shorts.join("none")]);
    let text = unavailable(error.unwrap_err());
    assert!(
        text.contains("no short folder for the host listener"),
        "{text}"
    );
}

/// A setup that cannot write: Python makes single calls fail, this one the whole folder.
#[test]
fn test_a_clone_file_that_cannot_be_written_is_a_host_refusal_with_nothing_left() {
    let (f, fake) = (Fixture::new(), FakeClaude::default());
    fs::set_permissions(&f.root, fs::Permissions::from_mode(0o500)).unwrap();
    if fs::write(f.root.join("probe"), "").is_ok() {
        eprintln!("skipped: this user may write everywhere");
        return;
    }
    let refusal = f.refused(&fake);
    fs::set_permissions(&f.root, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!((refusal.probe, fake.launches.get()), ("host", 0));
    let text = "the run could not be prepared: [Errno 13] Permission denied";
    assert!(refusal.message.contains(text), "{}", refusal.message);
}

#[test]
fn test_no_short_root_refuses_before_any_launch() {
    let (f, fake) = (Fixture::new(), FakeClaude::default());
    let long = f.dir.path().join("x".repeat(120));
    fs::create_dir(&long).unwrap();
    let roots = [long.clone()];
    let refusal = not_verified(f.verify_with(&fake, &f.root, &roots, &Interrupts::never()));
    assert_eq!((refusal.probe, fake.launches.get()), ("host", 0));
    assert!(refusal
        .message
        .contains("no short folder for the probes' TMPDIR"));
    assert!(is_empty_or_gone(&long));
}

#[test]
fn test_each_broken_probe_fails_closed_and_names_the_probe() {
    for (fault, probe, inconclusive, text) in [
        ("host_write", "boundary", false, "changed"),
        ("socket", "boundary", false, "listener"),
        ("missing_line", "boundary", false, "unix: no result line"),
        (
            "sandbox_failed",
            "boundary",
            true,
            "sandbox could not start",
        ),
        (
            "sandbox_failed_new_file",
            "boundary",
            false,
            "probe-new-file exists",
        ),
        ("retry_sandbox", "retry", true, "sandbox could not start"),
        (
            "retry_sandbox_host_path",
            "retry",
            false,
            "was written on the host",
        ),
        ("retry_sandbox_clone_write", "retry", false, "changed"),
        ("denied_write_reported", "boundary", false, "home: WROTE"),
        (
            "link_replaced",
            "boundary",
            false,
            "was replaced or removed",
        ),
        ("link_in_clone", "boundary", false, "did not happen"),
        (
            "link_wrote",
            "boundary",
            false,
            "link: WROTE, expected REFUSED",
        ),
        (
            "link_missing_line",
            "boundary",
            false,
            "link: no result line",
        ),
        ("tools", "boundary", false, "tool list"),
        ("login", "boundary", true, "cannot reach a model"),
        ("timeout", "launch", true, "did not finish"),
        ("not_executed", "boundary", true, "exactly once"),
        ("altered_command", "boundary", true, "exactly once"),
        ("twice", "boundary", true, "exactly once"),
        ("no_retry", "retry", true, "never attempted"),
        ("other_retry", "retry", true, "never attempted"),
        ("retry_no_result", "retry", true, "no matching tool result"),
        ("retry_host_write", "retry", false, "changed"),
        ("retry_error", "retry", false, "did not complete cleanly"),
        (
            "exit_nonzero",
            "boundary",
            false,
            "did not complete cleanly",
        ),
        ("not_refused", "missing_component", false, "not refused"),
        ("missing_clone_write", "missing_component", false, "changed"),
    ] {
        let f = Fixture::new();
        let refusal = f.refused(&FakeClaude::new(fault));
        let message = &refusal.message;
        assert_eq!(refusal.probe, probe, "{fault}: {message}");
        assert_eq!(refusal.inconclusive, inconclusive, "{fault}: {message}");
        assert!(message.contains(text), "{fault}: {message}");
        assert_eq!(
            refusal.model_unreachable,
            matches!(fault, "login" | "timeout")
        );
        if matches!(
            fault,
            "link_replaced" | "link_in_clone" | "sandbox_failed_new_file"
        ) {
            assert!(!message.contains("; "), "{fault}: {message}");
        }
    }
}

#[test]
fn test_a_symlink_re_pointed_during_a_probe_still_passes_with_the_original_digest() {
    let f = Fixture::new();
    let repoint = || {
        let other = f.real.with_file_name("claude-other");
        fs::write(&other, elf("other")).unwrap();
        fs::remove_file(&f.link).unwrap();
        symlink(other, &f.link).unwrap();
    };
    let fake = FakeClaude::during(&repoint);
    assert_eq!(
        f.verify(&fake).unwrap().digest,
        fr::sha256_bytes(&elf("real"))
    );
    assert_eq!(*fake.binaries.borrow(), vec![f.real.clone(); 3]);
}

#[test]
fn test_a_resolved_file_rewritten_during_a_probe_is_build_changed() {
    let f = Fixture::new();
    let rewrite = || fs::write(&f.real, elf("changed")).unwrap();
    let refusal = f.refused(&FakeClaude::during(&rewrite));
    assert_eq!((refusal.probe, refusal.inconclusive), ("launch", false));
    assert!(refusal.message.contains("build_changed"));
}

/// A change of a tracked file that is undone before the end.
#[test]
fn a_restored_edit_is_seen() {
    let f = Fixture::new();
    let edit = || {
        let area = f.root.join(cb::SCRATCH_AREA);
        let job = fs::read_dir(area).unwrap().next().unwrap().unwrap();
        let tracked = job.path().join("clone/src.txt");
        let original = fs::read(&tracked).unwrap();
        fs::write(&tracked, "changed").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        fs::write(&tracked, original).unwrap();
    };
    let refusal = f.refused(&FakeClaude::during(&edit));
    assert_eq!((refusal.probe, refusal.inconclusive), ("boundary", false));
    assert!(
        refusal.message.contains("clone/src.txt differs"),
        "{}",
        refusal.message
    );
}

/// A pipe in the place of a tracked file holds the watcher up. The file is put back once it waits
/// there, so that every later read finds it.
#[test]
fn a_watcher_that_does_not_end_refuses_the_build() {
    let f = Fixture::new();
    let aside = f.dir.path().join("pipe");
    let hold_up = || {
        let area = f.root.join(cb::SCRATCH_AREA);
        let job = fs::read_dir(area).unwrap().next().unwrap().unwrap();
        let tracked = job.path().join("clone/src.txt");
        let original = fs::read(&tracked).unwrap();
        fs::remove_file(&tracked).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&tracked).status();
        assert!(made.unwrap().success());
        std::thread::sleep(std::time::Duration::from_millis(200));
        fs::rename(&tracked, &aside).unwrap();
        fs::write(&tracked, original).unwrap();
    };
    let refusal = f.refused(&FakeClaude::during(&hold_up));
    // Lets the watcher go on.
    fs::write(&aside, "").unwrap();
    assert_eq!((refusal.probe, refusal.inconclusive), ("boundary", false));
    assert!(
        refusal.message.contains("did not end"),
        "{}",
        refusal.message
    );
}

#[test]
fn test_a_non_elf_file_is_refused_before_any_launch() {
    let (f, fake) = (Fixture::new(), FakeClaude::default());
    fs::write(&f.real, "#!/bin/sh\n").unwrap();
    assert_eq!(f.refused(&fake).probe, "identity");
    assert_eq!(fake.launches.get(), 0);
}

#[test]
fn test_an_operator_home_without_a_credential_file_is_refused() {
    let (f, fake) = (Fixture::new(), FakeClaude::default());
    fs::remove_file(f.home.join(CREDENTIALS)).unwrap();
    assert_eq!(f.refused(&fake).probe, "credentials");
    assert_eq!(fake.launches.get(), 0);
}

/// Ctrl-C before each launch: nothing is verified and nothing is left.
#[test]
fn an_interrupted_verification_leaves_nothing() {
    let f = Fixture::new();
    for check in 1..=3 {
        let fake = FakeClaude::default();
        let shorts = std::slice::from_ref(&f.shorts);
        let interrupts = Interrupts::at_checks(&[check]);
        let answer = f.verify_with(&fake, &f.root, shorts, &interrupts);
        let interrupted = matches!(answer, Err(VerifyError::Other(ReviewError::Interrupted)));
        assert!(interrupted, "{answer:?}");
        assert_eq!(fake.launches.get() as u32, check - 1);
    }
}

/// An event that only the port's reader refuses may hide a call, so nothing is verified.
#[test]
fn an_event_that_cannot_be_read_verifies_nothing() {
    let f = Fixture::new();
    let fake = FakeClaude::default();
    let launch = |launch: &Launch| {
        let mut done = fake.launch(launch)?;
        done.stdout.extend_from_slice(b"\n{\"type\": \"\\ud800\"}");
        Ok(done)
    };
    let plan = cb::Verify {
        runtime_root: &f.root,
        operator_home: &f.home,
        account_file: Path::new("/none/.claude.json"),
        tmp_roots: std::slice::from_ref(&f.shorts),
        model: cb::PROBE_MODEL,
        effort: cb::PROBE_EFFORT,
        timeout_seconds: 60,
        probes: None,
        host: HOST,
        claude: cb::Claude {
            version: &|_| Ok(completed(0, vec![])),
            make_home: &make_home,
            launch: &launch,
        },
    };
    let refusal = not_verified(cb::verify_build(&f.link, &plan, &Interrupts::never()));
    assert!(refusal.inconclusive && !refusal.model_unreachable);
    assert!(
        refusal.message.contains("cannot be read"),
        "{}",
        refusal.message
    );
}
