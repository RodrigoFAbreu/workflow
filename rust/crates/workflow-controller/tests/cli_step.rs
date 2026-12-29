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
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};
use workflow_controller::claude_build::{file_digest, record_verified};
use workflow_controller::review::DEFAULT_BRIEF;
use workflow_core::sys_access::pipe_fill;
use workflow_platform::process::start_launcher_if_asked;

use namespace::*;

const TESTS: &[(&str, fn())] = tests![
    a_newer_program_ends_a_run_between_two_steps,
    a_newer_program_ends_the_pause_of_a_run,
    another_program_of_the_same_generation_changes_nothing,
    an_older_program_is_refused,
    a_review_that_meets_its_limit_ends_with_35,
    a_review_whose_scripts_go_before_the_start_ends_with_20,
    a_tester_gets_stand_ins_that_run_as_the_stored_copy,
    a_display_that_nobody_reads_changes_nothing_of_the_run,
    the_display_of_a_step_ends_with_its_exit_code,
    an_error_is_told_although_nobody_read_the_display,
    the_brief_of_the_user_is_in_the_prompt_and_that_of_the_branch_is_not,
    the_settings_say_how_long_a_step_and_a_resume_wait_for_what_a_worker_left,
    a_time_that_no_float_can_hold_is_no_limit,
    a_step_with_too_few_open_files_is_refused,
    no_program_gets_a_file_that_the_caller_left_open,
    a_hook_of_another_repository_starts_a_step_and_its_programs_see_the_target,
    the_work_of_a_worker_lands_in_the_target,
    a_commit_whose_hook_starts_a_step_is_made,
    the_plan_of_a_step_names_the_git_variables_that_a_worker_gets,
    a_worker_goes_on_in_the_target_under_another_controller,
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
        self.surround(&mut program)
            .args(["--runtime-dir", "rt"])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .unwrap()
    }

    /// The folder and the environment of a command.
    fn surround<'a>(&self, program: &'a mut Command) -> &'a mut Command {
        let path = std::env::var("PATH").unwrap();
        program
            .current_dir(self.path(""))
            .own_home(self.path("home"))
            .env("PATH", format!("{}:{path}", self.path("bin").display()))
            .env("TMPDIR", self.path("tmp"))
            .env("WORKFLOW_CONTROLLER_TEST_HOOKS", "1")
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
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

    /// The names of the events in the log of the only run. They are numbered from 1 on.
    fn events(&self) -> Vec<String> {
        let log = self.new_record("runs", &[]).with_extension("");
        let log = fs::read_to_string(log.join("events.jsonl")).unwrap();
        let log = log.lines().zip(1..);
        log.map(|(line, number)| {
            let event: Json = serde_json::from_str(line).unwrap();
            assert_eq!(event["seq"], number, "{event}");
            event["event"].as_str().unwrap().to_owned()
        })
        .collect()
    }

    /// Replaces the installed program by version 1.35.3 of `generation`, as an update does.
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
        let block = bytes[..place]
            .windows(9)
            .rposition(|found| found == b"{\"build\":");
        let block = &mut bytes[block.unwrap()..place];
        for at in 0..block.len() - 6 {
            if &block[at..at + 6] == b"1.35.3" {
                block[at + 5] = b'3';
            }
        }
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
    let failed = json!({"base": "completed", "set": {"status": "FAILED"}});
    let scene = Scene::new(&json!({"flow": gate(), "claude": "exit 0\n", "records": {
        "c23d-b": ended, "c23d-a": failed, "c23d-plan": {"base": "planned"}, "c23d-open": {"base": "launched"}}}));
    // The list of the jobs comes from their records alone: it opens no log.
    let pipes = "for job in c23d-a c23d-open; do mkdir -p rt/jobs/$job && mkfifo rt/jobs/$job/events.jsonl \
                 rt/jobs/$job/decision.json rt/jobs/$job/worker.stdout || exit 1; done";
    let made = sh(pipes).current_dir(scene.path("")).status();
    assert!(made.unwrap().success());
    let done = scene.updated_run("2");
    assert_eq!(done.status.code(), Some(50), "{}", err(&done));
    assert_eq!((err(&done).as_str(), done.stdout.len()), ("", 0));
    let record = scene.json("rt/handoff.json");
    let commit = &scene.json("rt/identity.json")["source_commit"];
    assert!(commit.is_string(), "{commit}");
    let side = |generation, version| json!({"generation": generation, "commit": commit, "version": version});
    assert_eq!(record["running"], side(1, "1.35.3"));
    assert_eq!(record["approved"], side(2, "1.35.3"));
    let installed = scene.installed();
    assert_eq!(record["source_root"], installed.to_str().unwrap());
    assert_eq!(record["jobs_complete"], json!(["c23d-a", "c23d-b"]));
    assert_eq!(record["jobs_open"], json!(["c23d-open", "c23d-plan"]));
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
    let record = scene.json("rt/handoff.json");
    assert_eq!(
        [&record["jobs_complete"], &record["jobs_open"]],
        [&json!([]); 2]
    );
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

/// The Workflow answers once more just before the reviewer starts, when the job is recorded.
fn a_review_whose_scripts_go_before_the_start_ends_with_20() {
    without_system_layers();
    let phase = "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW";
    let gate = ("14", "awaiting_external_review");
    let mut flow = external("plan.review.external", "plan_review_verdict", phase, gate);
    flow["next-action"][0]["sh"] =
        json!("! ls rt/jobs/*.json >&2 || rm -f repo/scripts/workflow_protocol.py");
    let scene = Scene::new(&json!({
        "flow": flow, "claude": "exit 0\n", "codex": "exit 1\n", "files": {
            (STATE): state(phase), (SETTINGS): {"reviewer": {"harness": "codex"}},
            "repo/docs/bundle/MANIFEST.md": BUNDLE, "repo/docs/feedback/plan.md": "none\n",
            "home/.codex/auth.json": "{\"tokens\": {\"refresh_token\": \"t\"}}"}}));
    let done = scene.start(&["step", "repo"]).wait_with_output().unwrap();
    let record = fs::read_to_string(scene.new_record("jobs", &[])).unwrap();
    assert_eq!(done.status.code(), Some(20), "{} {record}", err(&done));
    let record: Json = serde_json::from_str(&record).unwrap();
    let message = &record["reconciliation_evidence"]["message"];
    let message = message.as_str().unwrap();
    assert!(
        message.ends_with("the step does not go on"),
        "{message}: {}",
        err(&done)
    );
}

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
    // `explain` foretells the test and starts nothing; the step then does what it said.
    let told = scene
        .start(&["explain", "repo"])
        .wait_with_output()
        .unwrap();
    let told = String::from_utf8(told.stdout).unwrap();
    assert!(
        told.contains("functional review: the next step runs the tester on head ")
            && told.contains("flows flow-1"),
        "{told}"
    );
    let jobs = fs::read_dir(scene.path("rt/jobs")).map_or(0, |jobs| jobs.count());
    assert!(jobs == 0 && !scene.path("said").exists(), "{jobs} jobs");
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

/// A worker waits until the test says so.
const GO: &str = "until [ -e \"$here/go\" ]; do sleep 0.05; done";

/// `StepFollowTest`, and the heartbeat of `SettingsWiringTest`
fn the_display_of_a_step_ends_with_its_exit_code() {
    let tool = json!({"type": "assistant", "session_id": "s", "parent_tool_use_id": null,
        "timestamp": "2026-01-02T03:04:06.000Z", "message": {"role": "assistant", "content": [
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "true"}}]}});
    let scene = Scene::new(&json!({
        "claude": format!("init; say '{tool}'; {GO}; words; result; eof\n"),
        "files": {(SETTINGS): {"follow": {"heartbeat_seconds": 1}}}}));
    let told = scene.path("told");
    let child = scene.start_with(
        &["step", "--follow", "repo"],
        fs::File::create(&told).unwrap().into(),
    );
    let begun = Instant::now();
    until(|| fs::read_to_string(&told).unwrap().contains("last event "));
    // Without the setting the first one comes after 30 seconds.
    assert!(begun.elapsed() < Duration::from_secs(20));
    fs::write(scene.path("work/go"), "").unwrap();
    let done = child.wait_with_output().unwrap();
    let told = fs::read_to_string(&told).unwrap();
    assert_eq!(
        (done.status.code(), done.stdout.len()),
        (Some(0), 0),
        "{told}"
    );
    assert!(told.contains("worker session s"), "{told}");
    assert!(told.contains("tool Bash: true"), "{told}");
    let last = told.lines().last().unwrap();
    assert!(last.ends_with("run ended: exit 0"), "{told}");
}

/// `RendererFailureTest.test_a_stalled_stderr_still_carries_a_controller_error_line`
fn an_error_is_told_although_nobody_read_the_display() {
    // The second job makes the state unreadable, once the display has filled the pipe.
    let worker = format!(
        "init; for i in $(seq 3000); do words; done; [ $n = 1 ] || {{ {GO}
         echo '{{' > \"$here/../repo/docs/ai-workflow/WORKFLOW_STATE.json\"; }}; result; eof\n"
    );
    let mut results = Vec::new();
    for follow in [false, true] {
        let scene = Scene::new(&json!({"claude": worker}));
        let mut args = vec!["run", "--max-steps", "3", "repo"];
        if follow {
            args.insert(1, "--follow");
        }
        let (mut reader, writer) = std::io::pipe().unwrap();
        let filled = writer.try_clone().unwrap();
        let mut child = scene.start_with(&args, writer.into());
        let count = scene.path("work/n");
        until(|| fs::read_to_string(&count).is_ok_and(|n| n.trim() == "2"));
        if follow {
            until(|| pipe_fill(&filled).unwrap().1 > 32 * 1024);
        }
        drop(filled);
        fs::write(scene.path("work/go"), "").unwrap();
        let code = child.wait().unwrap().code();
        let mut told = Vec::new();
        reader.read_to_end(&mut told).unwrap();
        let told = String::from_utf8_lossy(&told).into_owned();
        let errors: Vec<_> = told.match_indices("\nerror: ").collect();
        if follow {
            assert_eq!(errors.len(), 1, "{told}");
            assert!(errors[0].0 > 32 * 1024, "the pipe was empty: {told}");
        }
        assert!(told.contains("is not valid JSON"), "{told}");
        results.push((code, scene.events()));
    }
    assert_eq!(results[0].0, Some(20));
    assert_eq!(results[1], results[0]);
}

/// `CliTest` of `test_review_job.py`: the two tests of the brief that read the prompt
fn the_brief_of_the_user_is_in_the_prompt_and_that_of_the_branch_is_not() {
    without_system_layers();
    let brief = json!({"reviewer": {"harness": "codex", "brief": "Only report crashes."}});
    let phase = "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW";
    let (inside, copy) = ("repo/.git/s.json", "rt/reviews/c23d-old/s.json");
    for (place, by_environment) in [
        (SETTINGS, false),
        (inside, false),
        (inside, true),
        (copy, false),
        (copy, true),
    ] {
        let scene = Scene::new(&json!({
            "flow": external("plan.review.external", "plan_review_verdict", phase,
                             ("14", "awaiting_external_review")),
            "claude": "exit 0\n", "codex": "exit 1\n", "files": {
                (STATE): state(phase), (place): brief,
                "repo/docs/bundle/MANIFEST.md": BUNDLE, "repo/docs/feedback/plan.md": "none\n",
                "home/.codex/auth.json": "{\"tokens\": {\"refresh_token\": \"t\"}}"}}));
        let mut program = Command::new(scene.installed());
        if by_environment {
            program.env("WORKFLOW_CONTROLLER_SETTINGS", scene.path(place));
        } else {
            program.arg("--settings").arg(scene.path(place));
        }
        let child = scene.start_as(program, &["step", "repo"], Stdio::piped());
        let done = child.wait_with_output().unwrap();
        let prompt = fs::read_to_string(scene.path("bin/prompt.1"));
        let prompt = prompt.unwrap_or_else(|_| panic!("{place}: {}", err(&done)));
        let is_used = place == SETTINGS;
        assert_eq!(prompt.contains("Only report crashes."), is_used, "{place}");
        assert_eq!(prompt.contains(DEFAULT_BRIEF), !is_used, "{place}");
        let warnings = err(&done).matches("reviewer.brief is ignored").count();
        assert_eq!(warnings, usize::from(!is_used), "{}", err(&done));
    }
}

/// `SettingsWiringTest.test_worker_drain_detach_seconds_reaches_step_and_resume`, with the shortest
/// time that the settings take. It waits for a minute, and nothing works meanwhile.
fn the_settings_say_how_long_a_step_and_a_resume_wait_for_what_a_worker_left() {
    let stays = "init; words; sleep 300 > /dev/null 2>&1 < /dev/null & result; eof\n";
    let settings = json!({"worker": {"drain_detach_seconds": 60}});
    let new = || Scene::new(&json!({"claude": stays, "files": {(SETTINGS): settings.clone()}}));
    let (steps, resumes) = (new(), new());

    // This Controller is lost while it waits.
    let mut lost = resumes.start(&["step", "repo"]);
    until(|| {
        let jobs = fs::read_dir(resumes.path("rt/jobs")).into_iter().flatten();
        let mut logs = jobs.map(|entry| entry.unwrap().path().join("events.jsonl"));
        logs.any(|log| fs::read_to_string(log).is_ok_and(|log| log.contains("worker_draining")))
    });
    lost.kill().unwrap();
    lost.wait().unwrap();

    std::thread::scope(|threads| {
        for (scene, command) in [(&steps, "step"), (&resumes, "resume")] {
            threads.spawn(move || {
                let begun = Instant::now();
                let done = scene.start(&[command, "repo"]);
                let done = done.wait_with_output().unwrap();
                let seconds = begun.elapsed().as_secs();
                assert_eq!(done.status.code(), Some(45), "{command}: {}", err(&done));
                assert!((60..150).contains(&seconds), "{command}: {seconds}");
                let told = "still running after 60 s: ";
                assert!(err(&done).contains(told), "{command}: {}", err(&done));
            });
        }
    });
    // The option wins.
    let done = resumes.start(&["resume", "--drain-timeout", "1", "repo"]);
    let done = done.wait_with_output().unwrap();
    assert_eq!(done.status.code(), Some(45));
    let told = "still running after 1 s: ";
    assert!(err(&done).contains(told), "{}", err(&done));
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

/// The first limit that leaves room for a record of the job is still too low for its worker. Which one that
/// is depends on the machine and on the files that this test was started with. No lower limit starts anything.
fn a_step_with_too_few_open_files_is_refused() {
    for limit in 8..64 {
        let scene = Scene::new(&json!({"claude": "turn; eof\n"}));
        let mut limited = sh(&format!("ulimit -n {limit}; exec \"$0\" \"$@\""));
        limited.arg(scene.installed());
        let done = scene.start_as(limited, &["step", "repo"], Stdio::piped());
        let done = done.wait_with_output().unwrap();
        assert!(!scene.path("work/n").exists(), "{limit}: {}", err(&done));
        let recorded = fs::read_dir(scene.path("rt/jobs")).is_ok_and(|mut jobs| {
            jobs.any(|job| job.unwrap().path().extension() == Some("json".as_ref()))
        });
        if !recorded {
            assert!(!done.status.success(), "{limit}: {}", err(&done));
            continue;
        }
        assert_eq!(done.status.code(), Some(20), "{limit}: {}", err(&done));
        let told = "Too many open files";
        assert!(err(&done).contains(told), "{limit}: {}", err(&done));
        let job = scene.new_record("jobs", &[]);
        let job: Json = serde_json::from_slice(&fs::read(job).unwrap()).unwrap();
        assert_eq!(job["status"], "FAILED", "{limit}: {job}");
        assert_eq!(job["worker_process"], Json::Null, "{limit}: {job}");
        return;
    }
    panic!("no limit left a record of the job");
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

// ---- Git variables of the caller ----

const SHIM: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-shim");

const PERSON: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "t"),
    ("GIT_AUTHOR_EMAIL", "t@example.invalid"),
    ("GIT_COMMITTER_NAME", "t"),
    ("GIT_COMMITTER_EMAIL", "t@example.invalid"),
];

/// The commits, the indexes and the files of the repository `other` and its worktree `linked`.
const ALL_OF_OTHER: &str = "git -C other log --all --format='%H %D'
for place in other linked; do git -C $place ls-files -s; git -C $place status --porcelain; done";

/// What a worker does that commits its work.
const COMMITS: &str = "echo work >> src.txt; git add -A && git commit -q -m work || exit 7
turn; eof
";

impl Scene {
    /// Runs a script in the scene, with `git` as a person has it. It gives the output.
    fn script(&self, text: &str) -> Output {
        self.surround(&mut sh(text)).envs(PERSON).output().unwrap()
    }

    fn told(&self, text: &str) -> String {
        let done = self.script(text);
        assert!(done.status.success(), "{text}: {}", err(&done));
        String::from_utf8(done.stdout).unwrap()
    }

    /// The repository `other` with a staged file, and its linked worktree `linked`.
    fn with_other(self) -> Self {
        self.told(
            "git init -q -b main other && cd other && echo b > b.txt && git add b.txt &&
             git commit -q -m other && git worktree add -q -b linked ../linked &&
             echo staged > staged.txt && git add staged.txt",
        );
        self
    }

    /// A command that has these variables besides.
    fn step_with(&self, command: &str, variables: &[(&str, &str)]) -> Child {
        let mut program = Command::new(self.installed());
        program.envs(PERSON);
        let place = |value: &str| self.path(value);
        program.envs(variables.iter().map(|(name, value)| (name, place(value))));
        self.start_as(program, &[command, "repo"], Stdio::piped())
    }

    /// The worker's commit is the last one of the target, holds its files, and left nothing behind.
    fn has_the_work(&self, why: &str) {
        let files = self.told("git -C repo show --format=%s --name-only HEAD");
        assert_eq!(files, "work\n\nsrc.txt\n", "{why}");
        assert_eq!(self.told("git -C repo status --porcelain"), "", "{why}");
    }
}

/// `src.txt` is what a worker commits. `gh`, the Workflow Manager and a command of a policy say in which
/// repository Git works for them.
fn a_hook_of_another_repository_starts_a_step_and_its_programs_see_the_target() {
    let merges = json!([
        [["milestone_branches", "enabled"], true],
        [
            ["milestone_branches", "pull_request", "merge_method"],
            "squash"
        ],
        [["milestone_branches", "pull_request", "auto_merge"], true]
    ]);
    let pull = json!({"number": 12, "url": "https://github.com/owner/name/pull/12", "is_draft": false,
                      "head_oid": "$head"});
    let scene = Scene::new(&json!({
        "claude": "exit 0\n", "policy": merges,
        "binding": {"state": "READY", "accepted_head": "$head", "pr": pull}}))
    .with_other();
    scene.told(
        r#"git clone -q --bare repo origin.git && git -C repo remote add origin ../origin.git || exit
        here=$PWD
        say='echo "$NAME $(git rev-parse --show-toplevel) $(git rev-parse --git-path index)" >> '"$here/seen"
        printf '%s\n' '#!/bin/sh' 'NAME=gh' "$say" "case \$2 in view) cat $here/pull ;; checks) cat $here/checks ;; *) exit 9 ;; esac" > bin/gh
        printf '%s\n' '#!/bin/sh' 'NAME=manager' "$say" > bin/workflow-manager
        printf '%s\n' '#!/bin/sh' 'NAME=policy' "$say" > bin/build
        chmod +x bin/gh bin/workflow-manager bin/build
        echo '[{"name": "ci", "state": "S", "bucket": "pending"}]' > checks
        head=$(git -C repo rev-parse HEAD)
        printf '%s' '{"number": 12, "state": "OPEN", "isDraft": false, "headRefName": "milestone/wi-1", "headRefOid": "'$head'",
            "baseRefName": "main", "isCrossRepository": false, "url": "https://github.com/owner/name/pull/12", "mergedAt": null,
            "mergeCommit": null, "title": "feat: it", "body": "", "mergeStateStatus": "CLEAN"}' > pull"#,
    );
    let root = scene.path("").canonicalize().unwrap();
    let request = json!({"op": "release_txn.call", "args": ["run_command", ["build"], {}, root.join("repo")]});
    fs::write(scene.path("request"), request.to_string()).unwrap();
    let hook = format!(
        "#!/bin/sh\nenv > ../hook\ncd ../repo && {{ ../bin/workflow-controller --runtime-dir ../rt step . ; {SHIM} < ../request; }} > ../out 2>&1\nexit 0\n"
    );
    fs::write(scene.path("hook-text"), hook).unwrap();
    scene.told("cp hook-text other/.git/hooks/pre-commit && chmod +x other/.git/hooks/pre-commit");
    scene.told("cd linked && echo more >> b.txt && git commit -q -a -m more");

    let given = fs::read_to_string(scene.path("hook")).unwrap();
    for name in ["GIT_DIR=", "GIT_INDEX_FILE="] {
        assert!(given.lines().any(|line| line.starts_with(name)), "{given}");
    }
    let out = fs::read_to_string(scene.path("out")).unwrap();
    let seen = fs::read_to_string(scene.path("seen")).unwrap_or_else(|_| panic!("{out}"));
    let repo = root.join("repo");
    for name in ["gh", "manager", "policy"] {
        let of_it: Vec<&str> = seen.lines().filter(|line| line.starts_with(name)).collect();
        assert!(!of_it.is_empty(), "{name}: {out}");
        let want = format!("{name} {} .git/index", repo.display());
        assert!(of_it.iter().all(|line| *line == want), "{seen}");
    }
}

fn the_work_of_a_worker_lands_in_the_target() {
    let settings: [&[(&str, &str)]; 4] = [
        &[("GIT_DIR", "other/.git")],
        &[("GIT_WORK_TREE", "other")],
        &[("GIT_DIR", "other/.git"), ("GIT_WORK_TREE", "other")],
        &[("GIT_INDEX_FILE", "other/.git/index")],
    ];
    for variables in settings {
        let scene = Scene::new(&json!({"claude": COMMITS})).with_other();
        let before = scene.told(ALL_OF_OTHER);
        let done = scene.step_with("step", variables).wait_with_output();
        let done = done.unwrap();
        assert_eq!(done.status.code(), Some(0), "{variables:?} {}", err(&done));
        scene.has_the_work(&format!("{variables:?}"));
        assert_eq!(scene.told(ALL_OF_OTHER), before, "{variables:?}");
    }
}

fn a_commit_whose_hook_starts_a_step_is_made() {
    for place in ["other", "linked"] {
        let scene = Scene::new(&json!({"claude": COMMITS})).with_other();
        fs::write(
            scene.path("hook-text"),
            "#!/bin/sh\nenv > ../hook\ncd ../repo && ../bin/workflow-controller --runtime-dir ../rt step . > ../out 2>&1\necho $? >> ../code\n",
        )
        .unwrap();
        scene.told(
            "cp hook-text other/.git/hooks/pre-commit && chmod +x other/.git/hooks/pre-commit",
        );
        let commit = format!("cd {place} && echo more >> b.txt && git commit -q -a -m more");
        let done = scene.script(&commit);
        let out = fs::read_to_string(scene.path("out")).unwrap_or_default();
        assert!(done.status.success(), "{place}: {} {out}", err(&done));
        let given = fs::read_to_string(scene.path("hook")).unwrap();
        assert!(given.contains("GIT_INDEX_FILE="), "{given}");
        assert_eq!(given.contains("GIT_DIR="), place == "linked", "{given}");
        assert_eq!(
            fs::read_to_string(scene.path("code")).unwrap(),
            "0\n",
            "{out}"
        );
        scene.has_the_work(place);
        let made = scene.told(&format!("git -C {place} show --format=%s --name-only HEAD"));
        let staged = if place == "other" { "staged.txt\n" } else { "" };
        assert_eq!(made, format!("more\n\nb.txt\n{staged}"), "{out}");
        assert_eq!(
            scene.told(&format!("git -C {place} status --porcelain")),
            ""
        );
    }
}

fn the_plan_of_a_step_names_the_git_variables_that_a_worker_gets() {
    let names = [
        "GIT_DIR",
        "GIT_EDITOR",
        "GIT_EXEC_PATH",
        "GIT_PAGER",
        "GIT_SSH_COMMAND",
        "GIT_TRACE",
    ];
    let scene = Scene::new(&json!({"claude": "env > \"$here/env\"; turn; eof\n"}));
    let script = "scripts/workflow_protocol.py";
    let digest = scene.told(&format!("sha256sum repo/{script} | cut -d' ' -f1"));
    let root = scene.path("").canonicalize().unwrap();
    let environment: serde_json::Map<_, _> = names
        .iter()
        .map(|name| (name.to_string(), json!("0")))
        .collect();
    let given = json!({
        "root": root.join("repo"), "runtime_root": root.join("rt"), "workflow_version": "2.12.0",
        "digests": {script: digest.trim()}, "work_item_id": null, "preflight": {"proceed": {}},
        "preflight_events": [], "mode": "auto", "mode_source": "default", "permission_mode": "auto",
        "claude_bin": null, "codex_bin": root.join("bin/codex"), "job_id": "plan-names",
        "environment": environment});
    let request = json!({"op": "jobplan.call", "args": [given], "kwargs": {}});
    fs::write(scene.path("request"), request.to_string()).unwrap();
    let plan = scene.told(&format!("{SHIM} < request"));
    let named = names
        .iter()
        .filter(|name| plan.contains(&format!("\"{name}\"")));

    let done = scene.step_with("step", &names.map(|name| (name, "0")));
    let done = done.wait_with_output().unwrap();
    assert_eq!(done.status.code(), Some(0), "{}", err(&done));
    let env = fs::read_to_string(scene.path("work/env")).unwrap();
    let got = names
        .iter()
        .filter(|name| env.contains(&format!("\n{name}=")));
    let got: Vec<_> = got.collect();
    assert_eq!(
        got,
        [&"GIT_EDITOR", &"GIT_PAGER", &"GIT_SSH_COMMAND"],
        "{env}"
    );
    assert_eq!(named.collect::<Vec<_>>(), got, "{plan}");
}

/// The first Controller is lost while its worker runs. Nothing that it started has the variables, and the
/// Controller that goes on with the job has others.
fn a_worker_goes_on_in_the_target_under_another_controller() {
    let waits = format!("init; touch \"$here/ready\"; {GO}\n{COMMITS}");
    let scene = Scene::new(&json!({"claude": waits})).with_other();
    let before = scene.told(ALL_OF_OTHER);
    let variables = [("GIT_DIR", "other/.git"), ("GIT_WORK_TREE", "other")];
    let mut lost = scene.step_with("step", &variables);
    let log = |name: &str| {
        let jobs = fs::read_dir(scene.path("rt/jobs")).into_iter().flatten();
        let mut logs = jobs.map(|entry| entry.unwrap().path().join("events.jsonl"));
        logs.any(|log| fs::read_to_string(log).is_ok_and(|log| log.contains(name)))
    };
    until(|| scene.path("work/ready").exists() && log("worker_running"));
    lost.kill().unwrap();
    lost.wait().unwrap();
    let mut left = 0;
    for entry in fs::read_dir(proc()).unwrap() {
        let entry = entry.unwrap().path();
        let Ok(environ) = fs::read(entry.join("environ")) else {
            continue;
        };
        let is_ours = |line: &[u8]| line.starts_with(b"WORKFLOW_CONTROLLER_OWNERSHIP=");
        let mut lines = environ.split(|byte| *byte == 0);
        left += usize::from(lines.clone().any(is_ours));
        let named =
            lines.any(|line| line.starts_with(b"GIT_DIR=") || line.starts_with(b"GIT_WORK_TREE="));
        assert!(!named, "{entry:?}");
    }
    assert!(left > 0);

    let variables = [
        ("GIT_INDEX_FILE", "other/.git/index"),
        ("GIT_DIR", "other/.git"),
    ];
    let resumed = scene.step_with("resume", &variables);
    // It watches the worker once it holds the lock of the job.
    until(|| {
        let mut free = sh("flock -n rt/jobs/*/supervisor.lock true");
        let free = free.current_dir(scene.path("")).status().unwrap();
        !free.success()
    });
    fs::write(scene.path("work/go"), "").unwrap();
    let done = resumed.wait_with_output().unwrap();
    assert_eq!(done.status.code(), Some(0), "{}", err(&done));
    scene.has_the_work(&err(&done));
    assert_eq!(scene.told(ALL_OF_OTHER), before);
}
