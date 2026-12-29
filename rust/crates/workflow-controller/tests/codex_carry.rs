//! The carry of a Codex worker where the parity cases cannot reach: a Ctrl-C at each point and what a
//! recovery makes of it, and the agreement of the script set with the protocol's.

mod scratch_repo;

use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use scratch_repo::{git, Folder};
use workflow_controller::codex_carry::{
    carry_in, carry_in_with, check_out, compute, mark_worker_ran, recover, start_block,
    verified_sources, write_out, CarrySet, CarryStop, Outcome, Recovery, Runners,
};
use workflow_controller::codex_worker_sandbox::WorkerLayout;
use workflow_controller::codex_worker_tree::{scrubbed_runner, Prepared};
use workflow_controller::protocol::{managed_digests, NATIVE_EXECUTABLE_KEY};
use workflow_controller::review;
use workflow_controller::value::Value;
use workflow_core::git::GitOutput;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_platform::process::Interrupts;

const ITEM: &str = ".ai-review/wi-1";
const DOCS: &str = "docs/ai-workflow";
const PLAN_ROLE: &str = "apply-plan-review";
const IMPLEMENTATION_ROLE: &str = "apply-implementation-review";
const STATE: &str = r#"{"work_items": {"wi-1": {"plan_path": "docs/ai-workflow/PLAN.md",
"registry_path": "docs/ai-workflow/registry/wi-1-registry.json", "mapping_path": "map.json"}}}"#;

struct Scene {
    _folder: Folder,
    root: PathBuf,
    layout: WorkerLayout,
    set: CarrySet,
    block: Value,
    /// The stages in which the block was stored.
    stored: Vec<String>,
}

impl Scene {
    fn new(role: &str) -> Self {
        let folder = Folder::new();
        let root = folder.path().join("managed");
        let layout = WorkerLayout::new(&folder.path().join("rt"), OsStr::new("job1"));
        let write = |name: &str, text: &str| folder.write(&format!("managed/{name}"), text);
        write(".gitignore", ".ai-review/\n");
        write(&format!("{DOCS}/WORKFLOW_STATE.json"), STATE);
        write(&format!("{DOCS}/PLAN.md"), "plan\n");
        git(&root, &["init", "-q", "--initial-branch=trunk"]);
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", "init"]);
        if role == PLAN_ROLE {
            write(&format!("{DOCS}/PLAN.md"), "revised\n");
            write(&format!("{DOCS}/registry/wi-1-artifacts.json"), "{}\n");
            git(&root, &["add", "-N", DOCS]);
        }
        for name in ["REVIEW_REQUEST.md", "TEST_RESULTS.md", "CONTEXT_FILES.txt"] {
            write(&format!("{ITEM}/plan-inputs/{name}"), "plan input\n");
            write(&format!("{ITEM}/current/{name}"), "current\n");
        }
        let head = git(&root, &["rev-parse", "HEAD"]);
        let set = compute(&root, "wi-1", role, None).unwrap();
        let block = start_block(&set, &head, &head);
        Scene {
            _folder: folder,
            root,
            layout,
            set,
            block,
            stored: Vec::new(),
        }
    }

    fn go_in(&mut self, interrupts: &Interrupts) -> Result<Prepared, CarryStop> {
        let (block, stored) = (&mut self.block, &mut self.stored);
        let mut persist = |block: &Value| store(stored, block);
        carry_in(
            &self.root,
            &self.layout,
            &self.set,
            block,
            &mut persist,
            interrupts,
        )
    }

    /// The worker of an implementation role: it changes three members, and one gets another mode.
    fn work(&mut self) -> Vec<String> {
        let clone = self.go_in(&Interrupts::never()).unwrap().path;
        let changed = ["REVIEW_REQUEST.md", "TEST_RESULTS.md", "CONTEXT_FILES.txt"];
        for name in changed {
            let path = clone.join(ITEM).join("current").join(name);
            fs::write(&path, format!("worker {name}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        changed.map(|name| format!("{ITEM}/current/{name}")).into()
    }

    /// The members of the managed repository that have the worker's content.
    fn arrived(&self, members: &[String]) -> Vec<String> {
        let mut arrived = members.to_vec();
        arrived.retain(|rel| {
            let path = self.root.join(rel);
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            let is_new = fs::read_to_string(&path).unwrap().starts_with("worker ");
            assert_eq!(mode == 0o755, is_new, "{rel} has mode {mode:o}");
            is_new
        });
        arrived
    }

    fn recover(&mut self, interrupts: &Interrupts) -> Result<Recovery, CarryStop> {
        let (block, stored) = (&mut self.block, &mut self.stored);
        let mut persist = |block: &Value| store(stored, block);
        recover(
            &self.root,
            &self.layout,
            &self.set,
            block,
            true,
            &mut persist,
            None,
            || Ok(()),
            interrupts,
        )
    }

    fn stage(&self) -> &str {
        stage(&self.block)
    }

    fn status(&self) -> String {
        git(&self.root, &["status", "--porcelain"])
    }

    /// Whether anything of the clone or the carry's own files is there.
    fn has_clone(&self) -> bool {
        ["tree", "carry"].iter().any(|name| {
            let path = self.layout.base().join(name);
            path.symlink_metadata().is_ok()
        })
    }
}

fn stage(block: &Value) -> &str {
    let Value::Dict(items) = block else {
        panic!("{block:?}");
    };
    match items.iter().find(|(key, _)| key == "stage") {
        Some((_, Value::Str(stage))) => stage,
        other => panic!("{other:?}"),
    }
}

fn store(stored: &mut Vec<String>, block: &Value) -> review::Result<()> {
    stored.push(stage(block).to_owned());
    Ok(())
}

/// A Ctrl-C on the way in ends the carry at each point where it is looked for: no clone stays, and the
/// managed repository is as it was.
#[test]
fn a_ctrl_c_on_the_way_in_leaves_no_clone() {
    let mut after_the_clone = 0;
    for point in 1.. {
        let mut scene = Scene::new(PLAN_ROLE);
        let status = scene.status();
        let ended = scene.go_in(&Interrupts::at_checks(&[point]));
        assert_eq!(scene.status(), status);
        if ended.is_ok() {
            assert_eq!(scene.stored, ["preparing", "carried_in"]);
            assert!(scene.has_clone());
            break;
        }
        assert!(matches!(ended, Err(CarryStop::Interrupted)), "{ended:?}");
        assert!(!scene.has_clone());
        assert_eq!(scene.stage(), "preparing");
        after_the_clone += u32::from(!scene.stored.is_empty());
    }
    // Each of the nine files is one point, and so is each command.
    assert!(after_the_clone > 9);
}

/// A Ctrl-C reaches Git too: when it is why a command failed, the carry is interrupted and not refused.
#[test]
fn a_command_that_a_ctrl_c_killed_is_no_refusal() {
    // How the carry ended, and whether `git add -N` was started.
    let run = |fire: &[u32]| {
        let mut scene = Scene::new(PLAN_ROLE);
        let ceiling = scene.layout.base();
        let (clone, quiet) = (scrubbed_runner(&ceiling), scrubbed_runner(&ceiling));
        let started = AtomicBool::new(false);
        let killing = |argv: &[OsString]| {
            if argv.iter().any(|arg| arg == "-N") {
                started.store(true, Ordering::Relaxed);
                return Ok(GitOutput {
                    status: -2,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                });
            }
            clone(argv)
        };
        let runners = Runners {
            managed: None,
            clone: &killing,
            quiet: &quiet,
        };
        let ended = carry_in_with(
            &scene.root,
            &scene.layout,
            &scene.set,
            &mut scene.block,
            &mut |_: &Value| Ok(()),
            &runners,
            &Interrupts::at_checks(fire),
        );
        assert!(!scene.has_clone());
        (ended.map(|_| ()).unwrap_err(), started.into_inner())
    };
    assert!(matches!(run(&[]), (CarryStop::Refused(error), true)
        if error.message.contains("git add failed (exit -2)")));
    let mut point = 1;
    while !run(&[point]).1 {
        point += 1;
    }
    // The first check after the command was started is the one after its failure.
    assert!(matches!(run(&[point]), (CarryStop::Interrupted, true)));
    assert!(matches!(run(&[point - 1]), (CarryStop::Interrupted, false)));
}

/// A Ctrl-C in the checks after the worker writes nothing.
#[test]
fn a_ctrl_c_in_the_checks_writes_nothing() {
    let mut scene = Scene::new(IMPLEMENTATION_ROLE);
    let members = scene.work();
    let mut points = 0;
    let plan = loop {
        let interrupts = Interrupts::at_checks(&[points + 1]);
        match check_out(
            &scene.root,
            &scene.layout,
            &scene.set,
            &scene.block,
            &interrupts,
        ) {
            Ok(plan) => break plan,
            Err(CarryStop::Interrupted) => points += 1,
            Err(other) => panic!("{other:?}"),
        }
        assert!(scene.arrived(&members).is_empty());
    };
    assert!(points > 3);
    let planned: Vec<&str> = plan.writes.iter().map(|write| write.rel.as_str()).collect();
    assert_eq!(planned.len(), members.len());
    assert!(members.iter().all(|rel| planned.contains(&rel.as_str())));
}

/// A Ctrl-C before each write: the members before it are written and the others are not, the record says
/// `out`, and a recovery writes the rest and only the rest.
#[test]
fn a_ctrl_c_between_two_writes_is_recovered() {
    for done in 0..=3 {
        let mut scene = Scene::new(IMPLEMENTATION_ROLE);
        let members = scene.work();
        let never = Interrupts::never();
        let plan = check_out(&scene.root, &scene.layout, &scene.set, &scene.block, &never);
        let plan = plan.unwrap();
        scene.stored.clear();
        let stored = &mut scene.stored;
        let ended = write_out(
            &scene.root,
            &scene.layout,
            &scene.set,
            &mut scene.block,
            &plan,
            &mut |block: &Value| store(stored, block),
            None,
            &Interrupts::at_checks(&[done + 1]),
        );
        let order: Vec<String> = plan.writes.iter().map(|write| write.rel.clone()).collect();
        let (before, after) = order.split_at(done as usize);
        assert_eq!(scene.arrived(&order), before);
        if after.is_empty() {
            // No Ctrl-C is looked for between the last write and its record.
            assert_eq!(ended.unwrap().written, order);
            assert_eq!(scene.stored, ["out", "done"]);
            assert_eq!(scene.recover(&never).unwrap(), Recovery::Done);
            continue;
        }
        assert!(matches!(ended, Err(CarryStop::Interrupted)), "{ended:?}");
        assert_eq!((scene.stage(), scene.stored.len()), ("out", 1));
        let Recovery::CarriedOut(Outcome {
            mut written,
            state_written,
        }) = scene.recover(&never).unwrap()
        else {
            panic!("the recovery did not carry out");
        };
        let mut missing = after.to_vec();
        missing.sort();
        written.sort();
        assert_eq!((written, state_written), (missing, false));
        assert_eq!(scene.arrived(&members), members);
        assert_eq!(scene.stage(), "done");
    }
}

/// A recovery that a Ctrl-C ends again and again still ends with everything written.
#[test]
fn an_interrupted_recovery_can_run_again() {
    let mut scene = Scene::new(IMPLEMENTATION_ROLE);
    let members = scene.work();
    mark_worker_ran(&mut scene.block, &mut |_: &Value| Ok(())).unwrap();
    let interrupted = |ended: Result<Recovery, CarryStop>| match ended {
        Ok(Recovery::CarriedOut(_)) => false,
        Err(CarryStop::Interrupted) => true,
        other => panic!("{other:?}"),
    };
    let mut point = 1;
    while scene.stage() == "worker_ran" {
        assert!(scene.arrived(&members).is_empty());
        assert!(interrupted(scene.recover(&Interrupts::at_checks(&[point]))));
        point += 1;
    }
    // The last one ended before the first write. Now each recovery comes one member further.
    for done in 0..members.len() {
        assert_eq!(
            (scene.stage(), scene.arrived(&members).len()),
            ("out", done)
        );
        let ended = scene.recover(&Interrupts::at_checks(&[done as u32 + 2]));
        assert_eq!(interrupted(ended), done + 1 < members.len());
    }
    assert_eq!(scene.stage(), "done");
    assert_eq!(scene.arrived(&members), members);
}

/// A Ctrl-C before the state file is written: the members are there, and the state is not.
#[test]
fn a_ctrl_c_before_the_state_file_leaves_it_alone() {
    let mut scene = Scene::new(PLAN_ROLE);
    let clone = scene.go_in(&Interrupts::never()).unwrap().path;
    fs::write(clone.join(DOCS).join("PLAN.md"), "worker\n").unwrap();
    let revised = STATE.replace("{\"plan_path\"", "{\"plan_revision\": 2, \"plan_path\"");
    fs::write(clone.join(DOCS).join("WORKFLOW_STATE.json"), revised).unwrap();
    let never = Interrupts::never();
    let plan = check_out(&scene.root, &scene.layout, &scene.set, &scene.block, &never);
    let plan = plan.unwrap();
    assert!(plan.state.is_some());
    let ended = write_out(
        &scene.root,
        &scene.layout,
        &scene.set,
        &mut scene.block,
        &plan,
        &mut |_: &Value| Ok(()),
        None,
        &Interrupts::at_checks(&[2]),
    );
    assert!(matches!(ended, Err(CarryStop::Interrupted)), "{ended:?}");
    let read = |name: &str| fs::read_to_string(scene.root.join(DOCS).join(name)).unwrap();
    assert_eq!(read("PLAN.md"), "worker\n");
    assert_eq!(read("WORKFLOW_STATE.json"), STATE);
    assert_eq!(scene.stage(), "out");
}

/// The scripts that the carry reads are the ones that the protocol holds a decision to, with the native
/// executable of a release that has one.
#[test]
fn the_carried_scripts_are_those_of_the_protocol() {
    let folder = Folder::new();
    let mut managed = Vec::new();
    for name in ["scripts/a.py", "scripts/b.py", NATIVE_EXECUTABLE_KEY] {
        let text = format!("the content of {name}");
        let path = folder.write(name, &text);
        let is_native = name == NATIVE_EXECUTABLE_KEY;
        if is_native {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let digest = sha256_hex(text.as_bytes());
        managed.push(format!(
            r#""{name}": {{"sha256": "{digest}", "executable": {is_native}}}"#
        ));
    }
    let record = format!(r#"{{"managed": {{{}}}}}"#, managed.join(", "));
    folder.write(".workflow-manager/installation.json", record);
    let sources = verified_sources(folder.path()).unwrap().unwrap();
    let read = sources
        .iter()
        .map(|(name, data)| (name.clone(), sha256_hex(data)));
    let read: std::collections::BTreeMap<String, String> = read.collect();
    assert_eq!(read.len(), 3);
    assert_eq!(managed_digests(folder.path()).unwrap(), Some(read));
}

/// Every tracked path of the clone is looked at: an index that leaves one out is not the one that went in.
#[test]
fn an_index_that_leaves_a_path_out_is_refused() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let mut scene = Scene::new(IMPLEMENTATION_ROLE);
        scene.work();
        let clone = scene.layout.worktree();
        git(&clone, &["update-index", flag, ".gitignore"]);
        fs::write(clone.join(".gitignore"), "").unwrap();
        let never = Interrupts::never();
        let ended = check_out(&scene.root, &scene.layout, &scene.set, &scene.block, &never);
        let Err(CarryStop::Refused(error)) = ended else {
            panic!("{ended:?}");
        };
        assert!(
            error.message.contains("does not watch"),
            "{}",
            error.message
        );
        let count = error.evidence.iter().find(|(name, _)| name == "count");
        assert_eq!(count, Some(&("count".to_owned(), Value::int(1))));
    }
}
