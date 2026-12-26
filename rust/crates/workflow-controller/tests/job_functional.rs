//! A Ctrl-C at each point where the job of the functional tester looks for one: the record on disk hides
//! nothing that was done, a result is handed over once, and neither the sandbox nor the tester's copy of
//! the credentials stays.
//!
//! The end of a run looks through `/proc` for a tag, so each test runs in a PID namespace of its own
//! (`tests/namespace`). No test starts a real tester.

#[macro_use]
mod namespace;
mod own_home;

use own_home::OwnHome;
use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use workflow_controller::codex_sandbox::StandIns;
use workflow_controller::decision::{Decision, Phase};
use workflow_controller::functional_review::{Interpreter, ReviewError};
use workflow_controller::gitrepo::Environment;
use workflow_controller::identity::ControllerIdentity;
use workflow_controller::job::{
    run_functional_job, FunctionalStep, PreState, RunRecord, RunStart, Tested, Tester, TesterHost,
    TesterProgram, Writer, STATUS_FINISHED, STATUS_INCOMPLETE, STATUS_LAUNCHED, STATUS_PLANNED,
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
];

fn main() -> ExitCode {
    start_launcher_if_asked();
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
        assert!(!has_findings || flows.len() == 2, "{point}");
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
