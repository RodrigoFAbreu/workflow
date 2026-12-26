//! The bridge of the Codex tester where the parity cases cannot reach: a Ctrl-C at each point.

mod scratch_repo;

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use scratch_repo::{git, Folder};
use workflow_controller::codex_bridge::{build_bridge, check_bound, Bridge};
use workflow_controller::codex_sandbox::{BuildPlan, Launch, StandIns};
use workflow_controller::functional_review::{
    self as fr, capture_candidate, Candidate, Interpreter,
};
use workflow_controller::gitrepo::Environment;
use workflow_platform::process::Interrupts;

fn scene() -> (Folder, Candidate) {
    let folder = Folder::new();
    folder.write("operator/auth.json", r#"{"token": "x"}"#);
    folder.write("program/workflow-controller", "");
    let codex = folder.write("codex/codex", "binary");
    fs::set_permissions(codex, fs::Permissions::from_mode(0o755)).unwrap();
    for name in ["layers", "home"] {
        fs::create_dir(folder.path().join(name)).unwrap();
    }
    let checklist = "# Active\n\n## Functional review checklist\n\n1. Run it.\n";
    folder.write("repo/docs/ACTIVE_MILESTONE.md", checklist);
    folder.write("repo/.gitignore", "build/\n");
    let repo = folder.path().join("repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let candidate = capture_candidate(&repo, &head, None, &Interrupts::never()).unwrap();
    (folder, candidate)
}

fn bridge(folder: &Folder, candidate: &Candidate, interrupts: &Interrupts) -> fr::Result<Bridge> {
    let at = |name: &str| folder.path().join(name);
    let program = at("program/workflow-controller");
    let plan = BuildPlan {
        runtime_root: &at("rt"),
        job_id: OsStr::new("job1"),
        operator_home: &at("operator"),
        binary: &at("codex/codex"),
        ownership_tag: OsStr::new("t"),
        launch: Launch::default(),
        prompt: None,
        stand_ins: StandIns {
            interpreter: Interpreter {
                python: program.as_os_str(),
                package_parent: Path::new("/unused"),
            },
            prefixes: &[],
        },
        extra_readable: &[],
        inherited: &Environment::new(),
        real_home: Some(&at("home")),
        system_dirs: &["/usr"],
        system_dir: &at("layers"),
    };
    build_bridge(candidate, "item-1", &plan, interrupts)
}

#[test]
fn a_ctrl_c_at_any_point_leaves_no_folder() {
    let (folder, candidate) = scene();
    let job = folder.path().join("rt/functional/job1");
    for point in 1..500 {
        let interrupts = Interrupts::at_checks(&[point]);
        match bridge(&folder, &candidate, &interrupts) {
            Err(fr::ReviewError::Interrupted) => assert!(!job.exists(), "point {point}"),
            Err(error) => panic!("point {point}: {error}"),
            Ok(bridge) => {
                assert!(point > 10, "only {point} points");
                assert_eq!(check_bound(&bridge, &Interrupts::never()).unwrap(), [""; 0]);
                return;
            }
        }
    }
    panic!("the bridge is never ready");
}
