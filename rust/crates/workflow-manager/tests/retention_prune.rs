//! Tests of `retention_prune::run_phase` with real processes and signals: a call that takes too
//! long, and a Ctrl-C at each point of the phase.
//!
//! The program has a `main` of its own for the reasons given in `retention.rs`.

#![deny(unsafe_code)]

use std::cell::RefCell;
use std::ffi::OsStr;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use workflow_core::clock::FixedClock;
use workflow_core::sys_access::{default_action, Signal};
use workflow_manager::retention_policy::{digest_of, unattended_sentence};
use workflow_manager::retention_prune::{
    run_phase, Event, Limits, Outcome, Progress, PruneResult, Settings, Step,
};
use workflow_manager::retention_run::{ObserverError, Verdict};
use workflow_manager::retention_unattended::{open_audit, write_once, Environment, Sources};
use workflow_platform::process::{start_launcher_if_asked, Interrupts};
use workflow_pyvalue::value::loads;

type Test = fn(&Scratch, &Interrupts);

const TESTS: &[(&str, Test)] = &[
    ("a_prune_that_takes_too_long", a_prune_that_takes_too_long),
    (
        "the_script_has_ended_when_the_phase_is_over",
        the_script_has_ended_when_the_phase_is_over,
    ),
    ("a_ctrl_c_during_each_call", a_ctrl_c_during_each_call),
    ("a_ctrl_c_before_the_phase", a_ctrl_c_before_the_phase),
    (
        "a_ctrl_c_with_the_started_line",
        a_ctrl_c_with_the_started_line,
    ),
    ("a_ctrl_c_between_two_applies", a_ctrl_c_between_two_applies),
    (
        "a_ctrl_c_after_the_last_apply",
        a_ctrl_c_after_the_last_apply,
    ),
    ("no_further_call_at_any_check", no_further_call_at_any_check),
    (
        "no_program_gets_the_audit_file",
        no_program_gets_the_audit_file,
    ),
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

const POLICY: &str = r#"{"schema_version":1,"mode":"cleanup","thresholds":{"finished_items":1},
    "unattended":{"cleanup":true,"prune":true,"keep_recent":3,"ttl_days":30,"prune_max_per_run":5}}"#;

/// What a script does at one of its calls: start a child that ignores SIGTERM, and wait for it.
const FAMILY: &str = "(trap '' TERM; exec sleep 60) & echo $! $$ >> \"$folder/pids\"";

/// The script: it says in `calls` what it was asked, does its part at one call, and succeeds.
const SCRIPT: &str = r#"
for root; do :; done
folder=${root%/t}
call=$1
[ "$1 $4" = "prune --json" ] && call=dry-run
[ "$1 $3" = "prune --apply" ] && call="apply $2"
echo "$call" >> "$folder/calls"
if [ "$call" = "@call@" ]; then
@does@
fi
printf '%s' '{"schema_version":1,"complete":true,"read_errors":[],"ttl_days":30,'
archive() {
    printf '%s' "{\"work_item_id\":\"$1\",\"name\":\"$1.tar.zst\",\"bytes\":1,\"item\":\"finished\","
    printf '%s' "\"modified\":\"2026-01-0$2T00:00:00Z\",\"age_days\":90,\"prunable\":true}"
}
if [ "$call" != report ]; then
    mode=dry-run; removed=
    [ "$call" = dry-run ] || { mode=apply; removed="\"$2\""; }
    printf '%s' "\"kind\":\"retention-prune\",\"mode\":\"$mode\",\"result\":{\"removed\":[$removed]},"
    echo "\"archives\":[$(archive a 1),$(archive b 2)]}"
    exit
fi
finished() {
    printf '%s' "{\"work_item_id\":\"$1\",\"archive\":{\"present\":true,\"readable\":true},"
    printf '%s' '"review_folder":{"present":false,"tracked_files":0,"bytes":0},'
    printf '%s' '"last_transition":"2026-01-01T00:00:00Z"}'
}
printf '%s' '"kind":"retention-report","repository":"o/r","archive_dir":"/a","keep_recent":3,'
printf '%s' '"kept_recent":[],"not_finished":[],"removing":[],"generated_at":"2026-06-30T12:00:00Z",'
printf '%s' '"totals":{"finished":2,"finished_folder_bytes":0,"archives":2,"prunable":2},'
echo "\"finished\":[$(finished a),$(finished b)],\"archives\":[$(archive a 1),$(archive b 2)]}"
"#;

/// What one phase printed and gave.
#[derive(Debug)]
struct Done {
    lines: Vec<String>,
    /// Of each audit line the step, the result and the archive.
    audit: Vec<(Step, Verdict, Option<String>)>,
    result: PruneResult,
    /// The calls that a script saw.
    calls: Vec<String>,
}

/// A point at which the phase tells something: a printed line or an audit line.
enum Told<'a> {
    Line(&'a str),
    Audit(Verdict, Option<&'a str>),
}

impl Scratch {
    /// A target with an adopted policy, and a stand-in `python3` that runs scripts with `sh`.
    fn new(name: &str) -> Scratch {
        let id = std::process::id();
        let base = std::env::temp_dir().join(format!("wm-retention-prune-{id}-{name}"));
        let scratch = Scratch(base);
        let folder = scratch.0.join("t/.workflow-manager");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir(scratch.0.join("release")).unwrap();
        let installed = scratch.0.join("t/scripts/workflow_retention.py");
        fs::create_dir(installed.parent().unwrap()).unwrap();
        fs::write(installed, "").unwrap();
        let digest = digest();
        fs::write(folder.join("retention-policy.json"), POLICY).unwrap();
        let sentence = unattended_sentence(&digest);
        let record = format!(
            r#"{{"schema_version":1,"sha256":"{digest}","adopted_at":"2000-01-01T00:00:00Z",
            "confirmation":"{sentence}","policy":{POLICY}}}"#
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

    /// Run the phase with a script that does `what` at the call `at`.
    fn run(
        &self,
        (at, what): (&str, &str),
        timeout: Option<Duration>,
        interrupts: &Interrupts,
        told: impl FnMut(Told),
    ) -> Done {
        let script = self.0.join("release/script");
        let text = SCRIPT.replace("@call@", at).replace("@does@", what);
        fs::write(&script, text).unwrap();
        let _ = fs::remove_file(self.0.join("calls"));
        let told = RefCell::new(told);
        let (mut lines, mut audit) = (Vec::new(), Vec::new());
        let mut emit = |line: &str| {
            lines.push(line.to_owned());
            told.borrow_mut()(Told::Line(line));
            Ok(())
        };
        let mut observer = |event: &Event| -> Result<(), ObserverError> {
            audit.push((event.step, event.result, event.item_id.map(str::to_owned)));
            told.borrow_mut()(Told::Audit(event.result, event.item_id));
            Ok(())
        };
        let mut settings = Settings {
            observer: Some(&mut observer),
            audit_where: "AUDIT",
            ..Settings::default()
        };
        if let Some(timeout) = timeout {
            settings.timeout = timeout;
        }
        let limits = Limits {
            ttl_days: 30,
            cap: 5,
        };
        let (target, digest) = (self.0.join("t"), digest());
        let result = run_phase(
            &target, limits, &digest, &script, settings, &mut emit, interrupts,
        );
        let calls = fs::read_to_string(self.0.join("calls")).unwrap_or_default();
        Done {
            result: result.unwrap(),
            lines,
            audit,
            calls: calls.lines().map(str::to_owned).collect(),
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

fn digest() -> String {
    digest_of(&loads(POLICY).unwrap()).unwrap()
}

impl Done {
    fn count(&self, state: Progress) -> usize {
        let results = self.result.results.iter();
        results.filter(|archive| archive.result == state).count()
    }

    /// The phase stopped at this step, for this archive, with this last audit line.
    fn assert_stopped(&self, step: Step, item: Option<&str>, last: Verdict) {
        assert_eq!(self.result.outcome, Outcome::Stopped, "{self:?}");
        let stop = self.result.stop.as_ref().unwrap();
        assert_eq!((stop.step, stop.item_id.as_deref()), (step, item));
        let (told, result, of) = self.audit.last().unwrap();
        assert_eq!((*told, *result, of.as_deref()), (step, last, item));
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
const ORDER: [&str; 4] = ["report", "dry-run", "apply a", "apply b"];

/// The archive that a call is for.
fn archive_of(call: &str) -> Option<&str> {
    call.strip_prefix("apply ")
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// The report has a limit of its own, which the tests of `retention` are about.
fn a_prune_that_takes_too_long(scratch: &Scratch, interrupts: &Interrupts) {
    for (index, at) in ORDER.iter().enumerate().skip(1) {
        // On a slow machine the script may not have come far enough within the first limit.
        let done = [1, 4, 16].into_iter().find_map(|seconds| {
            let what = format!("{FAMILY}; wait");
            let limit = Some(Duration::from_secs(seconds));
            let done = scratch.run((at, &what), limit, interrupts, |_| ());
            let pids = scratch.pids();
            assert_all_end(&pids);
            (pids.len() == 2).then_some((done, seconds))
        });
        let (done, seconds) = done.expect("the script never started its child");
        assert_eq!(done.calls, ORDER[..=index]);
        let last = match archive_of(at) {
            Some(_) => Verdict::Failed,
            None => Verdict::Refused,
        };
        done.assert_stopped(Step::Prune, archive_of(at), last);
        let error = &done.result.stop.as_ref().unwrap().error;
        let text = format!("did not finish within {seconds} seconds");
        assert!(error.contains(&text), "{error}");
        assert_eq!(done.result.apply_attempted, index > 1);
        assert_eq!(done.count(Progress::Done), index.saturating_sub(2));
    }
}

/// Its file may go then.
fn the_script_has_ended_when_the_phase_is_over(scratch: &Scratch, interrupts: &Interrupts) {
    let ended = scratch.0.join("ended");
    let what = "trap 'sleep 0.5; [ -f \"$0\" ] && echo $$ > \"$folder/ended\"; exit' TERM\n\
                while :; do sleep 0.1; done";
    for at in &ORDER[1..] {
        let seconds = Some(Duration::from_secs(2));
        let done = scratch.run((at, what), seconds, interrupts, |_| ());
        let pid = fs::read_to_string(&ended).expect("the script had no time to end");
        assert!(!runs(pid.trim().parse().unwrap()), "{done:?}");
        fs::remove_file(&ended).unwrap();
    }
}

fn a_ctrl_c_during_each_call(scratch: &Scratch, interrupts: &Interrupts) {
    for (index, at) in ORDER.iter().enumerate() {
        // The script's parent is this program.
        let what = format!("{FAMILY}; kill -INT $PPID; wait");
        let done = scratch.run((at, &what), None, interrupts, |_| ());
        let pids = scratch.pids();
        assert_eq!(pids.len(), 2);
        assert_all_end(&pids);
        assert_eq!(done.calls, ORDER[..=index]);
        done.assert_stopped(Step::Prune, archive_of(at), Verdict::Interrupted);
        assert_eq!(done.result.apply_attempted, index > 1);
        assert_eq!(done.count(Progress::Done), index.saturating_sub(2));
        assert!(interrupts.check().is_ok(), "the Ctrl-C was not taken");
    }
}

fn a_ctrl_c_before_the_phase(scratch: &Scratch, interrupts: &Interrupts) {
    ctrl_c();
    let done = scratch.run(NEVER, None, interrupts, |_| ());
    done.assert_stopped(Step::Policy, None, Verdict::Interrupted);
    assert!(done.calls.is_empty() && !done.result.apply_attempted);
    assert!(interrupts.check().is_ok(), "the Ctrl-C was not taken");
}

fn a_ctrl_c_with_the_started_line(scratch: &Scratch, interrupts: &Interrupts) {
    let done = scratch.run(NEVER, None, interrupts, |told| {
        if matches!(told, Told::Audit(Verdict::Started, _)) {
            ctrl_c();
        }
    });
    done.assert_stopped(Step::Policy, None, Verdict::Interrupted);
    assert_eq!(done.calls, ORDER[..1]);
    assert_eq!(done.count(Progress::NotAttempted), 2);
}

/// The first archive is gone and is told as gone, on both of its lines.
fn a_ctrl_c_between_two_applies(scratch: &Scratch, interrupts: &Interrupts) {
    let with_audit = |told: Told| matches!(told, Told::Audit(Verdict::Ok, Some("a"))).then(ctrl_c);
    let with_line = |told: Told| matches!(told, Told::Line("  a: pruned")).then(ctrl_c);
    let points: [fn(Told) -> Option<()>; 2] = [with_audit, with_line];
    for point in points {
        let done = scratch.run(NEVER, None, interrupts, |told| {
            point(told);
        });
        done.assert_stopped(Step::Policy, Some("b"), Verdict::Interrupted);
        assert_eq!(done.calls, ORDER[..3]);
        let own = (Step::Prune, Verdict::Ok, Some("a".to_owned()));
        assert!(done.audit.contains(&own), "{done:?}");
        assert!(done.lines.contains(&"  a: pruned".to_owned()), "{done:?}");
        assert_eq!(done.result.results[0].result, Progress::Done);
        assert_eq!(done.count(Progress::Done), 1);
    }
}

/// The phase is complete then; the Ctrl-C is left to whoever started it.
fn a_ctrl_c_after_the_last_apply(scratch: &Scratch, interrupts: &Interrupts) {
    let done = scratch.run(NEVER, None, interrupts, |told| {
        if matches!(told, Told::Audit(Verdict::Ok, Some("b"))) {
            ctrl_c();
        }
    });
    assert_eq!(
        (done.result.outcome, done.result.done()),
        (Outcome::Done, 2)
    );
    assert_eq!(done.calls, ORDER);
    assert!(interrupts.check().is_err());
}

/// Whichever check sees the Ctrl-C, the calls before it are the only ones, and an archive whose
/// deletion had succeeded is reported as deleted.
fn no_further_call_at_any_check(scratch: &Scratch, _: &Interrupts) {
    let mut complete = false;
    for check in 1..200 {
        let interrupts = Interrupts::at_checks(&[check]);
        let done = scratch.run(NEVER, None, &interrupts, |_| ());
        complete = done.result.outcome == Outcome::Done;
        assert_eq!(done.calls, ORDER[..done.calls.len()], "{check}");
        if complete {
            assert_eq!(done.calls, ORDER);
            break;
        }
        let (_, last, _) = done.audit.last().unwrap();
        assert_eq!(*last, Verdict::Interrupted, "{check}");
        let ok = done.audit.iter().filter(|line| line.1 == Verdict::Ok);
        let told = done.lines.iter().filter(|line| line.ends_with(": pruned"));
        let gone = done.count(Progress::Done);
        assert_eq!((ok.count(), told.count()), (gone, gone), "{check}");
        // An archive whose apply was stopped is told as such, never as untouched.
        let applies = done.calls.iter().filter(|call| call.starts_with("apply"));
        let untouched = done.count(Progress::NotAttempted);
        assert!(applies.count() + untouched <= 2, "{check}: {done:?}");
    }
    assert!(complete, "a phase has fewer checks");
}

fn no_program_gets_the_audit_file(scratch: &Scratch, interrupts: &Interrupts) {
    let environment = Environment {
        xdg_state_home: Some(scratch.0.join("state").into()),
        home: Some(scratch.0.join("home").into()),
    };
    let sources = Sources {
        clock: &FixedClock(0),
        run_id: "0",
        write: &write_once,
    };
    let audit = open_audit(&scratch.0.join("t"), &environment, sources).unwrap();
    let own = fs::read_dir("/proc/self/fd").unwrap();
    let held = own.filter_map(|entry| fs::read_link(entry.unwrap().path()).ok());
    assert_eq!(held.filter(|path| path == audit.path()).count(), 1);
    let what = "ls -l /proc/$$/fd > \"$folder/descriptors\"";
    for at in ORDER {
        scratch.run((at, what), None, interrupts, |_| ());
        let held = fs::read_to_string(scratch.0.join("descriptors")).unwrap();
        assert!(
            held.contains(" -> ") && !held.contains("retention-audit"),
            "{held}"
        );
        fs::remove_file(scratch.0.join("descriptors")).unwrap();
    }
}
