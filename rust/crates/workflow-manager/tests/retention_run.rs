//! Tests of `retention_run::run` with real processes and signals: a call that takes too long, and
//! a Ctrl-C at each point of a run. The m12 cases have a Ctrl-C during a call of the command.
//!
//! The program has a `main` of its own for the reasons given in `retention.rs`.

#![deny(unsafe_code)]

use std::ffi::OsStr;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use workflow_core::sys_access::{default_action, Signal};
use workflow_manager::retention_cleanup::{Action, Item, Plan};
use workflow_manager::retention_policy::digest_of;
use workflow_manager::retention_run::{run, Call, Event, Report, Settings, Step, Verdict};
use workflow_platform::process::{start_launcher_if_asked, Interrupts};
use workflow_pyvalue::value::loads;

type Test = fn(&Scratch, &Interrupts);

const TESTS: &[(&str, Test)] = &[
    ("a_call_that_takes_too_long", a_call_that_takes_too_long),
    ("a_ctrl_c_during_each_call", a_ctrl_c_during_each_call),
    (
        "a_ctrl_c_before_the_first_call",
        a_ctrl_c_before_the_first_call,
    ),
    ("a_ctrl_c_between_two_items", a_ctrl_c_between_two_items),
    (
        "a_ctrl_c_after_a_step_succeeded",
        a_ctrl_c_after_a_step_succeeded,
    ),
    (
        "a_ctrl_c_after_the_last_removal",
        a_ctrl_c_after_the_last_removal,
    ),
    ("no_further_call_at_any_check", no_further_call_at_any_check),
    // Last: it leaves a PATH without the programs that the others need.
    ("no_python_on_the_path", no_python_on_the_path),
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

/// What a script does at one of its calls: start a child that ignores SIGTERM, and wait for it.
const FAMILY: &str = "(trap '' TERM; exec sleep 60) & echo $! $$ >> \"$folder/pids\"";

/// The script: it says in `calls` what it was asked, does its part at one call, and succeeds.
const SCRIPT: &str = r#"
for root; do :; done
folder=${root%/t}
call=$1; [ "$1 $3" = "remove --json" ] && call=verify
echo "$call $2" >> "$folder/calls"
if [ "$call $2" = "@call@" ]; then
@does@
fi
kind=remove; [ "$call" = archive ] && kind=archive
mode=apply; [ "$call" = verify ] && mode=dry-run
echo "{\"work_item_id\":\"$2\",\"kind\":\"retention-$kind\",\"mode\":\"$mode\",\"result\":{\"archived\":true,\"removed\":true},\"verify\":{\"matches\":true}}"
"#;

/// What one run printed and gave.
#[derive(Debug)]
struct Done {
    lines: Vec<String>,
    report: Report,
    /// The calls that a script saw.
    calls: Vec<String>,
}

impl Scratch {
    /// A target with an adopted policy, and a stand-in `python3` that runs scripts with `sh`.
    fn new(name: &str) -> Scratch {
        let id = std::process::id();
        let base = std::env::temp_dir().join(format!("wm-retention-run-{id}-{name}"));
        let scratch = Scratch(base);
        let folder = scratch.0.join("t/.workflow-manager");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir(scratch.0.join("release")).unwrap();
        let policy = r#"{"schema_version":1,"mode":"cleanup","thresholds":{"finished_items":1}}"#;
        let digest = scratch.digest();
        fs::write(folder.join("retention-policy.json"), policy).unwrap();
        let record = format!(
            r#"{{"schema_version":1,"sha256":"{digest}","adopted_at":"2000-01-01T00:00:00Z",
            "confirmation":"Adopt the retention policy {}.","policy":{policy}}}"#,
            &digest[..12]
        );
        fs::write(folder.join("retention-adoption.json"), record).unwrap();
        // `sh` writes it: a child could still have a descriptor of ours when it is started.
        let python = "#!/bin/sh\n[ \"$3\" = -c ] && { printf '3.11\\n%s' \"$0\"; exit; }\n\
                      shift 2\nexec /bin/sh \"$@\"\n";
        let write = "mkdir \"$1\"; printf %s \"$2\" > \"$1/python3\"; chmod 755 \"$1/python3\"";
        let bin = scratch.0.join("bin");
        let done = Command::new("/bin/sh")
            .args(["-c", write, "sh"])
            .args([bin.as_os_str(), OsStr::new(python)])
            .status();
        assert!(done.unwrap().success());
        let entries = [bin, "/usr/bin".into(), "/bin".into()];
        std::env::set_var("PATH", std::env::join_paths(entries).unwrap());
        scratch
    }

    fn digest(&self) -> String {
        let policy = r#"{"schema_version":1,"mode":"cleanup","thresholds":{"finished_items":1}}"#;
        digest_of(&loads(policy).unwrap()).unwrap()
    }

    fn plan(&self) -> Plan {
        let item = |id: &str| Item {
            work_item_id: id.to_owned(),
            action: Action::ArchiveThenRemove,
            bytes: 0,
        };
        Plan {
            repository: "o/r".to_owned(),
            policy_digest: self.digest(),
            mode: "cleanup".to_owned(),
            thresholds: Vec::new(),
            before: Vec::new(),
            after: Vec::new(),
            reached: Vec::new(),
            candidates: 2,
            items: vec![item("a"), item("b")],
            skipped: Vec::new(),
            outcome: None,
            unknown_age: 0,
            kept: Vec::new(),
            keep_recent: 0,
            engine_keep: 0,
        }
    }

    /// Run the plan with a script that does `what` at the call `at`. `printed` sees each line.
    fn run(
        &self,
        (at, what): (&str, &str),
        settings: Settings,
        interrupts: &Interrupts,
        mut printed: impl FnMut(&str),
    ) -> Done {
        let script = self.0.join("release/script");
        fs::write(
            &script,
            SCRIPT.replace("@call@", at).replace("@does@", what),
        )
        .unwrap();
        let _ = fs::remove_file(self.0.join("calls"));
        let mut lines = Vec::new();
        let mut emit = |line: &str| {
            lines.push(line.to_owned());
            printed(line);
            Ok(())
        };
        let (target, plan) = (self.0.join("t"), self.plan());
        let report = run(&target, &plan, &script, settings, &mut emit, interrupts).unwrap();
        let calls = fs::read_to_string(self.0.join("calls")).unwrap_or_default();
        let calls = calls.lines().map(str::to_owned).collect();
        Done {
            lines,
            report,
            calls,
        }
    }

    /// The process ids that the scripts wrote, and forget them.
    fn pids(&self) -> Vec<u32> {
        let file = self.0.join("pids");
        let text = fs::read_to_string(&file).unwrap_or_default();
        let _ = fs::remove_file(file);
        let ids = text.split_whitespace();
        ids.map(|n| n.parse().unwrap()).collect()
    }
}

fn ctrl_c() {
    let own = std::process::id().to_string();
    let done = Command::new("kill").args(["-s", "INT", &own]).status();
    assert!(done.unwrap().success());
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

/// The script only does as it is asked.
const NEVER: (&str, &str) = ("", ":");
const ORDER: [&str; 6] = [
    "archive a",
    "verify a",
    "remove a",
    "archive b",
    "verify b",
    "remove b",
];

/// What the last line says of the item `id` when nobody knows how its `call` ended.
fn unknown(call: &str, id: &str) -> String {
    match call {
        "archive" => format!(
            "{id} may or may not be archived (the next preview shows which) and its folder is \
             untouched"
        ),
        "verify" => format!("; {id}'s folder is untouched;"),
        _ => format!(
            "{id} was archived and verified, but its folder's state is unknown and may be partly \
             removed"
        ),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

fn a_call_that_takes_too_long(scratch: &Scratch, interrupts: &Interrupts) {
    for (index, at) in ORDER.iter().enumerate().take(3) {
        let (call, id) = at.split_once(' ').unwrap();
        // On a slow machine the script may not have come far enough within the first limit.
        let done = [1, 4, 16].into_iter().find_map(|seconds| {
            let settings = Settings {
                timeout: Duration::from_secs(seconds),
                ..Settings::default()
            };
            let what = format!("{FAMILY}; wait");
            let done = scratch.run((at, &what), settings, interrupts, |_| ());
            let pids = scratch.pids();
            assert_all_end(&pids);
            (pids.len() == 2).then_some((done, seconds))
        });
        let (done, seconds) = done.expect("the script never started its child");
        assert_eq!(done.calls, ORDER[..=index]);
        let line = format!(
            "  1. a: stopped at {call}: the script did not finish within {seconds} seconds"
        );
        assert_eq!(done.lines[1], line);
        assert_eq!(done.lines[2], "  2. b: not attempted");
        assert!(done.lines[3].contains(&unknown(call, id)), "{done:?}");
        assert_eq!((done.report.exit_code, done.report.interrupted), (1, false));
    }
}

fn a_ctrl_c_during_each_call(scratch: &Scratch, interrupts: &Interrupts) {
    for (index, at) in ORDER.iter().enumerate() {
        let (call, id) = at.split_once(' ').unwrap();
        // The script's parent is this program.
        let what = format!("{FAMILY}; kill -INT $PPID; wait");
        let done = scratch.run((at, &what), Settings::default(), interrupts, |_| ());
        let pids = scratch.pids();
        assert_eq!(pids.len(), 2);
        assert_all_end(&pids);
        assert_eq!(done.calls, ORDER[..=index]);
        let last = done.lines.last().unwrap();
        assert!(last.contains(&unknown(call, id)), "{done:?}");
        let error = format!("retention cleanup: {id}: stopped at {call}: interrupted");
        assert_eq!(done.report.error, Some(error));
        assert_eq!((done.report.exit_code, done.report.interrupted), (1, true));
        assert_eq!(done.report.done, index / 3);
        assert!(interrupts.check().is_ok(), "the Ctrl-C was not taken");
    }
}

fn a_ctrl_c_before_the_first_call(scratch: &Scratch, interrupts: &Interrupts) {
    let done = scratch.run(NEVER, Settings::default(), interrupts, |line| {
        if line.contains("running plan") {
            ctrl_c();
        }
    });
    assert!(done.calls.is_empty() && done.report.calls.is_empty());
    let line = "  1. a: stopped before any call for this item: interrupted";
    assert_eq!(done.lines[1], line);
    assert!(done.lines[3].contains("; a was not touched;"), "{done:?}");
    assert_eq!((done.report.exit_code, done.report.started), (2, false));
    assert!(done.report.interrupted);
}

fn a_ctrl_c_between_two_items(scratch: &Scratch, interrupts: &Interrupts) {
    let done = scratch.run(NEVER, Settings::default(), interrupts, |line| {
        if line.starts_with("  1. a: archived") {
            ctrl_c();
        }
    });
    assert_eq!(done.calls, ORDER[..3]);
    assert_eq!(done.lines[1], "  1. a: archived 0 MiB, verified, removed");
    let line = "  2. b: stopped before any call for this item: interrupted";
    assert_eq!(done.lines[2], line);
    let last = "retention cleanup: stopped after 1 of 2 items; b was not touched;";
    assert!(done.lines[3].starts_with(last), "{done:?}");
    assert_eq!((done.report.exit_code, done.report.done), (1, 1));
}

/// The observer is told of a success after the call and before the next one.
fn a_ctrl_c_after_a_step_succeeded(scratch: &Scratch, interrupts: &Interrupts) {
    for (index, at) in [Call::Archive, Call::Verify, Call::Remove]
        .into_iter()
        .enumerate()
    {
        let mut observer = |event: &Event| {
            if event.item_id == "a" && event.step == Step::Call(at) && event.result == Verdict::Ok {
                ctrl_c();
            }
            Ok(())
        };
        let settings = Settings {
            observer: Some(&mut observer),
            ..Settings::default()
        };
        let done = scratch.run(NEVER, settings, interrupts, |_| ());
        assert_eq!(done.calls, ORDER[..=index]);
        let stop = done.report.stop.as_ref().unwrap();
        if at == Call::Remove {
            // The item is done, whatever comes then.
            assert_eq!(done.lines[1], "  1. a: archived 0 MiB, verified, removed");
            assert_eq!((stop.step, &stop.item_id[..]), (Step::Policy, "b"));
        } else {
            assert_eq!((stop.step, &stop.item_id[..]), (Step::Call(at), "a"));
        }
        assert_eq!((done.report.exit_code, done.report.interrupted), (1, true));
    }
}

/// The report is complete then; the Ctrl-C is left to whoever started the run.
fn a_ctrl_c_after_the_last_removal(scratch: &Scratch, interrupts: &Interrupts) {
    let done = scratch.run(NEVER, Settings::default(), interrupts, |line| {
        if line.starts_with("  2. b: archived") {
            ctrl_c();
        }
    });
    assert_eq!(done.calls, ORDER);
    assert!(done.lines[3].contains("done, 2 of 2 items"), "{done:?}");
    assert_eq!((done.report.exit_code, done.report.interrupted), (0, false));
    assert!(interrupts.check().is_err());
}

/// Whichever check sees the Ctrl-C, the calls before it are the only ones, and an item whose
/// removal had succeeded is reported as removed.
fn no_further_call_at_any_check(scratch: &Scratch, _: &Interrupts) {
    let mut complete = false;
    for check in 1..200 {
        let interrupts = Interrupts::at_checks(&[check]);
        let done = scratch.run(NEVER, Settings::default(), &interrupts, |_| ());
        complete = !done.report.interrupted;
        if complete {
            assert_eq!(done.calls, ORDER);
            break;
        }
        // A call that was stopped before its script started was still issued.
        let issued = done.report.calls.len();
        assert!(done.calls.len() <= issued, "{check}: {done:?}");
        assert!(done.calls.len() + 1 >= issued, "{check}: {done:?}");
        assert_eq!(done.calls, ORDER[..done.calls.len()], "{check}");
        let removed = done.lines.iter().filter(|line| line.ends_with(", removed"));
        assert_eq!(removed.count(), done.report.done, "{check}");
        let code = if issued == 0 { 2 } else { 1 };
        assert_eq!(done.report.exit_code, code, "{check}");
    }
    assert!(complete, "a run has fewer checks");
}

fn no_python_on_the_path(scratch: &Scratch, interrupts: &Interrupts) {
    std::env::set_var("PATH", scratch.0.join("t"));
    let done = scratch.run(NEVER, Settings::default(), interrupts, |_| ());
    let line = "  1. a: stopped at archive: the script could not be started (there is no \
                python3, python3.14, python3.13, python3.12 or python3.11 on the PATH)";
    assert_eq!(done.lines[1], line);
    assert!(done.lines[3].contains("; a was not archived and its folder is untouched"));
    assert_eq!((done.report.exit_code, done.calls.len()), (1, 0));
    assert!(!Path::new(&scratch.0.join("calls")).exists());
}
