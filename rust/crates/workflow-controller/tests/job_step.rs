//! A Ctrl-C at each point where a whole step looks for one, and then a later Controller: the budget
//! loses no reservation and charges none twice, no worker runs that no record names, none starts twice,
//! and the job ends.
//!
//! A step starts real processes, and an end looks through `/proc` for a tag, so each test runs in a PID
//! namespace of its own (`tests/namespace`). The scenes are those of the parity cases; no test starts a
//! real Claude or Codex.

#[macro_use]
mod namespace;
mod own_home;

use own_home::OwnHome;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Mutex;

use serde_json::{json, Value as Json};

use namespace::Dir;

const TESTS: namespace::Tests = tests![
    a_worker_of_claude,
    a_worker_that_does_not_start,
    a_worker_of_codex,
    a_worker_whose_changes_are_carried,
    the_states_of_a_worker_are_told_in_order,
];

fn main() -> ExitCode {
    namespace::main(TESTS)
}

const SHIM: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-shim");
const TOKEN: &str = "0123456789abcdef";
/// Every so many checks one is tried whatever the state is.
const STRIDE: u32 = 24;
const THREADS: usize = 6;

/// Makes the scene of one run of a case. It prints what a side is asked, and the variables that it needs.
const BUILD: &str = r#"
import json, os, sys
from pathlib import Path
adapters, root, case, note = sys.argv[1:]
sys.path.insert(0, adapters)
import job_step_wrappers as steps
spec = json.loads(Path(adapters, f"../cases/{case}/input/scene.json").read_text("utf-8"))
run = next(run for run in spec["runs"] if run["note"] == note)
before = dict(os.environ)
scene = steps.Scene(Path(root), spec["common"], run, [])
request, env = scene.request(None, {})
changed = {key: value for key, value in env.items() if before.get(key) != value}
print(json.dumps({"request": request, "env": changed, "job": scene.names["$job"]}))
"#;

struct Scene {
    folder: Dir,
    request: Json,
    env: BTreeMap<String, String>,
    job: String,
}

/// What a call of the Controller gave, and what is on disk then.
struct Left {
    is_met: bool,
    is_asked: bool,
    state: String,
    name: String,
}

fn quiet(command: &mut Command) -> &mut Command {
    for role in ["AUTHOR", "COMMITTER"] {
        command.env(format!("GIT_{role}_NAME"), "Test");
        command.env(format!("GIT_{role}_EMAIL"), "test@example.invalid");
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
}

impl Scene {
    fn new(case: &str, note: &str) -> Self {
        let folder = Dir::new();
        let adapters = Path::new(env!("CARGO_MANIFEST_DIR"));
        let adapters = adapters.join("../../parity/components/controller/adapters");
        let mut python = Command::new("python3");
        let python = python.args(["-B", "-c", BUILD]).arg(adapters);
        let python = python.arg(folder.0.join("scene")).args([case, note]);
        let made = quiet(python).own_home(&folder.0).output().unwrap();
        let problem = String::from_utf8_lossy(&made.stderr);
        assert!(made.status.success(), "{problem}");
        let made: Json = serde_json::from_slice(&made.stdout).unwrap();
        let scene = Scene {
            request: made["request"].clone(),
            env: serde_json::from_value(made["env"].clone()).unwrap(),
            job: made["job"].as_str().unwrap().to_owned(),
            folder,
        };
        scene.shell("cp -a ../scene ../kept");
        scene
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.0.join("scene").join(name)
    }

    fn shell(&self, script: &str) -> String {
        let mut shell = namespace::sh(script);
        let done = quiet(&mut shell).current_dir(self.path(""));
        String::from_utf8_lossy(&done.output().unwrap().stdout).into_owned()
    }

    /// Puts back what [`Scene::new`] made. What a run before left ends first.
    fn renew(&self) {
        self.end();
        let script = "rm -rf scene && cp -a kept scene";
        let done = namespace::sh(script).current_dir(&self.folder.0).status();
        assert!(done.unwrap().success());
    }

    /// The processes that belong to a job of this scene: they have its random id.
    fn processes(&self) -> Vec<i32> {
        let mut found = Vec::new();
        for entry in fs::read_dir("/proc").unwrap().flatten() {
            let name = entry.file_name();
            let Some(pid) = name.to_str().and_then(|name| name.parse().ok()) else {
                continue;
            };
            let read = |name| fs::read(entry.path().join(name)).unwrap_or_default();
            let words = [read("environ"), read("cmdline")].concat();
            let id = self.job.as_bytes();
            if words.windows(id.len()).any(|part| part == id) && namespace::runs(pid) {
                found.push(pid);
            }
        }
        found
    }

    fn end(&self) {
        for pid in self.processes() {
            let _ = namespace::sh(&format!("kill -KILL {pid}")).status();
        }
    }

    /// Runs a Controller with these changes to what it is given.
    fn call(&self, changes: &Json) -> Vec<Json> {
        let mut request = self.request.clone();
        for (key, value) in changes.as_object().unwrap() {
            request["args"][0][key] = value.clone();
        }
        let mut side = Command::new(SHIM);
        let side = quiet(&mut side)
            .current_dir(self.path(""))
            .envs(&self.env)
            .own_home(&self.folder.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut side = side.spawn().unwrap();
        fs::write(self.path("work/side"), side.id().to_string()).unwrap();
        let mut stdin = side.stdin.take().unwrap();
        stdin.write_all(request.to_string().as_bytes()).unwrap();
        drop(stdin);
        let done = side.wait_with_output().unwrap();
        let (said, errors) = (
            String::from_utf8_lossy(&done.stdout),
            String::from_utf8_lossy(&done.stderr),
        );
        let answers = said.strip_prefix("#json\n");
        let answers = answers.unwrap_or_else(|| panic!("{}: {said} {errors}", done.status));
        serde_json::from_str(answers).unwrap()
    }

    fn json(&self, name: &str) -> Json {
        let text = fs::read_to_string(self.path(name)).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or(Json::Null)
    }

    fn record(&self) -> Json {
        self.json(&format!("rt/jobs/{}.json", self.job))
    }

    fn is_reserved(&self) -> bool {
        !self.json("rt/usage.json")["reservations"][TOKEN].is_null()
    }

    /// The step, with a Ctrl-C at the check `point`.
    fn step(&self, point: u32) -> Left {
        self.renew();
        let answers = self.call(&json!({"ctrl_c_at": point}));
        let told = answers[0]["answer"].to_string();
        let is_met = told.contains("KeyboardInterrupt");
        assert!(is_met || answers[0]["answer"]["ok"].is_object(), "{told}");
        Left {
            is_met,
            is_asked: !answers[0]["asked"].as_array().unwrap().is_empty(),
            state: self.state(),
            name: self.name(),
        }
    }

    /// What tells the states apart that a Ctrl-C can leave, without what differs from run to run.
    fn state(&self) -> String {
        let record = self.record();
        let block = |key: &str| {
            let block = &record[key];
            let known = ["stage", "landing", "launched", "clone"];
            known.map(|key| (block[key]["outcome"].clone(), block[key].is_null()))
        };
        let budget = self.json("rt/usage.json");
        let look = "ls -A rt/jobs rt/worker rt/worker/* rt/reviews 2>/dev/null
            git -C repo status --porcelain; git -C repo log --format=%s | wc -l; git -C repo for-each-ref | wc -l";
        format!(
            "{} {} {} {:?} {:?} {:?} {} {} {}",
            record["status"],
            record["worker_process"].is_null(),
            record["worker_state"]["state"],
            block("codex_worker"),
            [&record["codex_carry"], &record["codex_review"]].map(|block| block["stage"].clone()),
            record["usage"]["accounting"],
            self.is_reserved(),
            budget["ledger"].as_array().map_or(0, Vec::len),
            self.shell(look)
        )
        .replace(&self.job, "JOB")
    }

    /// The status of the record, the state of its worker, the stage of a carry and the outcome of a landing,
    /// as far as the record has them.
    fn name(&self) -> String {
        let record = self.record();
        let words = [
            &record["status"],
            &record["worker_state"]["state"],
            &record["codex_carry"]["stage"],
            &record["codex_worker"]["landing"]["outcome"],
        ];
        let words: Vec<&str> = words.iter().filter_map(|word| word.as_str()).collect();
        words.join(" ")
    }

    /// The record on disk tells enough for a later Controller.
    fn assert_told(&self, point: u32, left: &Left) {
        let record = self.record();
        let has_budget = !self.request["args"][0]["gate"].is_null();
        let status = record["status"].as_str().unwrap_or("none");
        match status {
            // Nothing could account for it later, so it was given back.
            "none" => {
                assert!(left.is_met, "{point}");
                assert_eq!(self.is_reserved(), has_budget && !left.is_asked, "{point}");
                assert_eq!(self.processes(), [0; 0], "{point}");
            }
            "PLANNED" | "LAUNCHED" | "COMPLETED" => {
                assert!(left.is_met, "{point}: {status}");
                assert_eq!(self.is_reserved(), has_budget, "{point}: {status}");
            }
            _ => assert!(
                left.is_met || !self.is_reserved(),
                "{point}: {status} keeps its reservation"
            ),
        }
        if record["worker_process"].is_null() {
            assert_eq!(self.processes(), [0; 0], "{point}: {status}");
        }
    }

    /// Lets later Controllers go on, and looks at the end of the job.
    fn recover(&self, point: u32, calls: &Json) {
        let later = [format!("{}-2", self.job), format!("{}-3", self.job)];
        let has_budget = !self.request["args"][0]["gate"].is_null();
        let gate = has_budget.then(|| json!({"token": null}));
        let answers = self.call(&json!({
            "calls": calls, "job_ids": later, "gate": gate, "run": null, "admit": null,
            "routes": null}));
        for answer in &answers {
            let answer = &answer["answer"];
            let is_done = answer.get("ok").is_some() || answer.get("decision").is_some();
            assert!(is_done, "{point}: {answer}");
        }
        let record = self.record();
        let status = record["status"].as_str().unwrap_or("none");
        let open = ["PLANNED", "LAUNCHED", "COMPLETED"];
        assert!(!open.contains(&status), "{point}: {status}");
        assert_eq!(self.processes(), [0; 0], "{point}: {status}");
        if status != "none" {
            assert!(!self.is_reserved(), "{point}: {status}");
        }
        let budget = self.json("rt/usage.json");
        let charges = budget["ledger"].as_array().map_or(0, Vec::len);
        assert!(charges <= 1, "{point}: {charges} charges");
        assert_eq!(self.starts(), usize::from(self.was_started()), "{point}");
    }

    /// Whether the events say that the worker of the first job was started.
    fn was_started(&self) -> bool {
        let events = self.path(&format!("rt/jobs/{}/events.jsonl", self.job));
        let events = fs::read_to_string(events).unwrap_or_default();
        events.contains("worker_spawned")
    }

    /// How often it was started. Each worker writes its tag down when it starts, unless it ended before.
    fn starts(&self) -> usize {
        let log = fs::read_to_string(self.path("work/log")).unwrap_or_default();
        let tag = format!(":{}", self.job);
        let of_claude = log.lines().filter(|line| line.starts_with("tag "));
        let counted = of_claude.filter(|line| line.ends_with(&tag)).count();
        // A worker of Codex tells it nowhere, and one can end before its first line.
        counted.max(usize::from(self.was_started()))
    }
}

/// Runs the step with a Ctrl-C at every [`STRIDE`]th of its checks until one is not met any more, and then
/// between each two of them that left another state, by halves. From each state later Controllers make
/// `calls` once. The names of these states must be `expected`, and nothing else but [`BRIEF`].
///
/// Each step of a job adds to what is on disk, so two checks with the same state have nothing between
/// them. The checks while a worker is waited for are not the same number each time.
fn at_each_change(case: &str, note: &str, calls: &Json, expected: &[&str]) {
    let resumed = Mutex::new(HashSet::new());
    let names = Mutex::new(BTreeSet::new());
    let scenes: Vec<Mutex<Option<Scene>>> = (0..THREADS).map(|_| Mutex::default()).collect();
    let search = || {
        let found = Mutex::new(BTreeMap::new());
        let mut points: Vec<u32> = (0..THREADS as u32).map(|n| n * STRIDE + 1).rev().collect();
        while !points.is_empty() {
            let left = Mutex::new(points);
            std::thread::scope(|scope| {
                for scene in &scenes {
                    scope.spawn(|| {
                        let mut scene = scene.lock().unwrap();
                        let scene = scene.get_or_insert_with(|| Scene::new(case, note));
                        let next = || left.lock().unwrap().pop();
                        while let Some(point) = next() {
                            let told = scene.step(point);
                            scene.assert_told(point, &told);
                            if told.is_met && resumed.lock().unwrap().insert(told.state.clone()) {
                                scene.recover(point, calls);
                            }
                            if told.is_met {
                                names.lock().unwrap().insert(told.name);
                            }
                            let known = (told.is_met, told.state);
                            found.lock().unwrap().insert(point, known);
                        }
                    });
                }
            });
            let found = found.lock().unwrap();
            let (last, (is_met, _)) = found.last_key_value().unwrap();
            points = match is_met {
                true => (1..=THREADS as u32)
                    .map(|n| last + n * STRIDE)
                    .rev()
                    .collect(),
                false => {
                    let pairs = found.iter().zip(found.iter().skip(1));
                    let open =
                        pairs.filter(|((low, was), (high, is))| was != is && *high - *low > 1);
                    open.map(|((low, _), (high, _))| (low + high) / 2).collect()
                }
            };
        }
    };
    let expected: BTreeSet<String> = expected.iter().map(|name| (*name).to_owned()).collect();
    // On a busy machine one search can miss a state. One that the step never has is not found by more of them.
    for _ in 0..3 {
        search();
        if names.lock().unwrap().is_superset(&expected) {
            break;
        }
    }
    let mut names = names.into_inner().unwrap();
    names.retain(|name| !BRIEF.iter().any(|brief| name.starts_with(brief)));
    assert_eq!(names, expected);
}

/// States that a worker can pass so quickly that no check falls into them.
const BRIEF: [&str; 2] = ["LAUNCHED ENDING", "LAUNCHED DRAINING"];

fn a_worker_of_claude() {
    let calls = json!([["resume"], ["step"]]);
    let note = "the worker tells its readings";
    let expected = [
        "",
        "LAUNCHED STARTING",
        "LAUNCHED RUNNING",
        "COMPLETED ENDED",
    ];
    at_each_change("c21m-step-budget", note, &calls, &expected);
}

fn a_worker_that_does_not_start() {
    let calls = json!([["resume"], ["resume"]]);
    let note = "the worker is not started: the answer changed";
    let expected = ["", "LAUNCHED STARTING"];
    at_each_change("c21m-step-budget", note, &calls, &expected);
}

fn a_worker_of_codex() {
    let calls = json!([["resume"], ["step"]]);
    let expected = [
        "",
        "LAUNCHED STARTING",
        "COMPLETED ENDED",
        "COMPLETED ENDED started",
        "COMPLETED ENDED landed",
    ];
    at_each_change("c21m-step-codex", "with a reservation", &calls, &expected);
}

fn a_worker_whose_changes_are_carried() {
    let calls = json!([["resume"], ["resume"]]);
    let expected = [
        "",
        "LAUNCHED STARTING",
        "LAUNCHED STARTING preparing",
        "LAUNCHED STARTING carried_in",
        "COMPLETED ENDED worker_ran",
        "COMPLETED ENDED out",
        "COMPLETED ENDED done",
    ];
    at_each_change(
        "c21m-step-apply-plan",
        "it does its work",
        &calls,
        &expected,
    );
}

/// The parity cases do not show these events, whose times differ from run to run.
fn the_states_of_a_worker_are_told_in_order() {
    let note = "it leaves a process of its own for a moment";
    let scene = Scene::new("c21m-step-claude-ends", note);
    let answers = scene.call(&json!({}));
    assert_eq!(answers[0]["answer"]["ok"]["status"], "FINISHED");
    let events = scene.path(&format!("rt/jobs/{}/events.jsonl", scene.job));
    let events: Vec<Json> = fs::read_to_string(events)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let at = |name: &str| {
        let found = events.iter().position(|event| event["event"] == name);
        found.unwrap_or_else(|| panic!("no {name} in {events:?}"))
    };
    let order = [
        "planned",
        "launched",
        "worker_spawned",
        "worker_running",
        "worker_ending",
        "worker_draining",
        "worker_ended",
        "completed",
        "finished",
    ];
    let places: Vec<usize> = order.iter().map(|name| at(name)).collect();
    assert!(places.is_sorted(), "{places:?} {events:?}");
    let numbers: Vec<u64> = events.iter().filter_map(|e| e["seq"].as_u64()).collect();
    let all: Vec<u64> = (1..=events.len() as u64).collect();
    assert_eq!(numbers, all);
    assert_eq!(scene.record()["worker_state"]["state"], "ENDED");
}
