//! A Ctrl-C at each point where the end of a job that carries its changes back looks for one: what is on
//! disk then tells of each commit that landed, each file that was written and each run of the generator,
//! and is enough to end the job.

#[allow(unused_macros)]
mod namespace;
mod program;
mod scratch_repo;

use std::fs;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

use namespace::Dir;
use program::write_program;
use scratch_repo::git;
use workflow_controller::codex_carry::{
    carry_in, compute, mark_worker_ran, start_block, verified_sources,
};
use workflow_controller::codex_worker_sandbox::WorkerLayout;
use workflow_controller::codex_worker_tree::{scrubbed_runner, TreeError};
use workflow_controller::job::{
    check_self_review_tree, end_without_carry_out, land, persist, read_job_record,
    reconcile_codex_carry, JobError, JobProcesses, Processes, SelfReviewRefused, Site,
    STATUS_COMPLETED, STATUS_FAILED, STATUS_FINISHED, STATUS_GATE_BLOCKED,
};
use workflow_controller::protocol::Digests;
use workflow_controller::value::{loads, Value};
use workflow_core::clock::FixedClock;
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_platform::process::{start_launcher_if_asked, Interrupts};

/// One of the tests that share the points of a reconciliation: each has a time limit.
macro_rules! part {
    ($part:literal) => {
        (
            concat!("a_ctrl_c_in_a_reconciliation_is_recovered_", $part),
            || reconciled($part),
        )
    };
}

/// How many such parts there are.
const PARTS: u32 = 20;
/// How many checks each part has. The last part goes past the end.
const CHECKS: u32 = 6;

const TESTS: &[(&str, fn())] = &[
    part!(1),
    part!(2),
    part!(3),
    part!(4),
    part!(5),
    part!(6),
    part!(7),
    part!(8),
    part!(9),
    part!(10),
    part!(11),
    part!(12),
    part!(13),
    part!(14),
    part!(15),
    part!(16),
    part!(17),
    part!(18),
    part!(19),
    part!(20),
    (
        "an_end_without_the_changes_names_a_landing_ref_that_stays",
        an_end_without_the_changes_names_a_landing_ref_that_stays,
    ),
    (
        "a_ctrl_c_in_an_end_without_the_changes_hides_no_landing",
        a_ctrl_c_in_an_end_without_the_changes_hides_no_landing,
    ),
    (
        "a_ctrl_c_ends_the_look_before_the_last_review",
        a_ctrl_c_ends_the_look_before_the_last_review,
    ),
    (
        "the_branch_is_looked_at_again_after_the_generator",
        the_branch_is_looked_at_again_after_the_generator,
    ),
    (
        "a_generator_that_was_refused_verifies_no_transition",
        a_generator_that_was_refused_verifies_no_transition,
    ),
];

fn main() -> ExitCode {
    start_launcher_if_asked();
    namespace::main(TESTS)
}

/// Of this file alone: the generator of a bundle runs with a tag made of it, and a job's end goes by the tag.
const JOB: &str = "job-codex-carry";
const ITEM: &str = ".ai-review/wi-1/current";
const STATE_FILE: &str = "docs/ai-workflow/WORKFLOW_STATE.json";
const SUMMARY: &str = ".ai-review/wi-1/current/IMPLEMENTATION_SUMMARY.md";
const WAS: &str = "APPLYING_REVIEW_FEEDBACK";
const REACHED: &str = "AWAITING_LOCAL_IMPLEMENTATION_REVIEW";
/// The names that the carry reads from there.
const FINGERPRINT: &str = r#"CHANGES_SINCE_REVIEW_FILE = "CHANGES.md"
_LEFTOVER_STAGING_PREFIXES = ("current.staging-",)
STAGE_BASELINE_DIR = "baselines"
"#;
/// Answers from the files: the end of the job needs a bundle.
const PROTOCOL: &str = r#"import json, sys
from pathlib import Path
root, operation = Path(sys.argv[4]), sys.argv[5]
head = {"protocol": {"name": "workflow-orchestration", "version": "1.0"}, "workflow_release": "2.29.22",
        "operation": operation, "ok": True}
names = ("operations", "dispositions", "action_ids", "artifact_kinds", "external_result_kinds",
         "reserved_result_kinds", "error_codes")
if operation == "describe":
    result = {"workflow_release": "2.29.22", "protocol_version": "1.0", "supported_protocol_majors": [1],
              "supported_governing_versions": ["2.2"], "capabilities": {name: [name] for name in names}}
else:
    item = json.loads((root / "docs/ai-workflow/WORKFLOW_STATE.json").read_text())["work_items"]["wi-1"]
    has_bundle = (root / ".ai-review/wi-1/current/MANIFEST.md").is_file()
    reasons = [] if has_bundle else [{"code": "bundle_missing", "text": "there is no bundle"}]
    result = {"class": "progress" if has_bundle else "invalid",
              "from": {"phase": "APPLYING_REVIEW_FEEDBACK", "state_identity": "a"},
              "to": {"phase": item["phase"], "state_identity": "b"},
              "evidence": {"completed_checkpoints": [], "started_checkpoints": [], "recorded_stage": None},
              "invalid_reasons": reasons, "next": {},
              "basis": {"work_item_id": "wi-1", "state_revision": 4, "state_identity": "a", "head": None,
                        "phase": "APPLYING_REVIEW_FEEDBACK", "checkpoints": {}}}
print(json.dumps({**head, "result": result}))
"#;
const GENERATOR_PATH: &str = "scripts/prepare-ai-review.sh";
const GENERATOR: &str = "#!/bin/sh
echo run >> ../generated
mkdir -p .ai-review/wi-1/current && echo made > .ai-review/wi-1/current/MANIFEST.md
if [ -e ../after ]; then . ../after; fi
";

fn text(value: &str) -> Value {
    Value::Str(value.to_owned())
}

fn table(items: Vec<(&str, Value)>) -> Value {
    Value::Dict(items.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn field<'a>(value: &'a Value, keys: &[&str]) -> &'a Value {
    let next = |value: &'a Value, key: &&str| value.get(key).unwrap_or(&Value::None);
    keys.iter().fold(value, next)
}

fn clock() -> FixedClock {
    FixedClock::from_stamp("2026-01-02T03:04:05Z").unwrap()
}

fn state(phase: &str, base: &str) -> String {
    format!(
        r#"{{"schema_version": 1, "active_work_item_id": "wi-1", "work_items": {{"wi-1": {{
"work_item_id": "wi-1", "phase": "{phase}", "governing_workflow_version": "2.2", "base_commit": "{base}",
"plan_path": "docs/ai-workflow/PLAN.md", "registry_path": "docs/ai-workflow/registry.json",
"mapping_path": "docs/ai-workflow/mapping.json", "plan_revision": 1, "implementation_revision": 1,
"checkpoints": {{"CP1": {{"status": "PENDING"}}}}}}}}}}
"#
    )
}

/// A job that applies a review of the implementation. Its worker has ended, with a commit in the clone and
/// a file of the review that it changed; the bundle is to be made again.
struct Scene {
    folder: Dir,
    root: PathBuf,
    runtime: PathBuf,
    base: String,
    tip: String,
}

impl Scene {
    fn new() -> Self {
        let folder = Dir::new();
        let (root, runtime) = (folder.0.join("scene/managed"), folder.0.join("scene/rt"));
        let write = |name: &str, text: &str| {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let scripts = [
            ("scripts/workflow_fingerprint.py", FINGERPRINT),
            ("scripts/workflow_protocol.py", PROTOCOL),
            ("scripts/workflow_state.py", "STATE = 1\n"),
        ];
        let digests: Digests = scripts
            .iter()
            .map(|(path, text)| ((*path).to_owned(), sha256_hex(text.as_bytes())))
            .collect();
        for (path, text) in scripts {
            write(path, text);
        }
        write_program(&root.join(GENERATOR_PATH), GENERATOR);
        let generator = (GENERATOR_PATH.to_owned(), sha256_hex(GENERATOR.as_bytes()));
        let managed: Vec<String> = digests
            .iter()
            .chain([(&generator.0, &generator.1)])
            .map(|(path, digest)| format!(r#""{path}": {{"sha256": "{digest}"}}"#))
            .collect();
        let installed = format!(
            r#"{{"schema_version": 1, "workflow_version": "2.29.22", "profile": "runtime", "managed": {{{}}}}}"#,
            managed.join(", ")
        );
        write(".workflow-manager/installation.json", &installed);
        write(".gitignore", ".ai-review/\n__pycache__/\n");
        write("src.txt", "one\n");
        write("docs/ai-workflow/PLAN.md", "plan\n");
        let registry =
            r#"{"schema_version": 1, "work_item_id": "wi-1", "checkpoints": [{"id": "CP1"}]}"#;
        write("docs/ai-workflow/registry.json", registry);
        write("docs/ai-workflow/mapping.json", "{}\n");
        git(&root, &["init", "-q", "--initial-branch=trunk"]);
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "root"]);
        let first = git(&root, &["rev-parse", "HEAD"]);
        write(STATE_FILE, &state(WAS, &first));
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "start"]);
        let base = git(&root, &["rev-parse", "HEAD"]);
        for name in [
            "MANIFEST.md",
            "REVIEW_REQUEST.md",
            "TEST_RESULTS.md",
            "CONTEXT_FILES.txt",
            "IMPLEMENTATION_SUMMARY.md",
        ] {
            write(&format!("{ITEM}/{name}"), "before\n");
        }

        let sources = verified_sources(&root).unwrap();
        let set = compute(
            &root,
            "wi-1",
            "apply-implementation-review",
            sources.as_ref(),
        )
        .unwrap();
        let mut block = start_block(&set, &base, &base);
        let layout = WorkerLayout::new(&runtime, JOB);
        let never = Interrupts::never();
        let made = carry_in(&root, &layout, &set, &mut block, &mut |_| Ok(()), &never).unwrap();
        mark_worker_ran(&mut block, &mut |_| Ok(())).unwrap();
        fs::write(made.path.join("src.txt"), "two\n").unwrap();
        fs::write(made.path.join(STATE_FILE), state(REACHED, &first)).unwrap();
        git(&made.path, &["add", "-A"]);
        git(&made.path, &["commit", "-q", "-m", "work"]);
        fs::write(made.path.join(SUMMARY), "worker\n").unwrap();
        let tip = git(&made.path, &["rev-parse", "HEAD"]);

        let shown = digests.iter().map(|(k, v)| (k.as_str(), text(v))).collect();
        let decision = r#"{"action": {"allowed_results": [], "arguments": {"work_item_id": "wi-1"},
"id": "implementation.apply", "invocation": null,
"worker": {"fresh_session": false, "independent_of": [], "role": "implementer", "user_only": false}}, "alternatives": [], "basis": null,
"disposition": "automatic", "policy": null, "reason": {"code": "x", "remedy": "x", "text": "x"}, "row": "7",
"satisfied_by": null, "snapshot": {"current_checkpoint_id": null, "governing_workflow_version": "2.2",
"implementation_revision": 1, "next_checkpoint_id": null, "phase": "APPLYING_REVIEW_FEEDBACK",
"plan_approval": "CURRENT", "plan_review_publication_status": null, "plan_revision": 1,
"registry_complete": null, "review_round": {"current": null, "implementation": 1, "plan": 1},
"technical_approval": "CURRENT", "work_item_type": "product"}}"#;
        let protocol = table(vec![
            ("decision", loads(decision).unwrap()),
            ("envelope_digest", text("aa")),
            ("action_id", text("implementation.apply")),
            ("state_identity", text("a")),
            ("workflow_release", text("2.29.22")),
            ("protocol_version", text("1.0")),
            ("script_sha256", table(shown)),
        ]);
        let before = table(vec![
            ("phase", text(WAS)),
            ("target_head", text(&base)),
            ("tracked_changes", table(vec![])),
            ("pre_work_item_keys", Value::List(vec![text("wi-1")])),
        ]);
        let worker = vec![
            ("implementer", Value::Bool(false)),
            ("clone", made.to_value()),
        ];
        let mut record = table(vec![
            ("job_id", text(JOB)),
            ("status", text(STATUS_COMPLETED)),
            ("work_item_id", text("wi-1")),
            ("worker_outcome", text("SUCCESS")),
            ("target_workflow_version", text("2.29.22")),
            ("pre_state", before),
            ("protocol", protocol),
            ("codex_carry", block),
            ("codex_worker", table(worker)),
        ]);
        persist(
            &runtime,
            JOB,
            &mut record,
            "completed",
            &Value::None,
            &clock(),
        )
        .unwrap();
        Scene {
            folder,
            root,
            runtime,
            base,
            tip,
        }
    }

    /// Puts back what [`Scene::new`] made. The paths in the record stay right.
    fn renew(&self) {
        let script = "test -d kept || cp -a scene kept; rm -rf scene; cp -a kept scene";
        let mut shell = Command::new("/bin/sh");
        let done = shell.args(["-c", script]).current_dir(&self.folder.0);
        assert!(done.status().unwrap().success());
    }

    fn record(&self) -> Value {
        read_job_record(&self.runtime.join(format!("jobs/{JOB}.json"))).unwrap()
    }

    fn has_landed(&self) -> bool {
        let head = git(&self.root, &["rev-parse", "HEAD"]);
        assert!(head == self.tip || head == self.base, "{head}");
        head == self.tip
    }

    fn has_file(&self) -> bool {
        fs::read_to_string(self.root.join(SUMMARY)).unwrap() == "worker\n"
    }

    /// How often the generator ran.
    fn runs(&self) -> usize {
        let runs = fs::read_to_string(self.folder.0.join("scene/generated"));
        runs.unwrap_or_default().lines().count()
    }

    fn with<T>(&self, interrupts: &Interrupts, call: impl FnOnce(&Site) -> T) -> T {
        call(&Site::new(&self.root, &self.runtime, &clock(), interrupts))
    }

    /// The end of the job as `resume` makes it.
    fn reconcile(&self, interrupts: &Interrupts) -> Result<(), JobError> {
        let processes = JobProcesses {
            scan: &|_| Ok((vec![], true)),
            guidance: &|_| Ok(String::new()),
            on: &Processes::system(),
        };
        self.with(interrupts, |site| {
            reconcile_codex_carry(site, self.record(), &processes, &random).map(|_| ())
        })
    }

    /// What tells the states of a job apart that a Ctrl-C can leave.
    fn left(&self) -> String {
        let look = "cat jobs/$0.json; ls worker/$0; cat ../generated; cd ../managed
            git for-each-ref; git status --porcelain; find .ai-review -type f | sort | xargs tail -n +1";
        let mut shell = Command::new("/bin/sh");
        let shell = shell.args(["-c", look, JOB]).current_dir(&self.runtime);
        String::from_utf8(shell.output().unwrap().stdout).unwrap()
    }

    /// The record on disk hides nothing that was done.
    fn assert_told(&self, point: u32) {
        let record = self.record();
        let landing = field(&record, &["codex_worker", "landing", "outcome"]);
        let stage = field(&record, &["codex_carry", "stage"]);
        let regeneration = field(&record, &["regeneration", "stage"]);
        if self.has_landed() {
            let told = [text("started"), text("landed")];
            assert!(told.contains(landing), "{point}: {landing:?}");
        }
        if self.has_file() {
            assert_eq!(landing, &text("landed"), "{point}");
            assert!([text("out"), text("done")].contains(stage), "{point}");
        }
        if self.runs() > 0 {
            let told = [text("started"), text("finished")];
            assert!(told.contains(regeneration), "{point}: {regeneration:?}");
        }
    }

    /// The job has ended. What landed is told, and nothing of the clone is lost.
    fn assert_ended(&self, point: u32) {
        let record = self.record();
        let status = field(&record, &["status"]);
        let why = field(&record, &["reconciliation_evidence"]);
        let landing = field(&record, &["codex_worker", "landing", "outcome"]);
        let refs = git(&self.root, &["for-each-ref", "--format=%(refname)"]);
        assert_eq!(refs, "refs/heads/trunk", "{point}");
        assert_eq!(git(&self.root, &["status", "--porcelain"]), "", "{point}");
        let clone = self.runtime.join(format!("worker/{JOB}/tree"));
        if self.has_landed() {
            assert_eq!(status, &text(STATUS_FINISHED), "{point}, landed: {why:?}");
            assert_eq!(landing, &text("landed"), "{point}");
            assert_eq!(
                field(&record, &["codex_carry", "stage"]),
                &text("done"),
                "{point}"
            );
            assert!(self.has_file() && !clone.exists(), "{point}");
        } else {
            // The branch had not moved when the landing was cut off.
            assert_eq!(
                status,
                &text(STATUS_FAILED),
                "{point}, not landed: {why:?} {landing:?}"
            );
            assert_eq!(landing, &text("refused"), "{point}");
            assert!(!self.has_file() && clone.exists(), "{point}");
            assert_eq!(self.runs(), 0, "{point}");
        }
    }
}

fn random(size: usize) -> Result<String, WorkflowError> {
    Ok("ab".repeat(size))
}

/// Runs `attempt` with a Ctrl-C at its first check, at its second one and so on, until it no longer
/// meets one. Gives how many it met.
fn at_each_check(mut attempt: impl FnMut(u32, &Interrupts) -> bool) -> u32 {
    let mut point = 1;
    while attempt(point, &Interrupts::at_checks(&[point])) {
        point += 1;
        assert!(point < 200, "the checks do not end");
    }
    point - 1
}

fn was_met(ended: &Result<(), JobError>, point: u32) -> bool {
    let is_met = matches!(ended, Err(JobError::Interrupted));
    assert!(is_met || ended.is_ok(), "{point}: {ended:?}");
    is_met
}

/// Reconciles a new job with a Ctrl-C at the check `point`, and once more when that left a state that is not
/// among `recovered`. Gives the state after the first time, and whether the Ctrl-C was met.
fn stopped_at(scene: &Scene, point: u32, recovered: &mut Vec<String>) -> (String, bool) {
    scene.renew();
    let ended = scene.reconcile(&Interrupts::at_checks(&[point]));
    let is_met = was_met(&ended, point);
    scene.assert_told(point);
    let left = scene.left();
    if !is_met {
        scene.assert_ended(point);
    } else if !recovered.contains(&left) {
        recovered.push(left.clone());
        let status = field(&scene.record(), &["status"]).clone();
        assert_eq!(status, text(STATUS_COMPLETED), "{point}");
        scene.reconcile(&Interrupts::never()).unwrap();
        scene.assert_ended(point);
    }
    (left, is_met)
}

/// Each write adds to what is there, so two checks with the same state have nothing between them, and
/// between two others the check at which it changes is looked for.
fn reconciled(part: u32) {
    let scene = Scene::new();
    let mut recovered = Vec::new();
    let (first, end) = ((part - 1) * CHECKS + 1, part * CHECKS + 1);
    let mut at = |point| stopped_at(&scene, point, &mut recovered);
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

/// Git cannot delete a ref whose lock file is there.
fn an_end_without_the_changes_names_a_landing_ref_that_stays() {
    let scene = Scene::new();
    let mut record = scene.record();
    let never = Interrupts::never();
    let landed = scene.with(&never, |site| land(site, &mut record, false));
    landed.unwrap();
    let name = format!("refs/controller/landing/{JOB}");
    git(&scene.root, &["update-ref", &name, "HEAD"]);
    let lock = scene.root.join(format!(".git/{name}.lock"));
    fs::create_dir_all(lock.parent().unwrap()).unwrap();
    fs::write(lock, "").unwrap();
    let mut record = scene.record();
    let ended = scene.with(&never, |site| end_without_carry_out(site, &mut record));
    assert!(!ended.unwrap().unwrap().is_refused);
    let landing = |key| field(&record, &["codex_worker", "landing", key]);
    assert_eq!(landing("ref_left"), &Value::Bool(true));
    assert_eq!(landing("ref"), &text(&name));
    let Value::Str(message) = landing("message") else {
        panic!("no message")
    };
    assert!(
        message.ends_with(&format!("`git update-ref -d {name}`")),
        "{message}"
    );
}

/// A job that is abandoned while its landing was cut off after the branch moved.
fn a_ctrl_c_in_an_end_without_the_changes_hides_no_landing() {
    let scene = Scene::new();
    let met = at_each_check(|point, interrupts| {
        scene.renew();
        let mut record = scene.record();
        let never = Interrupts::never();
        scene
            .with(&never, |site| land(site, &mut record, false))
            .unwrap();
        assert!(scene.has_landed());
        let ended = scene.with(interrupts, |site| end_without_carry_out(site, &mut record));
        let is_met = was_met(&ended.map(|_| ()), point);
        if is_met {
            scene.assert_told(point);
            record = scene.record();
            let found = scene.with(&never, |site| end_without_carry_out(site, &mut record));
            assert!(!found.unwrap().unwrap().is_refused, "{point}");
        }
        let landing = field(&record, &["codex_worker", "landing", "outcome"]);
        assert_eq!(landing, &text("landed"), "{point}");
        assert!(
            scene.runtime.join(format!("worker/{JOB}/tree")).exists(),
            "{point}"
        );
        assert!(!scene.has_file(), "{point}");
        is_met
    });
    assert!(met > 2, "{met}");
}

fn a_ctrl_c_ends_the_look_before_the_last_review() {
    let scene = Scene::new();
    let met = at_each_check(|_, interrupts| {
        let (root, runtime) = (&scene.root, &scene.runtime);
        let layout = WorkerLayout::new(runtime, JOB);
        let runner = scrubbed_runner(&layout.base());
        let checked =
            check_self_review_tree(root, &layout, &scene.base, "wi-1", &runner, interrupts);
        matches!(
            checked,
            Err(SelfReviewRefused::Tree(TreeError::Interrupted))
        )
    });
    assert!(met >= 1, "{met}");
}

/// The job ends at the gate, or as failed with the cause when no gate can be made.
fn a_generator_that_was_refused_verifies_no_transition() {
    let scene = Scene::new();
    for (after, status) in [
        ("exit 3", STATUS_GATE_BLOCKED),
        (
            "echo '{' > docs/ai-workflow/WORKFLOW_STATE.json; exit 3",
            STATUS_FAILED,
        ),
    ] {
        scene.renew();
        fs::write(scene.folder.0.join("scene/after"), after).unwrap();
        scene.reconcile(&Interrupts::never()).unwrap();
        assert_eq!(scene.runs(), 1);
        let record = scene.record();
        assert_eq!(field(&record, &["status"]), &text(status), "{after}");
        let verified = field(&record, &["transition_verified"]);
        assert_eq!(verified, &Value::Bool(false), "{after}");
        let run = field(&record, &["regeneration"]);
        assert_eq!(field(run, &["stage"]), &text("refused"), "{after}");
        assert_eq!(field(run, &["cause"]), &text("generator_failed"));
        let evidence = field(&record, &["reconciliation_evidence"]);
        if status == STATUS_FAILED {
            assert_eq!(field(evidence, &["reason"]), &text("generator_failed"));
            assert_eq!(field(evidence, &["detail"]), field(run, &["detail"]));
        } else {
            assert_eq!(
                field(evidence, &["code"]),
                &text("carry_bundle_regeneration_pending")
            );
        }
    }
}

/// The generator leaves the repository on the branch that the job is bound to, on another one, on none, or on
/// a bound branch without the commits of the job.
fn the_branch_is_looked_at_again_after_the_generator() {
    let scene = Scene::new();
    // `after` is what the generator does at its end.
    let ended = |after: &str| {
        scene.renew();
        fs::write(scene.folder.0.join("scene/after"), after).unwrap();
        let mut record = scene.record();
        let Value::Dict(fields) = &mut record else {
            panic!("the record is a dict");
        };
        let binding = table(vec![
            ("work_item_id", text("wi-1")),
            ("branch", text("trunk")),
            ("pre_step_tip", text(&scene.base)),
        ]);
        fields.push(("branch_binding".to_owned(), binding));
        let event = &Value::None;
        persist(&scene.runtime, JOB, &mut record, "bound", event, &clock()).unwrap();
        scene.reconcile(&Interrupts::never()).unwrap();
        assert_eq!(scene.runs(), 1);
        scene.record()
    };
    let same = ended("");
    assert_eq!(field(&same, &["status"]), &text(STATUS_FINISHED));
    assert_eq!(field(&same, &["transition_verified"]), &Value::Bool(true));

    let unrelated = "git reset -q --soft \"$(git -c user.name=t -c user.email=t@example.invalid commit-tree -m new 'HEAD^{tree}')\"";
    for (after, branch) in [
        ("git switch -q -c other", text("other")),
        ("git switch -q --detach", Value::None),
        (unrelated, text("trunk")),
    ] {
        let other = ended(after);
        assert_eq!(field(&other, &["status"]), &text(STATUS_FAILED), "{after}");
        let verified = field(&other, &["transition_verified"]);
        assert_eq!(verified, &Value::Bool(false), "{after}");
        let evidence = field(&other, &["reconciliation_evidence"]);
        assert_eq!(field(evidence, &["code"]), &text("BranchInvariantViolated"));
        assert_eq!(field(evidence, &["evidence", "head_branch"]), &branch);
        let stage = field(&other, &["regeneration", "stage"]);
        assert_eq!(stage, &text("finished"));
    }

    // A run that has already failed keeps its own cause: the branch adds no evidence to it.
    let both = "echo '{' > docs/ai-workflow/WORKFLOW_STATE.json; git switch -q -c another";
    let failed = ended(both);
    assert_eq!(field(&failed, &["status"]), &text(STATUS_FAILED));
    let code = field(&failed, &["reconciliation_evidence", "code"]);
    assert_ne!(code, &text("BranchInvariantViolated"));
}
