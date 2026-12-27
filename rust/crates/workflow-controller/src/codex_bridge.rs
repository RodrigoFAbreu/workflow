//! Port of `controller/codex_bridge.py`: puts a candidate into the sandbox of the Codex tester.
//!
//! The clone is read-only for the tester. The scratch origin, the output and the folders of the
//! writable locations are in the one folder that it writes. The bare repository that the ignore rules
//! are checked with, and the record of the work item, are outside of both. The clone and its
//! comparison with the candidate are those of [`crate::functional_review`].

use std::ffi::OsStr;
use std::path::PathBuf;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{mkdir_parents_exist_ok, path_text, py_exists};
use workflow_platform::process::Interrupts;

use crate::codex_sandbox::{self, BuildPlan, Built, TesterLayout};
use crate::functional_review::{
    self as fr, Candidate, Flow, Links, PromptFacts, Refs, RefusedPattern, Result, ReviewError,
    Tree,
};
use crate::runtime::{self, OwnFolder};

/// A prepared sandbox and what was recorded of its clone before the tester starts.
#[derive(Clone, Debug)]
pub struct Bridge {
    pub built: Built,
    pub candidate: Candidate,
    pub work_item_id: String,
    pub writable: Vec<String>,
    pub refused: Vec<RefusedPattern>,
    pub git_state: Tree,
    pub refs: Refs,
}

fn origin_of(layout: &TesterLayout) -> PathBuf {
    layout.scratch().join("origin.git")
}

fn out_of(layout: &TesterLayout) -> PathBuf {
    layout.scratch().join("out")
}

fn writable_of(layout: &TesterLayout) -> PathBuf {
    layout.scratch().join("writable")
}

fn check_dir_of(layout: &TesterLayout) -> PathBuf {
    layout.base().join("check.git")
}

impl Bridge {
    pub fn layout(&self) -> &TesterLayout {
        &self.built.layout
    }

    pub fn clone_dir(&self) -> PathBuf {
        self.layout().clone_dir()
    }

    /// The bare repository that the clone's `origin` names.
    pub fn origin(&self) -> PathBuf {
        origin_of(self.layout())
    }

    /// The folder for the results and the logs.
    pub fn out(&self) -> PathBuf {
        out_of(self.layout())
    }

    /// Holds the folders that the links of the writable locations name.
    pub fn writable_dir(&self) -> PathBuf {
        writable_of(self.layout())
    }

    pub fn writable_links(&self) -> Links {
        let folder = self.writable_dir();
        let link = |name: &String| (name.clone(), folder.join(name));
        self.writable.iter().map(link).collect()
    }

    /// The empty Git folder that the ignore rules are checked with.
    pub fn check_dir(&self) -> PathBuf {
        check_dir_of(self.layout())
    }
}

/// Builds the sandbox with the clone and compares the clone with the candidate. A folder that exists
/// is refused and left alone; after any other failure, or a Ctrl-C, the folder is removed.
pub fn build_bridge(
    candidate: &Candidate,
    work_item_id: &str,
    plan: &BuildPlan,
    interrupts: &Interrupts,
) -> Result<Bridge> {
    if plan.prompt.is_some() {
        let message =
            "build_bridge takes no prompt option: the tester's prompt is always standard input";
        return Err(WorkflowError::builtin("TypeError", message).into());
    }
    let layout = TesterLayout::new(plan.runtime_root, plan.job_id);
    let base = layout.base();
    runtime::assert_contained(plan.runtime_root, &base)?;
    if py_exists(&base) {
        let message = format!("the sandbox {} already exists", path_text(&base));
        return Err(fr::unavailable(fr::UNAVAILABLE_ENFORCEMENT, message, vec![]).into());
    }
    let mut folder = OwnFolder::new(layout.runtime_root(), layout.rel(&[]));
    match fill(candidate, work_item_id, plan, interrupts) {
        Ok(bridge) => {
            folder.keep();
            Ok(bridge)
        }
        Err(error) => {
            folder.remove()?;
            Err(error)
        }
    }
}

fn fill(
    candidate: &Candidate,
    work_item_id: &str,
    plan: &BuildPlan,
    interrupts: &Interrupts,
) -> Result<Bridge> {
    let go_on = || interrupts.check().map_err(|_| ReviewError::Interrupted);
    let built = codex_sandbox::build(plan, interrupts)?;
    go_on()?;
    let layout = &built.layout;
    let root = layout.runtime_root();
    runtime::write_bytes(root, layout.rel(&[fr::ITEM]), work_item_id.as_bytes())?;
    mkdir_parents_exist_ok(&out_of(layout))?;
    let init = ["init", "-q", "--bare", "check.git"].map(OsStr::new);
    fr::git(&layout.base(), &init, None, interrupts)?;
    let clone = layout.clone_dir();
    fr::clone_candidate(candidate, &clone, &origin_of(layout), interrupts)?;
    go_on()?;
    let tracked: Vec<_> = candidate.manifest.keys().collect();
    let (writable, refused) = fr::derive_writable_locations(&candidate.root_gitignore, &tracked);
    fr::make_writable_links(&clone, &writable_of(layout), &writable)?;
    let git_dir = clone.join(".git");
    let git_dir_rel = layout.rel(&["tree", ".git"]);
    fr::exclude_writable_links(root, git_dir_rel.as_os_str(), &writable)?;
    go_on()?;
    let bridge = Bridge {
        candidate: candidate.clone(),
        work_item_id: work_item_id.to_owned(),
        writable,
        refused,
        git_state: fr::git_dir_state(&git_dir)?,
        refs: fr::refs_of(&git_dir)?,
        built,
    };
    let links = bridge.writable_links();
    fr::check_fresh_clone(&clone, candidate, &bridge.check_dir(), &links, interrupts)?;
    Ok(bridge)
}

/// The limits that the Codex sandbox states to the tester.
pub const SANDBOX_LIMITS: [&str; 9] = [
    fr::SANDBOX_LIMITS[0],
    fr::SANDBOX_LIMITS[1],
    fr::SANDBOX_LIMITS[2],
    fr::SANDBOX_LIMITS[3],
    fr::SANDBOX_LIMITS[5],
    "reads are limited to the clone, the system and install directories and the sandbox's own files: nothing of \
     the operator's home, environment or credentials is readable",
    fr::SANDBOX_LIMITS[4],
    "a writable location in the clone is a link to a folder in the scratch area: a tool that deletes and recreates \
     the linked folder (`shutil.rmtree('build')`, `rm -rf build`) or a write through the link that is refused is a \
     sandbox limit (`environment`), not a product `defect`",
    "writes go to the scratch area only, which holds the output folder and `TMPDIR`; `HOME` is not writable and \
     not a readable location, so a flow that needs a writable home sets `HOME` inside `TMPDIR`",
];

/// Whether the clone still is the candidate after the run; empty when it is. The scratch folder is not
/// compared.
pub fn check_bound(bridge: &Bridge, interrupts: &Interrupts) -> Result<Vec<String>> {
    fr::bound_differences(
        &bridge.clone_dir(),
        &bridge.candidate,
        &bridge.check_dir(),
        &bridge.writable_links(),
        (&bridge.refs, &bridge.git_state),
        interrupts,
    )
}

/// The prompt of the tester, with the limits of this sandbox.
pub fn prompt(bridge: &Bridge, flows: &[Flow], timeout_seconds: i64) -> String {
    let facts = PromptFacts {
        clone_dir: &bridge.clone_dir(),
        output_dir: &bridge.out(),
        head: &bridge.candidate.head,
        checklist_blob: &bridge.candidate.checklist_blob,
        writable: &bridge.writable,
        refused: &bridge.refused,
        timeout_seconds,
        limits: &SANDBOX_LIMITS,
    };
    fr::tester_prompt(flows, &facts)
}
