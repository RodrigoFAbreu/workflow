//! Mirrors the parts of `tests/test_worker.py` and `tests/test_unsafe_process_group.py` that
//! `worker` covers so far, with real processes. The parity cases `c13-*` compare the rest.

mod namespace;
mod processes;

use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

use processes::{dead, is_zombie, sleeper, start, stat, wait_until, Proc, Scratch};
use workflow_controller::errors::ErrorKind;
use workflow_controller::pynum::Num;
use workflow_controller::runtime::signalable_group;
use workflow_controller::value::{dumps, Value};
use workflow_controller::worker::{self, LivenessAssessment, ProcessAnswer, ProcessContext, PROC};
use workflow_controller::worker_stream::WorkerStream;
use workflow_core::pyfmt::conv::PyInt;
use workflow_core::sys_access::{group_exists, group_of};

fn s(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn int(n: i64) -> PyInt {
    PyInt::from_i64(n)
}

fn answer(answer: &'static str, basis: &'static str, members: &[i32]) -> ProcessAnswer {
    ProcessAnswer {
        answer,
        basis,
        members: members.iter().map(|pid| int((*pid).into())).collect(),
    }
}

/// A `worker_process` of the group that `pid` leads.
fn record(pid: i32, start_ticks: Option<i64>, context: &ProcessContext) -> Value {
    let Value::Dict(context) = context.to_dict() else {
        unreachable!()
    };
    let mut items = vec![
        ("pid".to_owned(), Value::int(pid.into())),
        ("pgid".to_owned(), Value::int(pid.into())),
        (
            "start_ticks".to_owned(),
            start_ticks.map_or(Value::None, Value::int),
        ),
    ];
    items.extend(context);
    Value::Dict(items)
}

/// The assessment of a process recorded in this boot, against the `/proc` at `root`.
fn assess(root: &Path, pid: i32, start_ticks: Option<i64>) -> LivenessAssessment {
    let recorded = record(pid, start_ticks, &worker::read_process_context());
    let assessment = worker::assess_worker_liveness(root, &recorded).unwrap();
    let alone = worker::classify_worker_liveness(root, &recorded).unwrap();
    assert_eq!(alone, assessment.verdict);
    assessment
}

fn ticks_of(pid: i32) -> i64 {
    stat(pid).unwrap().2
}

/// `_FakeProc`: a `/proc` made of files.
struct FakeProc(Scratch);

impl FakeProc {
    fn new() -> Self {
        Self::naming(&std::process::id().to_string())
    }

    /// One that numbers another namespace.
    fn foreign() -> Self {
        Self::naming("1")
    }

    fn naming(own: &str) -> Self {
        let scratch = Scratch::new();
        std::os::unix::fs::symlink(own, scratch.path().join("self")).unwrap();
        FakeProc(scratch)
    }

    fn root(&self) -> &Path {
        self.0.path()
    }

    fn write(self, path: &str, text: &str) -> Self {
        let path = self.root().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        self
    }

    fn process(self, pid: i32, state: &str, group: i32, start_ticks: i64) -> Self {
        let line = line(pid, state, group, start_ticks);
        self.write(&format!("{pid}/stat"), &line)
    }

    fn thread(self, pid: i32, thread: i32, state: &str) -> Self {
        let line = line(thread, state, pid, 100);
        self.write(&format!("{pid}/task/{thread}/stat"), &line)
    }

    fn mode(&self, path: &str, mode: u32) {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(self.root().join(path), mode).unwrap();
    }

    fn test(&self, start_ticks: Option<i64>) -> ProcessAnswer {
        let ticks = start_ticks.map(int);
        let pid = int(LEADER.into());
        worker::process_test(self.root(), &pid, &pid, ticks.as_ref()).unwrap()
    }
}

fn line(pid: i32, state: &str, group: i32, start_ticks: i64) -> String {
    format!("{pid} (a) b) S 9 (c) {state} 1 {group} {group} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {start_ticks} 0\n")
}

/// Above the kernel's largest id, so that no real process or group has it.
const LEADER: i32 = 4_194_400;
const MEMBER: i32 = LEADER + 1;

fn runs_as_root() -> bool {
    let root = std::fs::metadata("/proc/self").is_ok_and(|own| {
        use std::os::unix::fs::MetadataExt;
        own.uid() == 0
    });
    if root {
        eprintln!("SKIP: root can read a file of mode 0");
    }
    root
}

// ---- SignalableGroupTest ----

#[test]
fn test_only_an_integer_above_one_that_is_not_our_own_group_is_signalable() {
    let own = i64::from(group_of(0).unwrap());
    let bad = [
        Value::None,
        Value::Bool(true),
        Value::Bool(false),
        Value::int(-1),
        Value::int(0),
        Value::int(1),
        s("4242"),
        Value::Float(4242.0),
        Value::int(own),
    ];
    for bad in bad {
        assert!(!signalable_group(&bad), "{bad:?}");
    }
    for good in [2, 4242, own + 100_000] {
        assert!(own == good || signalable_group(&Value::int(good)), "{good}");
    }
}

// ---- LivenessProcessTestRealTest ----

#[test]
fn test_recorded_pid_with_different_start_ticks_reads_inactive_although_killpg_succeeds() {
    let sleeper = sleeper();
    let (pid, proc) = (sleeper.pid(), Path::new(PROC));
    let ticks = ticks_of(pid);
    assert!(group_exists(pid).unwrap());
    let reused = assess(proc, pid, Some(ticks + 1));
    assert_eq!(reused.verdict, worker::INACTIVE);
    let expected = answer(worker::NOT_LIVE, "leader_pid_reused", &[]);
    assert_eq!(reused.process, Some(expected));
    let matched = assess(proc, pid, Some(ticks));
    assert_eq!(matched.verdict, worker::ACTIVE);
    assert_eq!(matched.process.unwrap().basis, "leader_running");
}

#[test]
fn test_a_group_whose_leader_is_gone_is_not_judged() {
    // The member outlives the shell that started it, and ends when this test drops the pipe.
    let script = "exec 3<&0; cat <&3 >/dev/null 2>&1 & echo $!";
    let mut command = Command::new("sh");
    command.args(["-c", script]).process_group(0);
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut leader = Proc(command.spawn().unwrap());
    let pipe = leader.stdin.take().unwrap();
    let mut said = String::new();
    BufReader::new(leader.stdout.take().unwrap())
        .read_line(&mut said)
        .unwrap();
    let member: i32 = said.trim().parse().unwrap();
    let (pid, ticks) = (leader.pid(), ticks_of(leader.pid()));
    leader.wait().unwrap();

    assert_eq!(stat(pid), None);
    let (state, group, _) = stat(member).unwrap();
    assert_eq!(group, pid);
    assert_ne!(state, "Z");
    let assessment = assess(Path::new(PROC), pid, Some(ticks));
    assert_eq!(assessment.verdict, worker::UNVERIFIABLE);
    let expected = answer(worker::POSSIBLY_LIVE, "leader_gone", &[member]);
    assert_eq!(assessment.process, Some(expected));
    drop(pipe);
}

#[test]
fn test_a_process_with_the_number_of_a_leader_without_a_start_time_is_not_judged() {
    let sleeper = sleeper();
    let assessment = assess(Path::new(PROC), sleeper.pid(), None);
    assert_eq!(assessment.verdict, worker::UNVERIFIABLE);
    let expected = answer(worker::POSSIBLY_LIVE, "leader_start_unknown", &[]);
    assert_eq!(assessment.process, Some(expected));
}

#[test]
fn test_null_start_ticks_falls_to_the_killpg_form_where_proc_is_unavailable() {
    let sleeper = sleeper();
    let fake = FakeProc::foreign();
    let live = assess(fake.root(), sleeper.pid(), None);
    assert_eq!(live.verdict, worker::UNVERIFIABLE);
    let expected = answer(worker::POSSIBLY_LIVE, "killpg_possibly_live", &[]);
    assert_eq!(live.process, Some(expected));
    let gone = assess(fake.root(), dead(), None);
    assert_eq!(gone.verdict, worker::INACTIVE);
    let expected = answer(worker::NOT_LIVE, "killpg_no_such_group", &[]);
    assert_eq!(gone.process, Some(expected));
}

#[test]
fn test_proc_whose_self_link_names_another_pid_makes_the_proc_form_unavailable() {
    let sleeper = sleeper();
    let pid = sleeper.pid();
    // Even an entry that says "running" is not looked at.
    let fake = FakeProc::foreign().process(pid, "S", pid, 100);
    let expected = answer(worker::POSSIBLY_LIVE, "killpg_possibly_live", &[]);
    assert_eq!(
        assess(fake.root(), pid, Some(100)).process,
        Some(expected.clone())
    );
    assert_eq!(assess(fake.root(), pid, Some(99)).process, Some(expected));
}

#[test]
fn test_reused_pid_with_patched_proc_reads_inactive() {
    let sleeper = sleeper(); // killpg alone would find this group
    let pid = sleeper.pid();
    let fake = FakeProc::new().process(pid, "S", pid, 5000);
    let reused = assess(fake.root(), pid, Some(4999));
    assert_eq!(reused.verdict, worker::INACTIVE);
    let expected = answer(worker::NOT_LIVE, "leader_pid_reused", &[]);
    assert_eq!(reused.process, Some(expected));
    let matched = assess(fake.root(), pid, Some(5000));
    assert_eq!(matched.verdict, worker::ACTIVE);
    let expected = answer(worker::LIVE, "leader_running", &[]);
    assert_eq!(matched.process, Some(expected));
}

#[test]
fn a_captured_process_is_recognised_until_it_ends() {
    let mut sleeper = sleeper();
    let (pid, proc) = (sleeper.pid(), Path::new(PROC));
    let captured = worker::capture_worker_process(proc, pid);
    assert_eq!((captured.pid, captured.pgid), (pid, Some(pid)));
    assert_eq!(captured.start_ticks, Some(int(ticks_of(pid))));
    assert_eq!(captured.context, worker::read_process_context());
    let recorded = captured.to_dict();
    let verdict = || worker::classify_worker_liveness(proc, &recorded).unwrap();
    let alive = || {
        let field = |name| recorded.get(name).unwrap();
        worker::identity_alive(proc, field("pid"), field("start_ticks"))
    };
    assert_eq!((verdict(), alive()), (worker::ACTIVE, Some(true)));
    sleeper.kill().unwrap();
    wait_until("a zombie", || is_zombie(pid));
    assert_eq!((verdict(), alive()), (worker::INACTIVE, Some(false)));
    sleeper.wait().unwrap();
    assert_eq!((verdict(), alive()), (worker::INACTIVE, Some(false)));
}

/// The numbers of a `/proc` of another namespace name other processes, so it says nothing of a recorded one.
#[test]
fn a_proc_of_another_namespace_judges_no_recorded_process() {
    let (pid, ticks) = (Value::int(4321), Value::int(100));
    let fake = FakeProc::foreign().process(4321, "S", 4321, 100);
    assert_eq!(worker::identity_alive(fake.root(), &pid, &ticks), None);
    assert_eq!(
        worker::identity_alive(fake.root(), &pid, &Value::int(99)),
        None
    );
    let own = FakeProc::new().process(4321, "S", 4321, 100);
    assert_eq!(worker::identity_alive(own.root(), &pid, &ticks), Some(true));
    assert_eq!(
        worker::identity_alive(own.root(), &pid, &Value::int(99)),
        Some(false)
    );
}

#[test]
fn the_context_of_this_machine() {
    let context = worker::read_process_context();
    let uname = Command::new("uname").arg("-n").output().unwrap();
    let uname = String::from_utf8(uname.stdout).unwrap();
    assert_eq!(context.hostname.as_deref(), Some(uname.trim_end()));
    assert_eq!(context.boot_id.unwrap().len(), 36);
}

/// `/proc` without `sys`, as a service with `ProcSubset=pid` has it. The test starts itself there.
#[test]
fn the_host_name_does_not_need_proc() {
    const INNER: &str = "WORKFLOW_CONTROLLER_TEST_HOST";
    if let Some(name) = std::env::var_os(INNER) {
        assert!(!Path::new("/proc/sys/kernel").exists());
        let context = worker::read_process_context();
        assert_eq!(context.hostname.as_deref(), name.to_str());
        assert_eq!(context.boot_id, None);
        return;
    }
    let mount = "mount -t tmpfs none /proc/sys";
    let made = namespace::unshare(&["--mount"], mount);
    let made = made.expect("no mount namespace can be made here; this test must not pass without");
    let name = worker::read_process_context().hostname.unwrap();
    let done = Command::new(made[0])
        .args(&made[1..])
        .args(["sh", "-c", &format!("{mount} && exec env \"$@\""), "sh"])
        .arg(format!("{INNER}={name}"))
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "the_host_name_does_not_need_proc"])
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&done.stdout);
    assert!(
        done.status.success() && shown.contains("1 passed"),
        "{shown}{}",
        String::from_utf8_lossy(&done.stderr)
    );
}

// ---- LivenessZombieTest ----

#[test]
fn test_unreaped_zombie_leader_is_inactive() {
    let zombie = start(&["true"], 0);
    let pid = zombie.pid();
    wait_until("a zombie", || is_zombie(pid));
    assert!(group_exists(pid).unwrap());
    let assessment = assess(Path::new(PROC), pid, Some(ticks_of(pid)));
    assert_eq!(assessment.verdict, worker::INACTIVE);
    assert_eq!(assessment.process.unwrap().basis, "no_running_member");
}

#[test]
fn test_group_whose_only_survivor_is_a_zombie_member_is_inactive() {
    let mut leader = sleeper();
    let pid = leader.pid();
    let ticks = ticks_of(pid);
    let member = start(&["true"], pid);
    wait_until("a zombie", || is_zombie(member.pid()));
    leader.kill().unwrap();
    leader.wait().unwrap();
    assert_eq!(stat(pid), None);
    assert_eq!(stat(member.pid()).unwrap().1, pid);
    assert!(group_exists(pid).unwrap());
    let assessment = assess(Path::new(PROC), pid, Some(ticks));
    assert_eq!(assessment.verdict, worker::INACTIVE);
    assert_eq!(assessment.process.unwrap().basis, "no_running_member");
}

#[test]
fn test_zombie_group_with_the_proc_form_unavailable_is_possibly_live_so_unverifiable() {
    let zombie = start(&["true"], 0);
    let pid = zombie.pid();
    wait_until("a zombie", || is_zombie(pid));
    let fake = FakeProc::foreign();
    let assessment = assess(fake.root(), pid, Some(ticks_of(pid)));
    assert_eq!(assessment.verdict, worker::UNVERIFIABLE);
    let expected = answer(worker::POSSIBLY_LIVE, "killpg_possibly_live", &[]);
    assert_eq!(assessment.process, Some(expected));
}

#[test]
fn test_leader_in_state_x_reads_not_running() {
    let expected = answer(worker::NOT_LIVE, "no_running_member", &[]);
    for state in ["X", "x"] {
        let fake = FakeProc::new().process(LEADER, state, LEADER, 100);
        assert_eq!(fake.test(Some(100)), expected);
        assert_eq!(
            fake.thread(LEADER, LEADER, state).test(Some(100)),
            expected,
            "{state}"
        );
    }
}

#[test]
fn test_zombie_leader_with_a_running_member_reads_live() {
    let fake = FakeProc::new()
        .process(LEADER, "Z", LEADER, 100)
        .thread(LEADER, LEADER, "Z")
        .process(MEMBER, "S", LEADER, 200)
        .process(LEADER + 2, "R", 4242, 300);
    let expected = answer(worker::LIVE, "member_scan", &[MEMBER]);
    assert_eq!(fake.test(Some(100)), expected);
}

#[test]
fn test_zombie_leader_with_only_zombie_members_reads_not_live() {
    let fake = FakeProc::new()
        .process(LEADER, "Z", LEADER, 100)
        .thread(LEADER, LEADER, "Z")
        .process(MEMBER, "Z", LEADER, 200)
        .thread(MEMBER, MEMBER, "Z");
    let expected = answer(worker::NOT_LIVE, "no_running_member", &[]);
    assert_eq!(fake.test(Some(100)), expected);
}

/// `fake` has no answer about a real group: killpg decides, for a live group and for none.
#[track_caller]
fn falls_to_killpg(name: &str, build: impl Fn(FakeProc, i32) -> FakeProc) {
    let sleeper = sleeper();
    for (pid, expected) in [
        (
            sleeper.pid(),
            answer(worker::POSSIBLY_LIVE, "killpg_possibly_live", &[]),
        ),
        (
            LEADER,
            answer(worker::NOT_LIVE, "killpg_no_such_group", &[]),
        ),
    ] {
        let fake = build(FakeProc::new(), pid);
        let pid = int(pid.into());
        let got = worker::process_test(fake.root(), &pid, &pid, Some(&int(100))).unwrap();
        fake.mode(".", 0o700);
        assert_eq!(got, expected, "{name}");
    }
}

#[test]
fn test_unreadable_proc_listing_falls_to_the_killpg_form() {
    if runs_as_root() {
        return;
    }
    falls_to_killpg("the listing", |fake, _| {
        fake.mode(".", 0o100); // its entries can be opened, but not listed
        fake
    });
}

#[test]
fn test_unparseable_stat_line_falls_to_the_killpg_form() {
    falls_to_killpg("no closing parenthesis", |fake, pid| {
        fake.write(
            &format!("{pid}/stat"),
            &format!("{pid} (claude S 1 {pid}\n"),
        )
    });
    falls_to_killpg("too few fields", |fake, pid| {
        fake.write(
            &format!("{pid}/stat"),
            &format!("{pid} (claude) S 1 {pid}\n"),
        )
    });
    falls_to_killpg("a member's group is no number", |fake, pid| {
        let line = line(MEMBER, "S", pid, 1).replace(&format!(" {pid} {pid} "), " pgrp pgrp ");
        fake.write(&format!("{MEMBER}/stat"), &line)
    });
}

#[test]
fn test_unparseable_stat_or_unreadable_listing_is_unverifiable_in_the_verdict() {
    let sleeper = sleeper();
    let fake = FakeProc::new().write(&format!("{}/stat", sleeper.pid()), "garbage\n");
    let assessment = assess(fake.root(), sleeper.pid(), None);
    assert_eq!(assessment.verdict, worker::UNVERIFIABLE);
    assert_eq!(assessment.process.unwrap().basis, "killpg_possibly_live");
}

#[test]
fn test_zombie_process_state_with_a_running_thread_reads_live() {
    let fake = FakeProc::new()
        .process(LEADER, "Z", LEADER, 100)
        .thread(LEADER, LEADER, "Z")
        .thread(LEADER, LEADER + 7, "S");
    let expected = answer(worker::LIVE, "leader_running", &[]);
    assert_eq!(fake.test(Some(100)), expected);
    let expected = answer(worker::LIVE, "member_scan", &[LEADER]);
    assert_eq!(fake.test(None), expected);
}

#[test]
fn test_zombie_process_state_with_a_running_thread_is_active_in_the_verdict() {
    let fake = FakeProc::new()
        .process(LEADER, "Z", LEADER, 100)
        .thread(LEADER, LEADER, "Z")
        .thread(LEADER, MEMBER, "R");
    let assessment = assess(fake.root(), LEADER, Some(100));
    assert_eq!(assessment.verdict, worker::ACTIVE);
    assert_eq!(assessment.process.unwrap().basis, "leader_running");
}

#[test]
fn test_unreadable_stat_fails_closed_to_the_killpg_form() {
    if runs_as_root() {
        return;
    }
    falls_to_killpg("a thread of the zombie leader", |fake, pid| {
        let fake = fake.process(pid, "Z", pid, 100).thread(pid, pid + 1, "S");
        fake.mode(&format!("{pid}/task/{}/stat", pid + 1), 0);
        fake
    });
    falls_to_killpg("a candidate member", |fake, pid| {
        let fake = fake.process(MEMBER, "S", pid, 200);
        fake.mode(&format!("{MEMBER}/stat"), 0);
        fake
    });
    falls_to_killpg("the leader itself", |fake, pid| {
        let fake = fake.process(pid, "S", pid, 100);
        fake.mode(&format!("{pid}/stat"), 0);
        fake
    });
    // The directory must be opened again for its removal.
    let fake = FakeProc::new()
        .process(LEADER, "Z", LEADER, 100)
        .thread(LEADER, LEADER, "Z");
    fake.mode(&format!("{LEADER}/task"), 0);
    let got = fake.test(Some(100));
    fake.mode(&format!("{LEADER}/task"), 0o700);
    assert_eq!(got.basis, "killpg_no_such_group", "the task directory");
}

#[test]
fn test_a_vanished_entry_is_skipped_not_failed() {
    let fake = FakeProc::new().process(LEADER, "Z", LEADER, 100);
    let expected = answer(worker::NOT_LIVE, "no_running_member", &[]);
    assert_eq!(fake.test(Some(100)), expected);
}

// ---- LivenessBootKeyedVerdictTest ----

const INIT_NS: &str = "pid:[4026531836]";
const OTHER_NS: &str = "pid:[4026532862]";

/// `(boot, namespace, host, machine)`.
type Names = (
    Option<&'static str>,
    Option<&'static str>,
    &'static str,
    Option<&'static str>,
);

const HERE: Names = (Some("boot-a"), Some(INIT_NS), "host-a", Some("m-a"));
const NEXT_BOOT: Names = (Some("boot-b"), Some(INIT_NS), "host-a", Some("m-a"));

fn context((boot, namespace, host, machine): Names) -> ProcessContext {
    let own = |name: Option<&str>| name.map(str::to_owned);
    ProcessContext {
        boot_id: own(boot),
        pid_namespace: own(namespace),
        hostname: Some(host.to_owned()),
        machine_id: own(machine),
    }
}

/// A live group and one that is over.
struct Groups {
    live: Proc,
    dead: i32,
}

impl Groups {
    fn new() -> Self {
        Groups {
            live: sleeper(),
            dead: dead(),
        }
    }

    fn assess(&self, pid: i32, recorded: Names, current: Names) -> LivenessAssessment {
        let ticks = stat(pid).map(|(.., ticks)| ticks);
        let recorded = record(pid, ticks, &context(recorded));
        worker::assess_in_context(Path::new(PROC), &recorded, context(current)).unwrap()
    }

    fn live(&self, recorded: Names, current: Names) -> LivenessAssessment {
        self.assess(self.live.pid(), recorded, current)
    }

    fn dead(&self, recorded: Names, current: Names) -> LivenessAssessment {
        self.assess(self.dead, recorded, current)
    }

    /// The same without a look at the processes, for the live and the dead group.
    #[track_caller]
    fn untested(&self, recorded: Names, current: Names, verdict: &str, row: &str) {
        for got in [self.live(recorded, current), self.dead(recorded, current)] {
            assert_eq!((got.verdict, got.row), (verdict, row));
            assert_eq!(got.process, None);
        }
    }
}

#[test]
fn test_another_boot_of_the_same_host_is_inactive() {
    let row = "other_boot_same_host";
    Groups::new().untested(HERE, NEXT_BOOT, worker::INACTIVE, row);
}

#[test]
fn test_unreadable_boot_id_runs_the_process_test() {
    let groups = Groups::new();
    let unread = (None, HERE.1, HERE.2, HERE.3);
    for (recorded, current) in [(unread, NEXT_BOOT), (HERE, unread), (unread, unread)] {
        let dead = groups.dead(recorded, current);
        assert_eq!(
            (dead.verdict, dead.row),
            (worker::INACTIVE, "no_boot_identity")
        );
        assert_eq!(dead.process.unwrap().answer, worker::NOT_LIVE);
        let live = groups.live(recorded, current);
        assert_eq!(
            (live.verdict, live.row),
            (worker::UNVERIFIABLE, "no_boot_identity")
        );
        assert_eq!(live.process.unwrap().answer, worker::LIVE);
    }
}

#[test]
fn test_another_host_is_unverifiable() {
    let other = (Some("boot-b"), HERE.1, "host-b", Some("m-b"));
    Groups::new().untested(HERE, other, worker::UNVERIFIABLE, "other_host");
}

#[test]
fn test_another_boot_with_equal_hostname_but_unestablished_machine_id_is_unverifiable() {
    let groups = Groups::new();
    let machine = |names: Names, machine| (names.0, names.1, names.2, machine);
    for (recorded, current) in [
        (HERE, machine(NEXT_BOOT, Some("m-b"))),
        (machine(HERE, None), NEXT_BOOT),
        (HERE, machine(NEXT_BOOT, None)),
        (machine(HERE, None), machine(NEXT_BOOT, None)),
    ] {
        groups.untested(recorded, current, worker::UNVERIFIABLE, "other_host");
    }
}

#[test]
fn test_no_boot_identity_on_an_unestablished_host_is_unverifiable_without_the_process_test() {
    let groups = Groups::new();
    let ns = Some(INIT_NS);
    for (recorded, current) in [
        (
            (None, ns, "host-a", Some("m-a")),
            (Some("boot-b"), ns, "host-a", Some("m-b")),
        ),
        (
            (None, ns, "host-a", Some("m-a")),
            (None, ns, "host-b", Some("m-a")),
        ),
        (
            (Some("boot-a"), ns, "host-a", None),
            (None, ns, "host-a", None),
        ),
    ] {
        groups.untested(recorded, current, worker::UNVERIFIABLE, "no_boot_identity");
    }
}

#[test]
fn test_same_boot_with_a_different_hostname_lets_the_process_test_decide() {
    let groups = Groups::new();
    for machine in [Some("m-a"), Some("m-b"), None] {
        let current = (HERE.0, HERE.1, "host-b", machine);
        let live = groups.live(HERE, current);
        assert_eq!((live.verdict, live.row), (worker::ACTIVE, "same_boot"));
        let expected = answer(worker::LIVE, "leader_running", &[]);
        assert_eq!(live.process, Some(expected));
        let dead = groups.dead(HERE, current);
        assert_eq!((dead.verdict, dead.row), (worker::INACTIVE, "same_boot"));
    }
}

#[test]
fn test_same_boot_with_a_different_or_unreadable_pid_namespace_is_unverifiable() {
    let groups = Groups::new();
    let named = |namespace| (HERE.0, namespace, HERE.2, HERE.3);
    for (recorded, current) in [
        (Some(OTHER_NS), Some(INIT_NS)),
        (None, Some(INIT_NS)),
        (Some(INIT_NS), None),
        (None, None),
    ] {
        let (recorded, current) = (named(recorded), named(current));
        groups.untested(recorded, current, worker::UNVERIFIABLE, "same_boot");
    }
}

#[test]
fn test_no_boot_identity_with_a_one_sided_or_different_pid_namespace_is_unverifiable() {
    let groups = Groups::new();
    let named = |boot, namespace| (boot, namespace, HERE.2, HERE.3);
    for (recorded, current) in [
        (None, Some(INIT_NS)),
        (Some(INIT_NS), None),
        (Some(OTHER_NS), Some(INIT_NS)),
    ] {
        let (recorded, current) = (named(None, recorded), named(Some("boot-b"), current));
        groups.untested(recorded, current, worker::UNVERIFIABLE, "no_boot_identity");
    }
    let both_unread = groups.dead(named(None, None), named(None, None));
    assert_eq!(both_unread.verdict, worker::INACTIVE);
    assert_eq!(both_unread.process.unwrap().answer, worker::NOT_LIVE);
}

#[test]
fn test_malformed_worker_process_is_unverifiable() {
    let sleeper = sleeper();
    let base = record(sleeper.pid(), None, &context(HERE));
    let with = |name: &str, value: Value| {
        let Value::Dict(mut items) = base.clone() else {
            unreachable!()
        };
        items.iter_mut().find(|(key, _)| key == name).unwrap().1 = value;
        Value::Dict(items)
    };
    for recorded in [
        with("pid", Value::None),
        Value::Dict(Vec::new()),
        with("pid", Value::Bool(true)),
        with("start_ticks", s("100")),
        with("start_ticks", Value::Bool(true)),
    ] {
        let got = worker::assess_in_context(Path::new(PROC), &recorded, context(HERE)).unwrap();
        assert_eq!((got.verdict, got.row), (worker::UNVERIFIABLE, "malformed"));
        assert_eq!(got.process, None);
    }
}

#[test]
fn test_assessment_to_dict_carries_the_verdict_and_both_contexts() {
    let groups = Groups::new();
    let elsewhere = (HERE.0, HERE.1, "host-b", HERE.3);
    let dict = groups.live(HERE, elsewhere).to_dict();
    let pid = groups.live.pid();
    let field = |name| dict.get(name).unwrap();
    assert_eq!(field("verdict"), &s(worker::ACTIVE));
    assert_eq!(field("row"), &s("same_boot"));
    let recorded = record(pid, Some(ticks_of(pid)), &context(HERE));
    assert_eq!(field("recorded"), &recorded);
    assert_eq!(field("current"), &context(elsewhere).to_dict());
    assert_eq!(field("process_answer"), &s(worker::LIVE));
    assert_eq!(field("process_basis"), &s("leader_running"));
    assert_eq!(field("members"), &Value::List(Vec::new()));
    assert!(matches!(field("reason"), Value::Str(_)));
    dumps(&dict).unwrap();

    let other = (Some("boot-b"), HERE.1, "host-b", Some("m-b"));
    let dict = groups.live(HERE, other).to_dict();
    let field = |name| dict.get(name).unwrap();
    assert_eq!(field("verdict"), &s(worker::UNVERIFIABLE));
    assert_eq!(field("process_answer"), &Value::None);
    assert_eq!(field("process_basis"), &Value::None);
    assert_eq!(field("members"), &Value::List(Vec::new()));
    assert_eq!(field("current").get("hostname"), Some(&s("host-b")));
}

// ---- UserOnlySpellingTest and UserOnlyCommandTest: the check itself ----

#[test]
fn test_every_name_is_refused() {
    for name in worker::USER_ONLY_COMMANDS {
        for task in [
            format!("please run /{name} plan now"),
            format!("`/{name}`."),
        ] {
            let refused = worker::assert_not_user_only(&task).unwrap_err();
            assert_eq!(refused.kind, ErrorKind::UserOnlyCommandError);
            let expected = [("task", s(&task)), ("matched_token", s(name))];
            let expected = expected.map(|(key, value)| (key.to_owned(), value));
            assert_eq!(refused.evidence, expected);
        }
        for task in [
            format!("please pre-{name}-notes for later"),
            format!("./{name}"),
        ] {
            assert!(worker::assert_not_user_only(&task).is_ok(), "{task}");
        }
    }
}

#[test]
fn test_tokens_drop_empty_pieces_and_keep_path_dots() {
    let tokens = worker::task_tokens("... -- = ./a ../b name.");
    assert_eq!(tokens, ["./a", "../b", "name"]);
}

// ---- QuiescenceConfirmationTest ----

fn stream_through(fixture: &str, line: usize) -> WorkerStream {
    let path = format!(
        "{}/tests/fixtures/worker_stream/{fixture}.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(path).unwrap();
    let lines: String = text.split_inclusive('\n').take(line + 1).collect();
    let mut stream = WorkerStream::new();
    stream.feed(lines.as_bytes()).unwrap();
    stream
}

#[test]
fn test_the_measured_gaps_get_the_notification_window() {
    // The last line before the queued turn, and the measured arrival of both lines.
    for (fixture, before, arrivals) in [
        ("p3_streaming_background_bash", 15, [18.082, 18.134]),
        ("p11_subagent_handback", 17, [5.446, 5.45]),
        ("p8_monitor_timeout", 20, [21.203, 21.231]),
    ] {
        let gap = stream_through(fixture, before);
        assert!(gap.quiescent(), "{fixture}");
        let window = worker::quiescence_confirm_seconds(&gap);
        assert_eq!(window, worker::NOTIFICATION_CONFIRM_SECONDS, "{fixture}");
        assert!(arrivals[1] - arrivals[0] < worker::QUIESCENCE_CONFIRM_SECONDS);
        assert!(
            !stream_through(fixture, before + 1).quiescent(),
            "{fixture}"
        );
    }
}

#[test]
fn test_a_quiescent_turn_with_no_task_just_ended_gets_the_short_window() {
    let stream = stream_through("p3_streaming_background_bash", 21);
    assert!(stream.quiescent());
    let window = worker::quiescence_confirm_seconds(&stream);
    assert_eq!(window, worker::QUIESCENCE_CONFIRM_SECONDS);
    let [short, long] = [
        worker::QUIESCENCE_CONFIRM_SECONDS,
        worker::NOTIFICATION_CONFIRM_SECONDS,
    ];
    assert!(Num::from(short).compare(&Num::from(long)).unwrap().is_le());
}
