//! The sandbox of a tester, `<runtime root>/functional/<job id>/`: how it is built and checked before
//! any tester starts, and how it is removed.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{
    mkdir_parents_exist_ok, oserror, path_text, py_exists, py_is_dir, py_join, py_normalize,
    py_parent, read_text, scandir_names, str_units, ReadTextFail,
};
use workflow_platform::process::Interrupts;

use super::candidate::Candidate;
use super::git::git;
use super::launchers::{write_launchers, Interpreter};
use super::prompt::{derive_writable_locations, RefusedPattern};
use super::settings::{
    exclude_writable_links, make_writable_links, read_denies, tester_settings, RunPlaces,
};
use super::short_tmp::{make_short_tmp, remove_short_tmp};
use super::walk::{bound_differences, git_dir_state, refs_of, walk_differences, Links, Refs, Tree};
use super::{
    string, unavailable, Result, SYSTEM_PATH, UNAVAILABLE_CLONE_MISMATCH, UNAVAILABLE_ENFORCEMENT,
};
use crate::gitrepo::subprocess::Environment;
use crate::runtime::{self, name_of};
use crate::value::{dumps_with, DumpOptions, Value};

/// The folder of the runtime root that holds the sandboxes.
pub const SANDBOX_AREA: &str = "functional";
/// The file that names the work item of a sandbox.
pub(crate) const ITEM: &str = "ITEM";

/// `functional/JOB/PART/...`
pub(super) fn sandbox_rel(job_id: &OsStr, parts: &[&str]) -> PathBuf {
    let mut rel = OsString::from(SANDBOX_AREA);
    rel.push("/");
    rel.push(job_id);
    for part in parts {
        rel.push("/");
        rel.push(part);
    }
    rel.into()
}

/// A sandbox and what was recorded of it before the tester started.
#[derive(Clone, Debug)]
pub struct Sandbox {
    pub runtime_root: PathBuf,
    pub job_id: String,
    pub work_item_id: String,
    pub base: PathBuf,
    pub candidate: Candidate,
    pub writable: Vec<String>,
    pub refused: Vec<RefusedPattern>,
    pub git_state: Tree,
    pub refs: Refs,
    /// The scratch `TMPDIR`, outside of `base`.
    pub tmp: PathBuf,
    /// The operator's Claude home and global account file, which the tester may not read.
    pub operator_home: PathBuf,
    pub account_file: PathBuf,
}

impl Sandbox {
    fn below(&self, name: &str) -> PathBuf {
        py_join(&self.base, Path::new(name))
    }

    pub fn clone_dir(&self) -> PathBuf {
        self.below("clone")
    }

    pub fn origin(&self) -> PathBuf {
        self.below("origin.git")
    }

    pub fn check_dir(&self) -> PathBuf {
        self.below("check.git")
    }

    pub fn bin_dir(&self) -> PathBuf {
        self.below("bin")
    }

    pub fn out(&self) -> PathBuf {
        self.below("out")
    }

    pub fn home(&self) -> PathBuf {
        self.below("home")
    }

    /// The private Claude home of the job.
    pub fn claude_home(&self) -> PathBuf {
        self.below("claude-home")
    }

    /// Holds the external folders of the writable locations.
    pub fn writable_dir(&self) -> PathBuf {
        self.below("writable")
    }

    pub fn fake_logs(&self) -> PathBuf {
        self.below("fake-logs")
    }

    pub fn settings_path(&self) -> PathBuf {
        self.below("settings.json")
    }

    pub fn writable_links(&self) -> Links {
        let folder = self.writable_dir();
        let link = |name: &String| (name.clone(), py_join(&folder, Path::new(name)));
        self.writable.iter().map(link).collect()
    }

    /// The scratch locations that the tester may write: `HOME`, which holds the `XDG_*` folders,
    /// `TMPDIR`, the logs of the stand-ins and the scratch origin.
    pub fn scratch_dirs(&self) -> Vec<PathBuf> {
        vec![
            self.home(),
            self.tmp.clone(),
            self.fake_logs(),
            self.origin(),
        ]
    }

    pub fn read_denies(&self) -> Result<Vec<OsString>, WorkflowError> {
        read_denies(&self.claude_home(), &self.operator_home, &self.account_file)
    }

    pub fn settings(&self) -> Result<Value> {
        tester_settings(&RunPlaces {
            clone_dir: &self.clone_dir(),
            output_dir: &self.out(),
            scratch_dirs: &self.scratch_dirs(),
            writable_dir: &self.writable_dir(),
            writable: &self.writable,
            deny_read: &self.read_denies()?,
        })
    }

    /// The sandbox's part of the tester's environment.
    pub fn environment(&self) -> Environment {
        let home = self.home();
        let below = |name: &str| py_join(&home, Path::new(name)).into_os_string();
        let mut path = self.bin_dir().into_os_string();
        path.push(":");
        path.push(SYSTEM_PATH);
        let variables = [
            ("PATH", path),
            ("HOME", home.clone().into_os_string()),
            ("TMPDIR", self.tmp.clone().into_os_string()),
            ("XDG_CONFIG_HOME", below(".config")),
            ("XDG_DATA_HOME", below(".local/share")),
            ("XDG_STATE_HOME", below(".local/state")),
            ("XDG_CACHE_HOME", below(".cache")),
            ("PYTHONDONTWRITEBYTECODE", "1".into()),
            ("GIT_ALLOW_PROTOCOL", "file".into()),
            ("GIT_SSH_COMMAND", "false".into()),
            ("GIT_TERMINAL_PROMPT", "0".into()),
        ];
        variables.map(|(name, value)| (name.into(), value)).into()
    }

    /// Whether the clone still is the candidate after the run; empty when it is.
    pub fn check_bound(&self, interrupts: &Interrupts) -> Result<Vec<String>> {
        let (clone, check_dir) = (self.clone_dir(), self.check_dir());
        let before = (&self.refs, &self.git_state);
        let links = self.writable_links();
        bound_differences(
            &clone,
            &self.candidate,
            &check_dir,
            &links,
            before,
            interrupts,
        )
    }
}

/// The clone that both testers work in: a bare scratch repository at `origin`, a clone of the real
/// repository without hard links, the head checked out on the branch, and `origin` moved to the
/// scratch repository. The parents of both folders exist, and neither folder does.
pub fn clone_candidate(
    candidate: &Candidate,
    clone: &Path,
    origin: &Path,
    interrupts: &Interrupts,
) -> Result<()> {
    let run = |cwd: &Path, args: &[&OsStr]| git(cwd, args, None, interrupts).map(drop);
    let word = |text: &'static str| OsStr::new(text);
    let (branch, head) = (OsStr::new(&candidate.branch), OsStr::new(&candidate.head));
    let (origin_name, clone_name) = (name_of(origin), name_of(clone));
    let origin_path = py_normalize(origin);
    let repo_root = py_normalize(&candidate.repo_root);
    let init = [word("init"), word("-q"), word("--bare"), &origin_name];
    run(&py_parent(origin), &init)?;
    let mut copy = ["clone", "-q", "--no-hardlinks", "--no-checkout", "-c"]
        .map(word)
        .to_vec();
    copy.extend([
        word("core.autocrlf=false"),
        repo_root.as_os_str(),
        &clone_name,
    ]);
    run(&py_parent(clone), &copy)?;
    run(
        clone,
        &[word("checkout"), word("-q"), word("-B"), branch, head],
    )?;
    run(clone, &["remote", "remove", "origin"].map(word))?;
    let add = [
        word("remote"),
        word("add"),
        word("origin"),
        origin_path.as_os_str(),
    ];
    run(clone, &add)?;
    run(
        clone,
        &[word("push"), word("-q"), word("-u"), word("origin"), branch],
    )
}

/// What a sandbox is built for and with.
#[derive(Clone, Copy, Debug)]
pub struct SandboxPlan<'a> {
    pub runtime_root: &'a Path,
    pub job_id: &'a str,
    pub work_item_id: &'a str,
    pub operator_home: &'a Path,
    pub account_file: &'a Path,
    pub interpreter: Interpreter<'a>,
    /// Where the scratch `TMPDIR` may be made: [`super::short_tmp_roots`].
    pub tmp_roots: &'a [PathBuf],
}

/// Builds the sandbox and compares the fresh clone with the manifest, so that a checkout that converts
/// a file stops here. The folder is removed when anything fails, also on a Ctrl-C.
pub fn build_sandbox(
    candidate: &Candidate,
    plan: &SandboxPlan,
    interrupts: &Interrupts,
) -> Result<Sandbox> {
    let area = py_join(plan.runtime_root, Path::new(SANDBOX_AREA));
    let base = py_join(&area, Path::new(plan.job_id));
    runtime::assert_contained(plan.runtime_root, &base)?;
    if py_exists(&base) {
        let message = format!("the sandbox {} already exists", path_text(&base));
        return Err(unavailable(UNAVAILABLE_ENFORCEMENT, message, vec![]).into());
    }
    make_private_dir(&base)?;
    fill_sandbox(candidate, plan, base, interrupts).or_else(|error| {
        remove_sandbox(plan.runtime_root, OsStr::new(plan.job_id))?;
        Err(error)
    })
}

/// `path.mkdir(parents=True, mode=0o700)`: the parents get the usual mode.
pub(crate) fn make_private_dir(path: &Path) -> Result<(), WorkflowError> {
    let make = || std::fs::DirBuilder::new().mode(0o700).create(path);
    match make() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            mkdir_parents_exist_ok(&py_parent(path))?;
            make()
        }
        made => made,
    }
    .map_err(|e| oserror(&e, Some(path), None))
}

fn fill_sandbox(
    candidate: &Candidate,
    plan: &SandboxPlan,
    base: PathBuf,
    interrupts: &Interrupts,
) -> Result<Sandbox> {
    let root = plan.runtime_root;
    let rel = |parts: &[&str]| sandbox_rel(OsStr::new(plan.job_id), parts);
    runtime::write_bytes(root, rel(&[ITEM]), plan.work_item_id.as_bytes())?;
    let tmp = make_short_tmp(root, plan.job_id, plan.tmp_roots)?;
    for name in [
        "out",
        "home",
        "fake-logs",
        "bin",
        "home/.config",
        "home/.local/share",
        "home/.local/state",
        "home/.cache",
    ] {
        mkdir_parents_exist_ok(&py_join(&base, Path::new(name)))?;
    }
    let init = ["init", "-q", "--bare", "check.git"].map(OsStr::new);
    git(&base, &init, None, interrupts)?;
    let clone = py_join(&base, Path::new("clone"));
    let origin = py_join(&base, Path::new("origin.git"));
    clone_candidate(candidate, &clone, &origin, interrupts)?;
    let tracked: Vec<&OsString> = candidate.manifest.keys().collect();
    let (writable, refused) = derive_writable_locations(&candidate.root_gitignore, &tracked);
    make_writable_links(&clone, &py_join(&base, Path::new("writable")), &writable)?;
    exclude_writable_links(root, rel(&["clone", ".git"]).as_os_str(), &writable)?;
    let git_dir = py_join(&clone, Path::new(".git"));
    let sandbox = Sandbox {
        runtime_root: root.to_owned(),
        job_id: plan.job_id.to_owned(),
        work_item_id: plan.work_item_id.to_owned(),
        base,
        candidate: candidate.clone(),
        writable,
        refused,
        git_state: git_dir_state(&git_dir)?,
        refs: refs_of(&git_dir)?,
        tmp,
        operator_home: plan.operator_home.to_owned(),
        account_file: plan.account_file.to_owned(),
    };
    write_launchers(root, &rel(&[]), &sandbox.fake_logs(), plan.interpreter)?;
    let settings = dumps_with(&sandbox.settings()?, &DumpOptions::INDENT2)?;
    runtime::write_bytes(root, rel(&["settings.json"]), settings.as_bytes())?;
    let links = sandbox.writable_links();
    let check_dir = sandbox.check_dir();
    check_fresh_clone(&clone, candidate, &check_dir, &links, interrupts)?;
    Ok(sandbox)
}

/// Refuses a clone that differs from the manifest before anything ran in it.
pub(crate) fn check_fresh_clone(
    clone: &Path,
    candidate: &Candidate,
    check_dir: &Path,
    links: &Links,
    interrupts: &Interrupts,
) -> Result<()> {
    let differences = walk_differences(clone, candidate, check_dir, links, interrupts)?;
    let Some(first) = differences.first() else {
        return Ok(());
    };
    let message =
        format!("the fresh clone does not match the manifest (a checkout conversion?): {first}");
    let some = differences.iter().take(10).map(string).collect();
    let facts = vec![("differences", Value::List(some))];
    Err(unavailable(UNAVAILABLE_CLONE_MISMATCH, message, facts).into())
}

/// The job ids of the sandboxes that are kept for the work item after a breach.
pub fn kept_sandboxes(
    runtime_root: &Path,
    work_item_id: &str,
) -> Result<Vec<OsString>, WorkflowError> {
    let area = py_join(runtime_root, Path::new(SANDBOX_AREA));
    let mut names = match scandir_names(&area) {
        Ok(names) => names,
        Err(error) if error.is_a("OSError") => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    names.retain(|name| py_is_dir(&py_join(&area, Path::new(name))));
    names.sort_by_cached_key(|name| str_units(name.as_bytes()));
    let mut kept = Vec::new();
    for name in names {
        let item = py_join(&py_join(&area, Path::new(&name)), Path::new(ITEM));
        match read_text(&item) {
            Ok(item) if item == work_item_id => kept.push(name),
            Ok(_) | Err(ReadTextFail::Os(_)) => {}
            Err(ReadTextFail::Decode(error)) => {
                return Err(WorkflowError::builtin(
                    "UnicodeDecodeError",
                    error.to_string(),
                ));
            }
        }
    }
    Ok(kept)
}

/// Removes a sandbox and its scratch `TMPDIR`.
pub fn remove_sandbox(runtime_root: &Path, job_id: &OsStr) -> Result<()> {
    let rel = sandbox_rel(job_id, &[]);
    remove_short_tmp(&py_join(runtime_root, &rel))?;
    runtime::remove_tree(runtime_root, rel, &[])?;
    Ok(())
}

/// Removes every sandbox that is kept for the work item, before its next job starts.
pub fn sweep_kept(runtime_root: &Path, work_item_id: &str) -> Result<Vec<OsString>> {
    let removed = kept_sandboxes(runtime_root, work_item_id)?;
    for job_id in &removed {
        remove_sandbox(runtime_root, job_id)?;
    }
    Ok(removed)
}
