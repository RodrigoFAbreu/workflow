//! `step` and `run` as whole processes, where the parity cases cannot reach: the installed program is
//! replaced during a run, what a review or a test of the Controller itself depends on in `/etc`, and a time
//! that is no limit.
//!
//! Each test runs in a namespace of its own (`tests/namespace`), which ends with every process in it. No
//! test starts a real Codex or Claude.

#![deny(unsafe_code)]

#[macro_use]
mod namespace;
mod own_home;

use own_home::OwnHome;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Output, Stdio};

use serde_json::{json, Value as Json};
use workflow_controller::claude_build::{file_digest, record_verified};
use workflow_platform::process::start_launcher_if_asked;

use namespace::*;

const TESTS: &[(&str, fn())] = tests![
    a_newer_program_ends_a_run_between_two_steps,
    a_newer_program_ends_the_pause_of_a_run,
    another_program_of_the_same_generation_changes_nothing,
    an_older_program_is_refused,
    a_review_that_meets_its_limit_ends_with_35,
    a_tester_gets_stand_ins_that_run_as_the_stored_copy,
    a_display_that_nobody_reads_changes_nothing_of_the_run,
    a_time_that_no_float_can_hold_is_no_limit,
    no_program_gets_a_file_that_the_caller_left_open,
];

const RELEASE: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-cli");

/// Makes the files of a run of the parity cases in the folder `scene`.
const BUILD: &str = r#"
import json, os, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import cli_step_wrappers as commands
os.umask(0o022)
commands.Scene(Path.cwd() / "scene", {}, json.loads(sys.argv[2]), None)
"#;

fn main() -> ExitCode {
    start_launcher_if_asked();
    if std::env::current_exe().is_ok_and(|exe| exe.ends_with("scene/bin/claude")) {
        return tester();
    }
    namespace::main(TESTS)
}

/// What this program does as the Claude of a scene, whose build must be a program and not a script: it
/// calls a stand-in, and keeps what it said and the script that started it.
fn tester() -> ExitCode {
    let exe = std::env::current_exe().unwrap();
    let said = exe.parent().unwrap().with_file_name("said");
    let script =
        "gh one > \"$0\" 2>&1; echo \"exit $?\" >> \"$0\"; cat \"$(command -v gh)\" >> \"$0\"";
    assert!(sh(script).arg(said).status().unwrap().success());
    ExitCode::FAILURE
}

struct Scene(Dir);

impl Scene {
    /// `run` is what the adapter `cli_step_wrappers.py` takes. The program is installed in `bin`.
    fn new(run: &Json) -> Self {
        let dir = Dir::new();
        let adapters = Path::new(env!("CARGO_MANIFEST_DIR"));
        let adapters = adapters.join("../../parity/components/controller/adapters");
        let done = Command::new("python3")
            .args(["-B", "-c", BUILD])
            .arg(adapters)
            .arg(run.to_string())
            .current_dir(&dir.0)
            .own_home(&dir.0)
            .output()
            .unwrap();
        let problem = String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success(), "{problem}");
        let scene = Scene(dir);
        install(Path::new(RELEASE), &scene.installed());
        scene
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0 .0.join("scene").join(name)
    }

    fn installed(&self) -> PathBuf {
        self.path("bin/workflow-controller")
    }

    fn start(&self, args: &[&str]) -> Child {
        self.start_with(args, Stdio::piped())
    }

    fn start_with(&self, args: &[&str], stderr: Stdio) -> Child {
        self.start_as(Command::new(self.installed()), args, stderr)
    }

    /// `program` is the start of the command.
    fn start_as(&self, mut program: Command, args: &[&str], stderr: Stdio) -> Child {
        let path = std::env::var("PATH").unwrap();
        program
            .args(["--runtime-dir", "rt"])
            .args(args)
            .current_dir(self.path(""))
            .own_home(self.path("home"))
            .env("PATH", format!("{}:{path}", self.path("bin").display()))
            .env("TMPDIR", self.path("tmp"))
            .env("WORKFLOW_CONTROLLER_TEST_HOOKS", "1")
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .unwrap()
    }

    fn json(&self, name: &str) -> Json {
        serde_json::from_slice(&fs::read(self.path(name)).unwrap()).unwrap()
    }

    /// The only file `rt/FOLDER/*.json` that is not one of `known`.
    fn new_record(&self, folder: &str, known: &[&str]) -> PathBuf {
        let listed = fs::read_dir(self.path("rt").join(folder)).unwrap();
        let mut found: Vec<PathBuf> = listed
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|end| end == "json"))
            .filter(|path| !known.contains(&path.file_stem().unwrap().to_str().unwrap()))
            .collect();
        assert_eq!(found.len(), 1, "{found:?}");
        found.remove(0)
    }

    /// The names of the events in the log of the only run.
    fn events(&self) -> Vec<String> {
        let log = self.new_record("runs", &[]).with_extension("");
        let log = fs::read_to_string(log.join("events.jsonl")).unwrap();
        let name = |line| serde_json::from_str::<Json>(line).unwrap()["event"].clone();
        log.lines()
            .map(|line| name(line).as_str().unwrap().to_owned())
            .collect()
    }

    /// Replaces the installed program by one of `generation`, as an update does.
    fn update(&self, generation: &str) {
        let mut bytes = fs::read(self.installed()).unwrap();
        let mark = b"\"generation\":1}";
        let places = bytes.windows(mark.len()).enumerate();
        let places: Vec<usize> = places
            .filter(|(_, found)| found == mark)
            .map(|(place, _)| place)
            .collect();
        let [place] = places[..] else {
            panic!("{places:?}");
        };
        bytes[place + mark.len() - 2] = generation.as_bytes()[0];
        // Another program, whatever its generation.
        bytes.extend(b"rebuilt");
        let new = self.path("bin/new");
        fs::write(&new, bytes).unwrap();
        fs::set_permissions(&new, fs::Permissions::from_mode(0o755)).unwrap();
        fs::rename(new, self.installed()).unwrap();
    }

    /// A run that waits before its first step, until the installed program was replaced.
    fn updated_run(&self, generation: &str) -> Output {
        fs::write(self.path("pause"), "").unwrap();
        let child = self.start(&["run", "--pause-file", "pause", "repo"]);
        until(|| fs::read_dir(self.path("rt/runs")).is_ok_and(|runs| runs.count() > 0));
        self.update(generation);
        fs::remove_file(self.path("pause")).unwrap();
        child.wait_with_output().unwrap()
    }
}

/// Copies a program, without what only a debugger reads: each start of a command hashes all of it. Another
/// process writes the copy, else a child of this one could have it open.
fn install(program: &Path, place: &Path) {
    let script = "strip -o \"$2\" \"$1\" || cp \"$1\" \"$2\"";
    let mut command = Command::new("sh");
    let copied = command.args(["-c", script, "sh"]).args([program, place]);
    assert!(copied.status().unwrap().success());
}

fn err(done: &Output) -> String {
    String::from_utf8_lossy(&done.stderr).into_owned()
}

/// A stop for a person, so that no worker starts.
fn gate() -> Json {
    json!({"next-action": [{"result": {"disposition": "human_gate", "satisfied_by": "approval",
        "action": {"id": "plan.approve", "invocation": "/approve-review plan wi-1",
                   "worker": {"role": "user", "user_only": true}},
        "reason": {"code": "plan_needed", "remedy": "read the plan", "text": "a person approves"}}}]})
}

fn a_newer_program_ends_a_run_between_two_steps() {
    let ended = json!({"base": "finished"});
    let scene = Scene::new(&json!({"flow": gate(), "claude": "exit 0\n", "records": {
        "c23d-b": ended, "c23d-a": ended, "c23d-open": {"base": "launched"}}}));
    let done = scene.updated_run("2");
    assert_eq!(done.status.code(), Some(50), "{}", err(&done));
    assert_eq!((err(&done).as_str(), done.stdout.len()), ("", 0));
    let record = scene.json("rt/handoff.json");
    assert_eq!(record["running"]["generation"], 1);
    assert_eq!(record["approved"]["generation"], 2);
    let installed = scene.installed();
    assert_eq!(record["source_root"], installed.to_str().unwrap());
    assert_eq!(record["jobs_complete"], json!(["c23d-a", "c23d-b"]));
    assert_eq!(record["jobs_open"], json!(["c23d-open"]));
    let command = format!(
        "workflow-controller --runtime-dir {} run repo",
        scene.path("rt").display()
    );
    assert_eq!(record["next_generation_command"], command);
    assert_eq!(
        scene.events(),
        [
            "run_started",
            "step_started",
            "handoff_detected",
            "run_ended"
        ]
    );
    let run: Json =
        serde_json::from_slice(&fs::read(scene.new_record("runs", &[])).unwrap()).unwrap();
    assert_eq!(run["exit_code"], 50);
    assert_eq!(scene.json("rt/identity.json")["generation"], 1);
    // Nothing was decided and nothing ran.
    let asked = fs::read_to_string(scene.path("flow.log")).unwrap();
    assert!(!asked.contains("next-action"), "{asked}");
    assert!(!scene.path("work/n").exists());
}

fn a_newer_program_ends_the_pause_of_a_run() {
    let settings = json!({"usage": {"resume_grace_seconds": 1}});
    let scene = Scene::new(&json!({"claude": "turn; eof\n",
        "files": {"home/.config/workflow-controller/settings.json": settings}}));
    // The window is full for so many seconds.
    let full = sh("python3 reading.py 80 10")
        .current_dir(scene.path(""))
        .status();
    assert!(full.unwrap().success());
    let child = scene.start(&["run", "repo"]);
    let log = scene.path("rt/usage-events.jsonl");
    until(|| fs::read_to_string(&log).is_ok_and(|log| log.contains("usage_paused")));
    scene.update("2");
    let done = child.wait_with_output().unwrap();
    assert_eq!(done.status.code(), Some(50), "{}", err(&done));
    let events = scene.events();
    assert!(
        events.contains(&"handoff_detected".to_owned()),
        "{events:?}"
    );
    assert!(!events.contains(&"usage_resumed".to_owned()), "{events:?}");
    assert!(!events.contains(&"job_started".to_owned()), "{events:?}");
    let jobs = fs::read_dir(scene.path("rt/jobs"));
    assert_eq!(jobs.map_or(0, |jobs| jobs.count()), 0);
}

fn another_program_of_the_same_generation_changes_nothing() {
    let scene = Scene::new(&json!({"flow": gate(), "claude": "exit 0\n"}));
    let done = scene.updated_run("1");
    assert_eq!(done.status.code(), Some(10), "{}", err(&done));
    assert!(!scene.path("rt/handoff.json").exists());
}

fn an_older_program_is_refused() {
    let scene = Scene::new(&json!({"flow": gate(), "claude": "exit 0\n"}));
    let done = scene.updated_run("0");
    assert_eq!(done.status.code(), Some(20), "{}", err(&done));
    let told = err(&done);
    assert!(
        told.contains("the installed program at") && told.contains("older generation"),
        "{told}"
    );
    assert!(!scene.path("rt/handoff.json").exists());
    assert_eq!(scene.events().last().unwrap(), "run_ended");
}

/// A machine can have rules of its own for Codex and Claude in `/etc`, and then the Controller starts neither.
/// This namespace shows empty folders there.
fn without_system_layers() {
    let script = "for dir in /etc/codex /etc/claude-code; do \
                  [ ! -e $dir ] || mount -t tmpfs none $dir || exit 1; done";
    assert!(sh(script).status().unwrap().success());
}

const BUNDLE: &str =
    "# Bundle\n\nbundle_id: b\nbase_commit: c\nwork_item_id: wi-1\nreview_content_id: d\n\
                      plan_revision: 3\nimplementation_revision: 2\n\n## Files\n";

/// An answer of the Workflow that waits at a gate for something from outside.
fn external(action: &str, satisfied_by: &str, phase: &str, (row, code): (&str, &str)) -> Json {
    json!({"next-action": [{"result": {"row": row, "disposition": "external_gate", "satisfied_by": satisfied_by,
        "action": {"id": action, "invocation": null, "worker": {"role": "external"}},
        "basis": {"phase": phase}, "reason": {"code": code, "text": "awaiting it"},
        "policy": {"source": "policy.json", "digest": "3", "gate": "acceptance", "mode": "automatic"},
        "snapshot": {"phase": phase, "review_round": {"plan_local": 1, "plan_external": 1}}}}]})
}

fn state(phase: &str) -> Json {
    json!({"schema_version": 1, "active_work_item_id": null, "work_items": {"wi-1": {
        "work_item_id": "wi-1", "phase": phase, "governing_workflow_version": "2.2",
        "reviewed_implementation_head": "5555555555555555555555555555555555555555",
        "checkpoints": {"CP1": {"status": "COMPLETE"}}}}})
}

const STATE: &str = "repo/docs/ai-workflow/WORKFLOW_STATE.json";
const SETTINGS: &str = "home/.config/workflow-controller/settings.json";

fn a_review_that_meets_its_limit_ends_with_35() {
    without_system_layers();
    let phase = "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW";
    let limited = r#"rollout 1 '{"timestamp": "2026-10-15T08:00:01Z", "type": "event_msg", "payload": {"type": "task_complete", "last_agent_message": null, "error": {"message": "limit", "codex_error_info": "usage_limit_exceeded"}}}'
exit 1
"#;
    for command in ["step", "run"] {
        let scene = Scene::new(&json!({
            "flow": external("plan.review.external", "plan_review_verdict", phase,
                             ("14", "awaiting_external_review")),
            "claude": "exit 0\n", "codex": limited, "files": {
                (STATE): state(phase), (SETTINGS): {"reviewer": {"harness": "codex"}},
                "repo/docs/bundle/MANIFEST.md": BUNDLE, "repo/docs/feedback/plan.md": "none\n",
                "home/.codex/auth.json": "{\"tokens\": {\"refresh_token\": \"t\"}}"}}));
        let done = scene.start(&[command, "repo"]).wait_with_output().unwrap();
        let record = fs::read_to_string(scene.new_record("jobs", &[])).unwrap();
        assert_eq!(done.status.code(), Some(35), "{} {record}", err(&done));
        assert!(record.contains("\"status\": \"INCOMPLETE\""), "{record}");
        assert!(record.contains("ReviewLimit"), "{record}");
    }
}

fn a_tester_gets_stand_ins_that_run_as_the_stored_copy() {
    without_system_layers();
    let scene = Scene::new(&json!({
        "flow": external("functional.evidence.external", "functional_evidence", "AWAITING_FUNCTIONAL_REVIEW",
                         ("38e", "awaiting_functional_evidence")),
        "files": {(STATE): state("AWAITING_FUNCTIONAL_REVIEW"),
                  "home/.claude/.credentials.json": "{\"claudeAiOauth\": {\"accessToken\": \"t\"}}",
                  "repo/docs/ACTIVE_MILESTONE.md": "# M\n\n## Functional review checklist\n\n1. Run it.\n"},
        "sh": "git -C repo add -A && git -C repo commit -q -m Checklist && \
               for name in bwrap socat; do printf '#!/bin/sh\\nexit 0\\n' > bin/$name; chmod +x bin/$name; done"}));
    let claude = scene.path("bin/claude");
    fs::remove_file(&claude).unwrap();
    install(&exe(), &claude);
    let digest = file_digest(&claude).unwrap().unwrap();
    record_verified(&scene.path("rt"), &digest, vec![]).unwrap();
    let done = scene.start(&["step", "repo"]).wait_with_output().unwrap();
    let record = fs::read_to_string(scene.new_record("jobs", &[])).unwrap();
    let said = fs::read_to_string(scene.path("said"));
    let said = said.unwrap_or_else(|_| panic!("{} {record}", err(&done)));
    assert_eq!(done.status.code(), Some(30), "{} {record}", err(&done));
    let lines: Vec<&str> = said.lines().collect();
    assert!(lines[0].starts_with("gh: not available"), "{said}");
    assert_eq!(lines[1..3], ["exit 127", "#!/bin/sh"]);
    let program = fs::read_dir(scene.path("rt/binary")).unwrap().next();
    let program = program.unwrap().unwrap().path().join("workflow-controller");
    let start = format!(" exec {} --internal-stand-in gh ", program.display());
    assert!(lines[3].contains(&start), "{said}");
}

fn a_display_that_nobody_reads_changes_nothing_of_the_run() {
    let worker = "init; for i in $(seq 3000); do words; done; result; eof\n";
    let mut results = Vec::new();
    for how in ["no display", "nobody reads", "the reader is gone"] {
        let scene = Scene::new(&json!({"claude": worker}));
        let mut args = vec!["run", "--max-steps", "2", "repo"];
        if how != "no display" {
            args.insert(1, "--follow");
        }
        let (reader, writer) = std::io::pipe().unwrap();
        let reader = (how != "the reader is gone").then_some(reader);
        let mut child = scene.start_with(&args, writer.into());
        let code = child.wait().unwrap().code();
        drop(reader);
        let jobs = fs::read_dir(scene.path("rt/jobs")).unwrap();
        let jobs = jobs
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file());
        let mut ends: Vec<Json> = jobs
            .map(|path| serde_json::from_slice::<Json>(&fs::read(path).unwrap()).unwrap())
            .map(|job| json!([job["status"], job["worker_outcome"], job["event_seq"]]))
            .collect();
        ends.sort_by_key(Json::to_string);
        results.push((code, scene.events(), ends));
    }
    assert_eq!(results[0].0, Some(16));
    assert_eq!(results[0].2.len(), 2);
    assert_eq!(results[1], results[0]);
    assert_eq!(results[2], results[0]);
}

fn a_time_that_no_float_can_hold_is_no_limit() {
    let scene = Scene::new(&json!({"claude": "sleep 2; turn; eof\n"}));
    let time = "9".repeat(400);
    let done = scene.start(&["--timeout", &time, "step", "repo"]);
    let done = done.wait_with_output().unwrap();
    assert_eq!(done.status.code(), Some(0), "{}", err(&done));
    let job = fs::read_to_string(scene.new_record("jobs", &[])).unwrap();
    assert!(job.contains("\"status\": \"FINISHED\""), "{job}");
}

/// The Controller keeps the lock of its caller. Neither a worker nor a Git has it open, under any number.
fn no_program_gets_a_file_that_the_caller_left_open() {
    let look = |name: &str| format!("ls -l /proc/$$/fd >> \"$(dirname \"$0\")/{name}\"");
    let worker = format!("{}; turn; eof\n", look("of-worker"));
    let scene = Scene::new(&json!({"claude": worker}));
    let git = sh("command -v git").output().unwrap().stdout;
    let git = String::from_utf8(git).unwrap();
    let script = format!(
        "#!/bin/sh\n{}\nexec {} \"$@\"\n",
        look("of-git"),
        git.trim()
    );
    let made = sh("cat > \"$0\" && chmod +x \"$0\"")
        .arg(scene.path("bin/git"))
        .stdin(Stdio::piped())
        .spawn();
    let mut made = made.unwrap();
    made.stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    assert!(made.wait().unwrap().success());

    let lock = "exec 9> callers-lock && flock -n 9 && exec \"$0\" \"$@\"";
    let mut program = sh(lock);
    program.arg(scene.installed());
    let child = scene.start_as(program, &["step", "repo"], Stdio::piped());
    let done = child.wait_with_output().unwrap();
    for name in ["work/of-worker", "bin/of-git"] {
        let files = fs::read_to_string(scene.path(name));
        let files = files.unwrap_or_else(|_| panic!("{name}: {}", err(&done)));
        assert!(files.contains(" 0 -> "), "{name}: {files}");
        assert!(!files.contains("callers-lock"), "{name}: {files}");
    }
}
