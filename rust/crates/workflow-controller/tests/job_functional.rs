//! A Ctrl-C at each point where the job of the functional tester looks for one: the record on disk hides
//! nothing that was done, a result is handed over once, and neither the sandbox nor the tester's copy of
//! the credentials stays.
//!
//! The end of a run looks through `/proc` for a tag, so each test runs in a PID namespace of its own
//! (`tests/namespace`). No test starts a real tester.

#[macro_use]
mod namespace;
mod command_scene;
mod own_home;

use command_scene::{CommandScene, STATE};
use own_home::OwnHome;
use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use workflow_controller::claude_build::{file_digest, record_verified};
use workflow_controller::codex_sandbox::StandIns;
use workflow_controller::decision::{Decision, Phase};
use workflow_controller::functional_review::{Interpreter, ReviewError};
use workflow_controller::gitrepo::Environment;
use workflow_controller::identity::ControllerIdentity;
use workflow_controller::job::{
    run_functional_job, FunctionalStep, PreState, RunRecord, RunStart, Tested, Tester, TesterHost,
    TesterProgram, Writer, STATUS_FAILED, STATUS_FINISHED, STATUS_INCOMPLETE, STATUS_LAUNCHED,
    STATUS_PLANNED,
};
use workflow_controller::managed_repo::{ManagedRepository, ManagerRun, TargetProtocol};
use workflow_controller::protocol;
use workflow_controller::protocol_decision::{from_answer, Item, Repo};
use workflow_controller::route_select::Admission;
use workflow_controller::routing::RoutingOptions;
use workflow_controller::target_state::WorkItemView;
use workflow_controller::value::{loads, Value};
use workflow_core::clock::FixedClock;
use workflow_platform::process::{start_launcher_if_asked, Interrupts};

use namespace::Dir;
use serde_json::json;

/// One of the tests that share the checks of a job: each has a time limit.
macro_rules! part {
    ($part:literal) => {
        (concat!("a_ctrl_c_hides_nothing_", $part), || {
            stopped_at_each_change($part)
        })
    };
}

/// How many such parts there are.
const PARTS: u32 = 8;
/// How many checks each part has. The last part goes past the end.
const CHECKS: u32 = 25;

const TESTS: &[(&str, fn())] = &[
    part!(1),
    part!(2),
    part!(3),
    part!(4),
    part!(5),
    part!(6),
    part!(7),
    part!(8),
    (
        "a_command_of_the_checklist_gets_the_whole_path",
        a_command_of_the_checklist_gets_the_whole_path,
    ),
    (
        "findings_that_cannot_be_written_hand_over_no_result",
        findings_that_cannot_be_written_hand_over_no_result,
    ),
    (
        "a_refused_defect_puts_the_earlier_findings_back",
        a_refused_defect_puts_the_earlier_findings_back,
    ),
    (
        "a_tester_that_ends_with_an_error_gives_no_results",
        a_tester_that_ends_with_an_error_gives_no_results,
    ),
    (
        "the_record_names_a_release_that_changed_before_the_start",
        the_record_names_a_release_that_changed_before_the_start,
    ),
];

fn main() -> ExitCode {
    start_launcher_if_asked();
    if std::env::current_exe().is_ok_and(|exe| exe.ends_with("scene/bin/claude")) {
        return tester();
    }
    namespace::main(TESTS)
}

const TOKEN: &str = "0123456789abcdef";
const STAMP: &str = "2026-01-02T03:04:05Z";
/// The scene of the parity cases: a flow that only the sandbox kept from passing, which runs again on the
/// host, and a flow with a defect, whose findings are written. Its second argument is the folder.
const BUILD: &str = r#"
import json, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import job_functional_wrappers as jobs
tester = "results 'entry flow-1 failed environment; entry flow-2 failed defect'\n" + jobs.SAID
request, _ = jobs.scene_of(Path(sys.argv[2]), {"job": "c21k-stopped"}, {"claude": tester, "given": {"host_rerun": True}})
print(json.dumps(request["args"][1]))
"#;

fn field<'a>(value: &'a Value, keys: &[&str]) -> &'a Value {
    let next = |value: &'a Value, key: &&str| value.get(key).unwrap_or(&Value::None);
    keys.iter().fold(value, next)
}

fn text<'a>(value: &'a Value, keys: &[&str]) -> &'a str {
    match field(value, keys) {
        Value::Str(text) => text,
        other => panic!("{keys:?} is {other:?}"),
    }
}

struct Scene {
    folder: Dir,
    given: Value,
}

impl Scene {
    fn new() -> Self {
        let folder = Dir::new();
        let adapters = Path::new(env!("CARGO_MANIFEST_DIR"));
        let adapters = adapters.join("../../parity/components/controller/adapters");
        let mut python = Command::new("python3");
        let made = python
            .args(["-B", "-c", BUILD])
            .arg(adapters)
            .arg(folder.0.join("scene"))
            .own_home(&folder.0)
            .output()
            .unwrap();
        let problem = String::from_utf8_lossy(&made.stderr);
        assert!(made.status.success(), "{problem}");
        let given = loads(&String::from_utf8(made.stdout).unwrap()).unwrap();
        Scene { folder, given }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.0.join("scene").join(name)
    }

    /// Puts back what [`Scene::new`] made.
    fn renew(&self) {
        let script = "test -d kept || cp -a scene kept; rm -rf scene; cp -a kept scene";
        let done = namespace::sh(script).current_dir(&self.folder.0).status();
        assert!(done.unwrap().success());
    }

    fn repository(&self) -> ManagedRepository {
        let nothing = || ManagerRun {
            returncode: 0,
            stdout: String::new(),
            stderr: String::new(),
        };
        let Value::Dict(digests) = field(&self.given, &["digests"]) else {
            panic!("no digests");
        };
        let digests = digests
            .iter()
            .map(|(path, digest)| (path.clone(), digest.py_str().unwrap()));
        ManagedRepository {
            root: self.path("repo"),
            manifest: Value::None,
            workflow_version: "2.12.0".to_owned(),
            profile: String::new(),
            verify: nothing(),
            status: nothing(),
            target_protocol: Some(TargetProtocol {
                version: "1.0".to_owned(),
                release: "2.12.0".to_owned(),
            }),
            script_digests: Some(digests.collect()),
            protocol_action_ids: None,
            drift: None,
        }
    }

    /// The job, with whether the budget was asked.
    fn run(&self, interrupts: &Interrupts) -> (Result<Tested, ReviewError>, bool) {
        let (repo, item, identity) = (self.repository(), item(), identity());
        let decision = self.decision(&repo, &item);
        let clock = FixedClock::from_stamp(STAMP).unwrap();
        let start = RunStart {
            command: "run",
            target_repo: &self.path("repo").display().to_string(),
            max_steps: &Value::None,
            identity: &identity,
        };
        let runtime_root = self.path("rt");
        let mut run = RunRecord::open(&runtime_root, "run-1".to_owned(), &start, &clock);
        let (claude, codex) = (self.path("cbin/claude"), self.path("p/bin/codex"));
        let tester = Tester {
            claude: TesterProgram {
                operator_home: &self.path("operator"),
                binary: claude.to_str().unwrap(),
            },
            codex: TesterProgram {
                operator_home: &self.path("op/codex"),
                binary: codex.to_str().unwrap(),
            },
            timeout_seconds: 20,
            host_rerun: true,
        };
        let python = self.path("py/bin/python3");
        let step = FunctionalStep {
            writer: Writer {
                runtime_root: &runtime_root,
                repo: &repo,
                identity: &identity,
                clock: &clock,
            },
            work_item: &item,
            decision: &decision,
            pre_state: &pre_state(),
            tester,
            routes: &RoutingOptions::default(),
            preflight_events: &[],
            controller_settings: None,
            lifecycle_lock: &self.path("rt/lifecycle.lock"),
            config_source: "defaults",
            new_job_id: &|| Ok("c21k-stopped".to_owned()),
            now: || 1_767_323_045.0,
            now_ns: || 1_767_323_045_000_000_000,
            host: TesterHost {
                stand_ins: StandIns {
                    interpreter: Interpreter {
                        python: python.as_os_str(),
                        package_parent: &self.path("opt"),
                    },
                    prefixes: &[],
                },
                tmp_roots: &["/var/tmp".into()],
                probe: Some(&|_| Ok(())),
                claude_system_dir: Some(&self.path("etc")),
                codex_system_dir: &self.path("etc"),
                codex_system_dirs: &[],
                real_home: Some(&self.path("op")),
                inherited_env: &Environment::new(),
            },
            interrupts,
        };
        let is_asked = Cell::new(false);
        let mut gate = |_: &_, _| {
            is_asked.set(true);
            Ok(Admission::Token(Some(TOKEN.to_owned())))
        };
        let ended = run_functional_job(&step, Some(&mut gate), Some(&mut run));
        (ended, is_asked.get())
    }

    fn decision(&self, repo: &ManagedRepository, item: &WorkItemView) -> Decision {
        let answer = protocol::parse_decision(field(&self.given, &["answer"])).unwrap();
        from_answer(
            &Repo::from(repo),
            Some(Item::from(item)),
            &answer,
            None,
            &[],
        )
        .unwrap()
    }

    fn json(&self, name: &str) -> Value {
        loads(&fs::read_to_string(self.path(name)).unwrap_or_default()).unwrap_or(Value::None)
    }

    /// The flows whose results the Workflow was asked to take.
    fn handed_over(&self) -> Vec<String> {
        let log = fs::read_to_string(self.path("flow.log")).unwrap_or_default();
        let asked = log.lines().map(|line| loads(line).unwrap());
        asked
            .filter(|entry| text(entry, &["asked"]) == "record-external-result")
            .map(|entry| text(&loads(text(&entry, &["input"])).unwrap(), &["flow_id"]).to_owned())
            .collect()
    }

    /// What tells the states apart that a Ctrl-C can leave. A process has another number in each run, and a
    /// reading of the usage another time.
    fn left(&self) -> String {
        let look = "ls -AR rt/jobs rt/functional rt/host-rerun; cat rt/jobs/c21k-stopped/func* flow.log
            grep -v observed_at rt/usage.json; cat repo/docs/FUNCTIONAL_REVIEW.md; git -C repo status --porcelain";
        let mut shell = namespace::sh(look);
        let files = shell.current_dir(self.path("")).output().unwrap().stdout;
        let record = self.json("rt/jobs/c21k-stopped.json");
        let has_process = record.get("worker_process").is_some();
        let (status, block) = (field(&record, &["status"]), field(&record, &["functional"]));
        let files = String::from_utf8_lossy(&files);
        format!("{status:?} {has_process} {block:?}\n{files}")
    }

    /// The files tell what was done, and nothing of the tester is left.
    fn assert_told(&self, point: u32, is_met: bool, is_asked: bool) {
        let record = self.json("rt/jobs/c21k-stopped.json");
        let flows = self.handed_over();
        let budget = self.json("rt/usage.json");
        let is_reserved = field(&budget, &["reservations", TOKEN]) != &Value::None;
        assert!(
            ["", "flow-1", "flow-1 flow-2"].contains(&flows.join(" ").as_str()),
            "{point}: {flows:?}"
        );
        for name in [
            "functional/c21k-stopped",
            "host-rerun/c21k-stopped/clone",
            "host-rerun/c21k-stopped/home",
        ] {
            assert!(!self.path("rt").join(name).exists(), "{point}: {name}");
        }
        let login = fs::read_to_string(self.path("operator/.credentials.json")).unwrap();
        assert!(login.contains("orig"), "{point}: {login}");
        let has_findings = self.path("repo/docs/FUNCTIONAL_REVIEW.md").exists();
        if record == Value::None {
            // Before the budget is asked there is nothing to look after.
            assert!(
                is_met && !is_asked && is_reserved && flows.is_empty(),
                "{point}"
            );
            return;
        }
        let status = text(&record, &["status"]);
        let has_process = record.get("worker_process").is_some();
        let of = |key| field(&record, &["functional", key]);
        assert_eq!(
            of("launched") == &Value::Bool(true),
            status != STATUS_PLANNED,
            "{point}"
        );
        assert!(flows.is_empty() || has_process, "{point}");
        // A failed flow without its findings is a gate that nothing opens.
        assert!(has_findings || flows.is_empty(), "{point}");
        // Only the end says that the results are recorded, and gives the reservation back.
        let is_finished = status == STATUS_FINISHED;
        assert_eq!(is_finished, !is_met, "{point}: {status}");
        assert_eq!(
            of("all_recorded") == &Value::Bool(true),
            is_finished,
            "{point}"
        );
        match status {
            STATUS_FINISHED => {
                assert!(flows.len() == 2 && has_findings && !is_reserved, "{point}");
            }
            // The Ctrl-C came while the tester was started or ran.
            STATUS_INCOMPLETE => {
                assert!(flows.is_empty() && !is_reserved, "{point}");
                let charged = field(&budget, &["ledger"]) != &Value::List(vec![]);
                assert_eq!(charged, has_process, "{point}");
                assert_eq!(
                    of("not_started") == &Value::Bool(true),
                    !has_process,
                    "{point}"
                );
            }
            // It came before the start or after the run: a later Controller ends the job.
            STATUS_PLANNED => assert!(is_reserved && !has_process && flows.is_empty(), "{point}"),
            STATUS_LAUNCHED => assert!(is_reserved && has_process, "{point}"),
            other => panic!("{point}: {other}"),
        }
    }
}

fn item() -> WorkItemView {
    WorkItemView {
        work_item_id: "wi-1".to_owned(),
        work_item_type: Value::None,
        work_item_kind: Value::None,
        governing_workflow_version: Value::None,
        phase: String::new(),
        plan_revision: Value::None,
        implementation_revision: Value::None,
        functional_review_round: Value::None,
        base_commit: Value::None,
        reviewed_implementation_head: Value::None,
        current_checkpoint_id: Value::None,
        last_completed_checkpoint_id: Value::None,
        checkpoints: Value::Dict(vec![]),
        current_bundle_id: Value::None,
        plan_approval: Value::None,
        technical_approval: Value::None,
        functional_acceptance_status: Value::None,
        plan_review_stages: Value::None,
        parent_work_item_id: Value::None,
        incomplete_children: vec![],
        registry_complete: None,
        state_revision: Value::None,
        implementation_review_stages: Value::None,
        technical_review_block_pins: vec![],
    }
}

fn identity() -> ControllerIdentity {
    ControllerIdentity {
        generation: None,
        source_root: "/source".into(),
        origin_source_root: None,
        source_kind: "snapshot".to_owned(),
        source_commit: None,
        tree_digest: None,
        generation_source: None,
        pinned_at: STAMP.to_owned(),
        runtime_kind: "source".to_owned(),
        version: "1.35.1".to_owned(),
        build: None,
        runtime_reason: None,
    }
}

fn pre_state() -> PreState {
    PreState {
        phase: Phase::NoPhase,
        governing_workflow_version: Value::None,
        target_head: None,
        state_revision: Value::None,
        plan_revision: Value::None,
        implementation_revision: Value::None,
        last_completed_checkpoint_id: Value::None,
        checkpoints: Value::Dict(vec![]),
        bundle_id: Value::None,
        child_work_item_ids: vec![],
        pre_work_item_keys: vec![],
        tracked_changes: None,
    }
}

/// Runs a new job with a Ctrl-C at the check `point`. Gives what is on disk then, and whether the Ctrl-C was
/// met.
fn stopped_at(scene: &Scene, point: u32) -> (String, bool) {
    scene.renew();
    let (ended, is_asked) = scene.run(&Interrupts::at_checks(&[point]));
    let is_met = matches!(ended, Err(ReviewError::Interrupted));
    assert!(is_met || ended.is_ok(), "{point}: {ended:?}");
    scene.assert_told(point, is_met, is_asked);
    (scene.left(), is_met)
}

/// Each write adds to what is there, so two checks with the same state have nothing between them, and between
/// two others the check at which it changes is looked for.
fn stopped_at_each_change(part: u32) {
    let scene = Scene::new();
    let (first, end) = ((part - 1) * CHECKS + 1, part * CHECKS + 1);
    let at = |point| stopped_at(&scene, point);
    let (low, high) = (at(first), at(end));
    assert!(part < PARTS || !high.1, "there are more checks");
    let mut open = vec![((first, low), (end, high))];
    while let Some((low, high)) = open.pop() {
        if low.1 != high.1 && high.0 - low.0 > 1 {
            let point = (low.0 + high.0) / 2;
            let middle = (point, at(point));
            open.push((low, middle.clone()));
            open.push((middle, high));
        }
    }
}

const FINDINGS: &str = "repo/docs/FUNCTIONAL_REVIEW.md";

fn findings_that_cannot_be_written_hand_over_no_result() {
    let scene = Scene::new();
    fs::create_dir_all(scene.path(FINDINGS)).unwrap();
    let ended = scene.run(&Interrupts::never()).0;
    assert!(matches!(ended, Err(ReviewError::Raised(_))), "{ended:?}");
    assert_eq!(scene.handed_over(), [""; 0]);
    let record = scene.json("rt/jobs/c21k-stopped.json");
    assert_eq!(text(&record, &["status"]), STATUS_FAILED);
}

/// The first flow is recorded, and the one with the defect is not.
fn a_refused_defect_puts_the_earlier_findings_back() {
    for earlier in [None, Some("# the findings of an earlier round\n")] {
        let scene = Scene::new();
        let mut flow: serde_json::Value =
            serde_json::from_slice(&fs::read(scene.path("flow.json")).unwrap()).unwrap();
        let taken = flow["record-external-result"][0].clone();
        let refused = json!({
            "sh": "cp repo/docs/FUNCTIONAL_REVIEW.md seen",
            "error": {"code": "refused", "message": "not now", "retryable": false, "native": null}});
        flow["record-external-result"] = json!([taken, refused]);
        if let Some(earlier) = earlier {
            // It comes after the tester: a step that finds it would not test.
            let place = &mut flow["resolve-artifact functional_review"][0];
            place["sh"] = json!(format!("printf '{earlier}' > {FINDINGS}"));
        }
        fs::write(scene.path("flow.json"), flow.to_string()).unwrap();
        scene.run(&Interrupts::never()).0.unwrap();
        assert_eq!(scene.handed_over(), ["flow-1", "flow-2"]);
        let seen = fs::read_to_string(scene.path("seen")).unwrap();
        assert!(seen.contains("flow-2"), "{seen}");
        let record = scene.json("rt/jobs/c21k-stopped.json");
        let block = field(&record, &["functional"]);
        assert_eq!(text(block, &["gate"]), "recording_refused", "{block:?}");
        let recorded = Value::List(vec![Value::Str("flow-1".to_owned())]);
        assert_eq!(field(block, &["recorded"]), &recorded);
        assert_eq!(field(block, &["findings_path"]), &Value::None);
        let left = fs::read_to_string(scene.path(FINDINGS)).ok();
        assert_eq!(left.as_deref(), earlier);
    }
}

/// Also when it wrote valid ones before.
fn the_record_names_a_release_that_changed_before_the_start() {
    let scene = Scene::new();
    let mut flow: serde_json::Value =
        serde_json::from_slice(&fs::read(scene.path("flow.json")).unwrap()).unwrap();
    for answer in flow["next-action"].as_array_mut().unwrap() {
        answer["sh"] = json!("echo '# another' >> repo/scripts/workflow_protocol.py");
    }
    fs::write(scene.path("flow.json"), flow.to_string()).unwrap();
    let ended = scene.run(&Interrupts::never()).0;
    assert!(ended.is_err(), "{ended:?}");
    let record = scene.json("rt/jobs/c21k-stopped.json");
    assert_eq!(text(&record, &["status"]), STATUS_FAILED);
    let message = text(&record, &["reconciliation_evidence", "message"]);
    let told = "are not the ones this operation is bound to (scripts/workflow_protocol.py)";
    assert!(message.contains(told), "{message}");
    assert!(record.get("worker_process").is_none());
}

fn a_tester_that_ends_with_an_error_gives_no_results() {
    let scene = Scene::new();
    let run = scene.path("cbin/run");
    let script = fs::read_to_string(&run).unwrap();
    fs::write(&run, format!("{script}\nexit 3\n")).unwrap();
    scene.run(&Interrupts::never()).0.unwrap();
    let record = scene.json("rt/jobs/c21k-stopped.json");
    assert_eq!(text(&record, &["status"]), STATUS_FAILED);
    assert_eq!(text(&record, &["functional", "outcome"]), "error");
    let evidence = field(&record, &["reconciliation_evidence"]);
    assert_eq!(text(evidence, &["code"]), "FunctionalFailed");
    assert_eq!(scene.handed_over(), [""; 0]);
    assert!(!scene.path("repo/docs/FUNCTIONAL_REVIEW.md").exists());
}

// ---- a whole step ----

/// Writes the stand-in of the parity cases for a tester into the folder of its second argument: it says that
/// only the sandbox kept the first flow from passing.
const TESTER: &str = r#"
import json, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import job_functional_wrappers as jobs
place = Path(sys.argv[2])
place.mkdir()
files = json.loads((jobs.CASES / "c17d-codex/input/calls.json").read_text("utf-8"))["files"]
program, = [file["text"] for file in files if file.get("write") == "cbin/claude"]
(place / "claude").write_text(program, "utf-8")
says = "results 'entry flow-1 failed environment'\n"
(place / "run").write_text(jobs.HELPERS + jobs.CLAUDE + says + jobs.SAID, "utf-8")
"#;

/// What this program does as the Claude of a scene, whose build must be a program and not a script: it runs the
/// stand-in.
fn tester() -> ExitCode {
    let exe = std::env::current_exe().unwrap();
    let script = exe
        .parent()
        .unwrap()
        .with_file_name("tester")
        .join("claude");
    let mut shell = Command::new("/bin/sh");
    let ended = shell.arg(script).args(std::env::args_os().skip(1)).status();
    ExitCode::from(u8::from(!ended.unwrap().success()))
}

fn a_command_of_the_checklist_gets_the_whole_path() {
    // The rules of this machine for Claude: this namespace shows none.
    let script = "[ ! -e /etc/claude-code ] || mount -t tmpfs none /etc/claude-code";
    assert!(namespace::sh(script).status().unwrap().success());
    let folder = Dir::new();
    let seen = folder.0.join("seen");
    let phase = "AWAITING_FUNCTIONAL_REVIEW";
    let gate = json!({
        "row": "38e", "disposition": "external_gate", "satisfied_by": "functional_evidence",
        "action": {"id": "functional.evidence.external", "invocation": null, "worker": {"role": "external"}},
        "basis": {"phase": phase}, "reason": {"code": "awaiting_functional_evidence", "text": "awaiting it"},
        "policy": {"source": "policy.json", "digest": "3", "gate": "acceptance", "mode": "automatic"},
        "snapshot": {"phase": phase, "review_round": {"plan_local": 1, "plan_external": 1}}});
    let state = json!({"schema_version": 1, "active_work_item_id": null, "work_items": {"wi-1": {
        "work_item_id": "wi-1", "phase": phase, "governing_workflow_version": "2.2",
        "reviewed_implementation_head": "5555555555555555555555555555555555555555",
        "checkpoints": {"CP1": {"status": "COMPLETE"}}}}});
    let checklist = format!(
        "# M\n\n## Functional review checklist\n\n1. Run it.\n\n   ```host-rerun\n   \
         printf '%s' \"$PATH\" > {}\n   ```\n",
        seen.display()
    );
    let scene = CommandScene::new(
        &folder.0,
        &json!({
            "flow": {"next-action": [{"result": gate}]},
            "files": {(STATE): state, "repo/docs/ACTIVE_MILESTONE.md": checklist,
                "home/.claude/.credentials.json": "{\"claudeAiOauth\": {\"accessToken\": \"t\"}}"}}),
    );
    scene.shell(
        "git -C repo add -A
         git -C repo -c user.name=t -c user.email=t@example.com commit -q -m Checklist
         mkdir repo/.ai-review
         for name in bwrap socat; do printf '#!/bin/sh\\nexit 0\\n' > bin/$name; done
         printf '%s\\n' '#!/bin/sh' 'while case $1 in --*) ;; *) false ;; esac; do shift; done' 'exec \"$@\"' \
             > bin/unshare
         chmod +x bin/bwrap bin/socat bin/unshare",
    );
    let adapters = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut python = Command::new("python3");
    let made = python
        .args(["-B", "-c", TESTER])
        .arg(adapters.join("../../parity/components/controller/adapters"))
        .arg(scene.path("tester"))
        .own_home(&folder.0)
        .status();
    assert!(made.unwrap().success());
    // The build of Claude is this program, and a check of it was recorded.
    let claude = scene.path("bin/claude");
    let own = namespace::exe();
    let install = "rm \"$2\"; strip -o \"$2\" \"$1\" || cp \"$1\" \"$2\"";
    let mut copy = Command::new("sh");
    let copied = copy.args(["-c", install, "sh"]).args([&own, &claude]);
    assert!(copied.status().unwrap().success());
    let digest = file_digest(&claude).unwrap().unwrap();
    record_verified(&scene.path("rt"), &digest, vec![]).unwrap();

    let path = scene.search(&["repo/.ai-review", "=repo", "bin"]);
    let done = scene.run_with(&path, &["step", "repo"]);
    let seen = fs::read_to_string(&seen);
    let seen = seen.unwrap_or_else(|_| panic!("{done:?} {:?}", scene.job()));
    assert_eq!(seen, path);
    // The stand-in of the protocol takes no result: the step ends with the run of the command.
    let job = scene.job().unwrap();
    let flow = &job["functional"]["host_rerun"]["flows"][0];
    assert_eq!(flow["passed"], true, "{job}");
}
