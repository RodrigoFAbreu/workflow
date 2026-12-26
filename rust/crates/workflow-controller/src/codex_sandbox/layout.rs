//! The two sandboxes of Codex, that of the tester and that of the worker: what they differ in, and where
//! the files of a job are.

use std::ffi::OsString;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use workflow_core::pyfmt::os::{py_join, py_normalize};

use super::COMPOSITION_WINDOW;
use crate::functional_review::SANDBOX_AREA;
use crate::review::JobLayout;

/// Whose sandbox it is: everything that the sandbox of the tester and that of the worker do not share.
pub trait Role {
    /// The name of its permissions profile, which its refusals use too.
    const NAME: &'static str;
    /// The folder of its jobs in the runtime root.
    const AREA: &'static str;
    /// The file that Codex writes its last message to.
    const OUTPUT: &'static str;
    /// What the commands may do with the tree and with paths in it. The empty path is the tree.
    const TREE_ACCESS: &'static [(&'static str, &'static str)];
    /// Whether the tree is written, so that no readable folder may hold it or lie in it.
    const WRITES_TREE: bool;
    /// What the environment of the commands has besides the variables of both.
    const VARIABLES: &'static [(&'static str, &'static str)];
    /// Whether the check of the composing command judges its arguments one by one. Else it looks for a
    /// banned one first, and then for another spelling.
    const ONE_BY_ONE: bool;

    /// The first lines of its `config.toml`.
    fn header() -> String;
}

/// The functional tester, which reads its clone and does not write it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Tester;

impl Role for Tester {
    const NAME: &'static str = "tester";
    const AREA: &'static str = SANDBOX_AREA;
    const OUTPUT: &'static str = "verdict.md";
    const TREE_ACCESS: &'static [(&'static str, &'static str)] = &[("", "read")];
    const WRITES_TREE: bool = false;
    const VARIABLES: &'static [(&'static str, &'static str)] = &[];
    const ONE_BY_ONE: bool = false;

    fn header() -> String {
        format!(
            "# Written by the Controller for one tester job; never edited.\n# Known limit: {}.\n",
            COMPOSITION_WINDOW.guide
        )
    }
}

/// The files of a job, in `<runtime>/<area>/<job id>/`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SandboxLayout<R> {
    /// The same folder as the functions of [`crate::review`] know it.
    pub job: JobLayout,
    role: PhantomData<R>,
}

/// The files of a tester's job, in `<runtime>/functional/<job id>/`.
pub type TesterLayout = SandboxLayout<Tester>;

impl TesterLayout {
    pub fn clone_dir(&self) -> PathBuf {
        self.tree()
    }

    pub fn verdict(&self) -> PathBuf {
        self.output()
    }
}

impl<R: Role> SandboxLayout<R> {
    pub fn new(runtime_root: &Path, job_id: impl Into<OsString>) -> Self {
        let job = JobLayout {
            area: R::AREA,
            ..JobLayout::new(&py_normalize(runtime_root), job_id)
        };
        Self {
            job,
            role: PhantomData,
        }
    }

    pub fn runtime_root(&self) -> &Path {
        &self.job.runtime_root
    }

    pub fn base(&self) -> PathBuf {
        py_join(&self.job.runtime_root, &self.rel(&[]))
    }

    fn at(&self, name: &str) -> PathBuf {
        self.base().join(name)
    }

    /// The clone that Codex runs in.
    pub fn tree(&self) -> PathBuf {
        self.at("tree")
    }

    pub fn home(&self) -> PathBuf {
        self.at("home")
    }

    pub fn codex_home(&self) -> PathBuf {
        self.at("codex-home")
    }

    /// The file for the last message of Codex.
    pub fn output(&self) -> PathBuf {
        self.at(R::OUTPUT)
    }

    /// The stand-ins of the programs that the commands may not use.
    pub fn bin(&self) -> PathBuf {
        self.at("bin")
    }

    /// The folder that the commands write besides the tree, if they write that.
    pub fn scratch(&self) -> PathBuf {
        self.at("scratch")
    }

    pub fn scratch_tmp(&self) -> PathBuf {
        self.at("scratch/tmp")
    }

    pub fn fake_logs(&self) -> PathBuf {
        self.at("scratch/fake-logs")
    }

    /// The path of a file of the job below the runtime root.
    pub fn rel(&self, parts: &[&str]) -> PathBuf {
        self.job.rel(parts)
    }
}
