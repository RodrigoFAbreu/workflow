//! Tests of `retention::launch_script` and `fetch` with real processes and signals.
//!
//! The program has a `main` of its own: it is also the launcher that starts a script in a new
//! session, and it changes its own `PATH` and takes signals, so the tests run one after the
//! other. A stand-in `python3` runs the scripts, which are for `sh`.

#![deny(unsafe_code)]

use std::ffi::OsStr;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use workflow_core::sys_access::{default_action, Signal};
use workflow_manager::retention::{
    fetch, launch_script, Finished, LaunchError, NotAvailable, Outcome, SCRIPT, STEP_PYTHON,
};
use workflow_platform::process::{start_launcher_if_asked, Interrupts};

const LONG: Duration = Duration::from_secs(60);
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
    /// A target and a stand-in `python3`, which says that it is 3.11.
    fn new(name: &str) -> Scratch {
        let id = std::process::id();
        let base = std::env::temp_dir().join(format!("wm-retention-{id}-{name}"));
        let scratch = Scratch(base);
        let own = scratch.0.join("t").join(SCRIPT);
        fs::create_dir_all(own.parent().unwrap()).unwrap();
        fs::write(own, "").unwrap();
        fs::create_dir_all(scratch.script().parent().unwrap()).unwrap();
        scratch.python("echo 3.11");
        let entries = [scratch.0.join("bin"), "/usr/bin".into(), "/bin".into()];
        std::env::set_var("PATH", std::env::join_paths(entries).unwrap());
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
        scratch.python(&format!("echo {good}"));
        let done = scratch.launch("echo $#; exit 3", LONG, interrupts);
        let done = done.unwrap();
        assert_eq!((done.returncode, done.stdout), (3, b"1\n".to_vec()));
    }
    let old = |version| {
        format!(
            "the `python3` on the PATH is Python {version}; the retention script needs 3.11 or \
             later"
        )
    };
    let silent =
        |code| format!("the `python3` on the PATH did not tell its version (exit status {code})");
    let cases = [
        ("echo 3.10", old("3.10")),
        ("echo 3.9", old("3.9")),
        ("echo 2.7", old("2.7")),
        ("echo 3.14; exit 1", silent("1")),
        ("echo 3.14; kill -9 $$", silent("-9")),
        ("echo 3", silent("0")),
        ("echo Python 3.14", silent("0")),
        (":", silent("0")),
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

fn no_python_on_the_path(scratch: &Scratch, _: &Interrupts) {
    let ran = scratch.0.join("ran");
    let other = format!("#!/bin/sh\necho x > '{}'\n", ran.display());
    scratch.executable(&scratch.0.join("t/bin/python3"), &other);
    scratch.executable(&scratch.script().with_file_name("python3"), &other);
    let inside = scratch.0.join("t/bin");
    let entries = [&inside, Path::new(""), Path::new("."), Path::new("bin")];
    std::env::set_var("PATH", std::env::join_paths(entries).unwrap());
    let refusal = scratch.refusal();
    let cause = "there is no `python3` on the PATH that the script gets";
    assert_eq!(
        (&refusal.cause[..], &refusal.step[..]),
        (cause, STEP_PYTHON)
    );
    assert!(!scratch.ran());
}
