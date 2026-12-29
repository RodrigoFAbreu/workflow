//! Tests of `retention::launch_script` and `fetch`, and of the alert over them, with real processes
//! and signals.
//!
//! The program has a `main` of its own: it is also the launcher that starts a script in a new
//! session, and it changes its own `PATH` and takes signals, so the tests run one after the
//! other. A stand-in `python3` runs the scripts, which are for `sh`.

#![deny(unsafe_code)]

use std::ffi::OsStr;
use std::fs;
use std::ops::Deref;
use std::os::unix::fs::symlink;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use workflow_core::errors::WorkflowError;
use workflow_core::sys_access::{default_action, Signal};
use workflow_manager::release::{sha256, Release};
use workflow_manager::retention::{
    fetch, launch_script, Finished, LaunchError, NotAvailable, Outcome, EXECUTED, SCRIPT,
    STEP_PYTHON,
};
use workflow_manager::retention_alert::{
    alert_lines, checked_fetch, release_script, Failure, ScriptError, ScriptState,
};
use workflow_manager::retention_alert_json::document;
use workflow_manager::retention_policy::digest_of;
use workflow_platform::process::{start_launcher_if_asked, Interrupts};
use workflow_pyvalue::value::{dumps, loads, Value};

const LONG: Duration = Duration::from_secs(60);
/// The programs of the host that the scripts start.
const TOOLS: [&str; 3] = ["cat", "setsid", "sleep"];
/// A child that ignores SIGTERM, and the ids of both processes in `pids`.
const FAMILY: &str = "(trap '' TERM; exec sleep 60) &\necho $! $$ >> \"$1/pids\"\n";

type Test = fn(&Scratch, &Interrupts);

macro_rules! tests {
    ($($name:ident),* $(,)?) => { &[$((stringify!($name), $name as Test)),*] };
}

const TESTS: &[(&str, Test)] = tests![
    a_timeout_ends_the_whole_group,
    a_ctrl_c_ends_the_whole_group,
    a_ctrl_c_ends_the_version_check,
    every_check_ends_the_call,
    a_process_that_left_the_group,
    the_version_of_python,
    a_python_with_its_version_in_its_name,
    a_ctrl_c_passes_every_boundary,
    nothing_is_asked_unless_the_policy_alerts,
    the_copy_lasts_as_long_as_the_script_is_held,
    // Last: it leaves a PATH without the programs that the others need.
    no_python_on_the_path,
];

fn main() -> ExitCode {
    start_launcher_if_asked();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let filters: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let chosen = |name: &str| filters.is_empty() || filters.iter().any(|f| name.contains(*f));
    let chosen = TESTS.iter().filter(|(name, _)| chosen(name));
    if args.iter().any(|a| a == "--list") {
        chosen.for_each(|(name, _)| println!("{name}: test"));
        return ExitCode::SUCCESS;
    }
    // Whatever started this program may ignore it.
    default_action(Signal::Interrupt).unwrap();
    let interrupts = Interrupts::install().unwrap();
    let mut failed = 0;
    for (name, test) in chosen {
        let scratch = Scratch::new(name);
        let passed = catch_unwind(AssertUnwindSafe(|| test(&scratch, &interrupts))).is_ok();
        println!("test {name} ... {}", if passed { "ok" } else { "FAILED" });
        failed += u8::from(!passed);
    }
    println!("{failed} failed");
    ExitCode::from(u8::from(failed > 0))
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Scratch {
    /// A target and a stand-in `python3`, which says that it is 3.11. The `PATH` is its folder alone,
    /// with links to the tools: a Python of the host would be found beside one that is too old.
    fn new(name: &str) -> Scratch {
        let id = std::process::id();
        let base = std::env::temp_dir().join(format!("wm-retention-{id}-{name}"));
        let scratch = Scratch(base);
        let own = scratch.0.join("t").join(SCRIPT);
        fs::create_dir_all(own.parent().unwrap()).unwrap();
        fs::write(own, "").unwrap();
        fs::create_dir_all(scratch.script().parent().unwrap()).unwrap();
        scratch.python(&told("3.11"));
        let bin = scratch.0.join("bin");
        for tool in TOOLS {
            let mut places = ["/usr/bin", "/bin"]
                .map(|folder| Path::new(folder).join(tool))
                .into_iter();
            symlink(places.find(|file| file.exists()).unwrap(), bin.join(tool)).unwrap();
        }
        std::env::set_var("PATH", bin);
        scratch
    }

    fn script(&self) -> PathBuf {
        self.0.join("release").join(SCRIPT)
    }

    /// Give `python3` this answer to the question for its version.
    fn python(&self, answer: &str) {
        let body = format!(
            "#!/bin/sh\nif [ \"$3\" = -c ]; then {answer}; exit; fi\nshift 2\nexec /bin/sh \"$@\"\n"
        );
        self.executable(&self.0.join("bin/python3"), &body);
    }

    /// `sh` writes it: a child could still have a descriptor of ours when the file is started.
    fn executable(&self, file: &Path, body: &str) {
        let write = "mkdir -p \"${1%/*}\"; printf %s \"$2\" > \"$1\"; chmod 755 \"$1\"";
        let done = Command::new("/bin/sh")
            .args(["-c", write, "sh"])
            .args([file.as_os_str(), OsStr::new(body)])
            .env("PATH", "/usr/bin:/bin")
            .status();
        assert!(done.unwrap().success());
    }

    /// Run the script `body`; its first argument is the scratch folder.
    fn launch(
        &self,
        body: &str,
        timeout: Duration,
        interrupts: &Interrupts,
    ) -> Result<Finished, LaunchError> {
        fs::write(self.script(), body).unwrap();
        let args = [self.0.as_os_str()];
        launch_script(
            &self.0.join("t"),
            &args,
            timeout,
            &self.script(),
            interrupts,
        )
    }

    /// The process ids that the scripts wrote, and forget them.
    fn pids(&self) -> Vec<u32> {
        let file = self.0.join("pids");
        let text = fs::read_to_string(&file).unwrap_or_default();
        let _ = fs::remove_file(file);
        text.split_whitespace()
            .map(|n| n.parse().unwrap())
            .collect()
    }

    fn refusal(&self) -> NotAvailable {
        match fetch(
            &self.0.join("t"),
            &self.script(),
            LONG,
            &Interrupts::never(),
        ) {
            Ok(Outcome::Refusal(refusal)) => refusal,
            other => panic!("{other:?}"),
        }
    }

    /// Whether something ran that must not.
    fn ran(&self) -> bool {
        self.0.join("ran").exists()
    }
}

/// The answer of a stand-in that is Python `version`.
fn told(version: &str) -> String {
    format!("printf '{version}\\n%s' \"$0\"")
}

/// Whether `pid` runs. A zombie does not.
fn runs(pid: u32) -> bool {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    let after = stat.rsplit_once(')').map_or("", |(_, rest)| rest);
    !matches!(after.trim_start().chars().next(), None | Some('Z' | 'X'))
}

/// The kill was sent already; the end of a process that is not our child takes a moment.
fn assert_all_end(pids: &[u32]) {
    let end = Instant::now() + Duration::from_secs(10);
    while pids.iter().any(|pid| runs(*pid)) {
        assert!(Instant::now() < end, "{pids:?} still run");
        std::thread::sleep(Duration::from_millis(5));
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

fn a_timeout_ends_the_whole_group(scratch: &Scratch, interrupts: &Interrupts) {
    // On a slow machine the script may not have come far enough within the first limit.
    for seconds in [1, 4, 16] {
        let limit = Duration::from_secs(seconds);
        let done = scratch.launch(&format!("{FAMILY}wait"), limit, interrupts);
        assert_eq!(done, Err(LaunchError::Timeout));
        let pids = scratch.pids();
        assert_all_end(&pids);
        if pids.len() == 2 {
            return;
        }
    }
    panic!("the script never started its child");
}

fn a_ctrl_c_ends_the_whole_group(scratch: &Scratch, interrupts: &Interrupts) {
    // The script's parent is this program.
    let body = format!("{FAMILY}kill -INT $PPID\nwait");
    let done = scratch.launch(&body, LONG, interrupts);
    assert_eq!(done, Err(LaunchError::Interrupted));
    let pids = scratch.pids();
    assert_eq!(pids.len(), 2);
    assert_all_end(&pids);
    assert!(interrupts.check().is_ok(), "the Ctrl-C was not taken");
}

fn a_ctrl_c_ends_the_version_check(scratch: &Scratch, interrupts: &Interrupts) {
    let pids = scratch.0.join("pids");
    let family = FAMILY.replace("$1/pids", pids.to_str().unwrap());
    scratch.python(&format!("{family}kill -INT $PPID; wait"));
    let done = scratch.launch("echo x > \"$1/ran\"", LONG, interrupts);
    assert_eq!(done, Err(LaunchError::Interrupted));
    let pids = scratch.pids();
    assert_eq!(pids.len(), 2);
    assert_all_end(&pids);
    assert!(!scratch.ran());
}

/// The checks are before each of the two programs and in the wait for it.
fn every_check_ends_the_call(scratch: &Scratch, _: &Interrupts) {
    let body = "echo $$ >> \"$1/pids\"; exec sleep 60";
    for check in 1..=4 {
        let done = scratch.launch(body, LONG, &Interrupts::at_checks(&[check]));
        assert_eq!(done, Err(LaunchError::Interrupted), "{check}");
        let pids = scratch.pids();
        assert!(check == 4 || pids.is_empty(), "{check}");
        assert_all_end(&pids);
    }
    let done = scratch.launch("echo done", LONG, &Interrupts::at_checks(&[5]));
    assert_eq!(done.unwrap().stdout, b"done\n");
}

/// It holds the output, so the call waits for the limit, as in Python. It is not ours to end.
fn a_process_that_left_the_group(scratch: &Scratch, interrupts: &Interrupts) {
    let body = "setsid sh -c 'echo $$ > \"$1/pids\"; exec sleep 60' sh \"$1\" &\n\
                while [ ! -s \"$1/pids\" ]; do sleep 0.01; done";
    let done = scratch.launch(body, Duration::from_secs(1), interrupts);
    let pids = scratch.pids();
    for pid in &pids {
        let mut end = Command::new("/bin/sh");
        end.args(["-c", &format!("kill {pid}")]);
        let _ = end.stderr(Stdio::null()).status();
    }
    assert_all_end(&pids);
    assert_eq!(done, Err(LaunchError::Timeout));
}

fn the_version_of_python(scratch: &Scratch, interrupts: &Interrupts) {
    for good in ["3.11", "3.14", "3.100", "4.0"] {
        scratch.python(&told(good));
        let done = scratch.launch("echo $#; exit 3", LONG, interrupts);
        let done = done.unwrap();
        assert_eq!((done.returncode, done.stdout), (3, b"1\n".to_vec()));
    }
    let old = |version| {
        format!(
            "python3 is Python {version}; there is no python3.14, python3.13, python3.12 or \
             python3.11 on the PATH"
        )
    };
    let silent = |how| format!("python3 did not tell its version ({how})");
    let cases = [
        ("echo 3.10", old("3.10")),
        ("echo 3.9", old("3.9")),
        ("echo 2.7", old("2.7")),
        ("echo 3.14; exit 1", silent("exit status: 1")),
        ("echo 3.14; kill -9 $$", silent("signal: 9 (SIGKILL)")),
        ("echo 3", silent("exit status: 0")),
        ("echo Python 3.14", silent("exit status: 0")),
        (":", silent("exit status: 0")),
    ];
    for (answer, cause) in cases {
        scratch.python(answer);
        let step = STEP_PYTHON.to_owned();
        let refusal = NotAvailable { cause, step };
        let done = scratch.launch("echo x > \"$1/ran\"", LONG, interrupts);
        assert_eq!(done, Err(LaunchError::NoPython(refusal.clone())));
        assert_eq!(scratch.refusal(), refusal);
        assert!(!scratch.ran(), "{answer}");
    }
}

/// Beside a `python3` that is too old, and with the script started by the program's own path.
fn a_python_with_its_version_in_its_name(scratch: &Scratch, interrupts: &Interrupts) {
    scratch.python("echo 3.10");
    let named = scratch.0.join("bin/python3.13");
    let body = "#!/bin/sh\nif [ \"$3\" = -c ]; then printf '3.13\\n%s' \"$0\"; exit; fi\n\
                echo \"$0\" \"$1\" \"$2\"\n";
    scratch.executable(&named, body);
    let done = scratch.launch("", LONG, interrupts).unwrap();
    assert_eq!(
        String::from_utf8(done.stdout).unwrap(),
        format!("{} -I -B\n", named.display())
    );
}

fn no_python_on_the_path(scratch: &Scratch, _: &Interrupts) {
    let ran = scratch.0.join("ran");
    let other = format!("#!/bin/sh\necho x > '{}'\n", ran.display());
    scratch.executable(&scratch.0.join("t/bin/python3"), &other);
    scratch.executable(&scratch.script().with_file_name("python3"), &other);
    let inside = scratch.0.join("t/bin");
    let entries = [&inside, Path::new(""), Path::new("."), Path::new("bin")];
    std::env::set_var("PATH", std::env::join_paths(entries).unwrap());
    let refusal = scratch.refusal();
    let cause = format!(
        "there is no python3, python3.14, python3.13, python3.12 or python3.11 on the PATH ({} is \
         not used: it lies in the repository, or its PATH entry is not absolute)",
        inside.join("python3").display()
    );
    assert_eq!(
        (&refusal.cause[..], &refusal.step[..]),
        (&cause[..], STEP_PYTHON)
    );
    assert!(!scratch.ran());
}

// ---------------------------------------------------------------------------
// The retention alert
// ---------------------------------------------------------------------------

const REPORT: &str = r#"{"schema_version":1,"kind":"retention-report","complete":true,
"read_errors":[],"repository":"o/r","archive_dir":"/a","ttl_days":30,"keep_recent":3,
"finished":[],"kept_recent":[],"not_finished":[],
"totals":{"finished":0,"finished_folder_bytes":0,"archives":9,"prunable":0}}"#;

/// A release that removes its folder when it is dropped, as a snapshot does.
#[derive(Debug)]
struct Snapshot(Release, PathBuf);

impl Deref for Snapshot {
    type Target = Release;

    fn deref(&self) -> &Release {
        &self.0
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.1).unwrap();
    }
}

impl Scratch {
    /// Install a release whose two files hold `body`, and give the release's folder.
    fn install(&self, body: &str) -> PathBuf {
        let folder = self.0.join("snapshot");
        let target = self.0.join("t");
        let mut artifacts = Vec::new();
        let mut managed = Vec::new();
        for path in EXECUTED {
            for root in [&folder, &target] {
                fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
                fs::write(root.join(path), body).unwrap();
            }
            let digest = sha256(body.as_bytes());
            artifacts.push(format!(
                r#"{{"target_path":"{path}","location":"{path}","sha256":"{digest}","size":1,
                "executable":false,"category":"distribution"}}"#
            ));
            managed.push(format!(r#""{path}":{{"sha256":"{digest}"}}"#));
        }
        let manifest = format!(
            r#"{{"workflow_version":"90.3.0","upstream":{{}},"artifacts":[{}],"templates":[]}}"#,
            artifacts.join(",")
        );
        fs::write(folder.join("manifest.json"), manifest).unwrap();
        let record = format!(
            r#"{{"schema_version":1,"workflow_version":"90.3.0","profile":"runtime",
            "upstream":{{}},"managed":{{{}}}}}"#,
            managed.join(",")
        );
        self.put("installation.json", &record);
        folder
    }

    fn put(&self, name: &str, text: &str) {
        let folder = self.0.join("t/.workflow-manager");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(name), text).unwrap();
    }

    fn adopt(&self, mode: &str) {
        let policy =
            format!(r#"{{"schema_version":1,"mode":"{mode}","thresholds":{{"archives":1}}}}"#);
        let digest = digest_of(&loads(&policy).unwrap()).unwrap();
        self.put("retention-policy.json", &policy);
        let record = format!(
            r#"{{"schema_version":1,"sha256":"{digest}","adopted_at":"2000-01-01T00:00:00Z",
            "confirmation":"Adopt the retention policy {}.","policy":{policy}}}"#,
            &digest[..12]
        );
        self.put("retention-adoption.json", &record);
    }
}

fn installed() -> Value {
    Value::Str("90.3.0".to_owned())
}

fn snapshot(folder: &Path) -> Result<Snapshot, Failure> {
    Ok(Snapshot(Release::new(folder)?, folder.to_owned()))
}

fn a_ctrl_c_passes_every_boundary(scratch: &Scratch, _: &Interrupts) {
    let folder = scratch.install("echo $$ >> \"$4/../pids\"; exec sleep 60\n");
    let target = scratch.0.join("t");
    scratch.adopt("notify");
    let version = installed();

    // While the release is resolved.
    let stopped = release_script::<Snapshot>(&target, &version, || Err(Failure::Interrupted));
    assert_eq!(
        stopped.unwrap_err(),
        ScriptError::Stopped(Failure::Interrupted)
    );
    // While the script runs; the release is kept, to be resolved again.
    let run = |check: u32| {
        let release = || Release::new(&folder).map(Box::new).map_err(Failure::from);
        let open = || release_script(&target, &version, release);
        checked_fetch(&target, open, &Interrupts::at_checks(&[check]))
    };
    let ok = || Ok(ScriptState::Ok);
    let refused = WorkflowError::domain_refusal("D-006", "made by the test");
    for check in 1..=4 {
        let lines = alert_lines(&target, &version, ok, || run(check));
        assert_eq!(lines, Err(Failure::Interrupted), "{check}");
        let found = document(&target, &version, ok, || run(check));
        assert_eq!(found.unwrap_err(), Failure::Interrupted, "{check}");
        assert_all_end(&scratch.pids());
    }
    for passed in [Failure::Interrupted, Failure::Refused(refused)] {
        let state = || Err(passed.clone());
        let lines = alert_lines(&target, &version, state, || unreachable!());
        assert_eq!(lines, Err(passed.clone()));
        let found = document(&target, &version, state, || unreachable!());
        assert_eq!(found.unwrap_err(), passed);
    }
}

fn nothing_is_asked_unless_the_policy_alerts(scratch: &Scratch, _: &Interrupts) {
    let target = scratch.0.join("t");
    let silent = |when: &str| {
        let lines = alert_lines(
            &target,
            &installed(),
            || panic!("the script state was asked ({when})"),
            || panic!("a report was asked ({when})"),
        );
        assert_eq!(lines, Ok(Vec::new()), "{when}");
        let found = document(
            &target,
            &installed(),
            || panic!("the script state was asked ({when})"),
            || panic!("a report was asked ({when})"),
        );
        let text = found.unwrap().render().unwrap();
        assert!(text.contains("\"not_applicable\""), "{when}");
    };
    silent("no policy");
    for mode in ["off", "cleanup"] {
        scratch.adopt(mode);
        silent(mode);
    }
    scratch.adopt("both");
    scratch.put("retention-adoption.json", "{}");
    silent("a refused record");
    // An alerting policy asks, and a script that may not run gets no report asked for.
    scratch.adopt("both");
    let lines = alert_lines(
        &target,
        &installed(),
        || Ok(ScriptState::Modified),
        || panic!("a report was asked"),
    );
    assert_eq!(lines.unwrap().len(), 2);
}

fn the_copy_lasts_as_long_as_the_script_is_held(scratch: &Scratch, interrupts: &Interrupts) {
    let body = format!("cat <<'END'\n{REPORT}\nEND\n");
    let folder = scratch.install(&body);
    let target = scratch.0.join("t");
    let script = release_script(&target, &installed(), || snapshot(&folder)).unwrap();
    for _ in 0..2 {
        let found = fetch(&target, script.path(), LONG, interrupts).unwrap();
        let Outcome::Report(report) = found else {
            panic!("{found:?}");
        };
        assert_eq!(
            report,
            loads(REPORT).unwrap(),
            "{}",
            dumps(&report).unwrap()
        );
        assert!(script.path().is_file());
    }
    let path = script.path().to_owned();
    drop(script);
    assert!(!path.exists() && !folder.exists());
    // It is gone after the one run of a fetch, and when no script may run.
    for changed in [false, true] {
        let folder = scratch.install(&body);
        if changed {
            fs::write(target.join(SCRIPT), "exit 1\n").unwrap();
        }
        let open = || release_script(&target, &installed(), || snapshot(&folder));
        let found = checked_fetch(&target, open, interrupts).unwrap();
        assert_eq!(matches!(found, Outcome::Refusal(_)), changed);
        assert!(!folder.exists());
    }
}
