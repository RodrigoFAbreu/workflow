//! Where a question about the processes of a job looks.

use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{read_text, ReadTextFail};

use crate::lock;
use crate::value::Value;
use crate::worker::{self, LivenessAssessment, ProcessContext, Reaper, PROC};

/// The processes of this host, or those of another `/proc` folder, read as from another context.
pub struct Processes<'a> {
    root: &'a Path,
    context: Option<ProcessContext>,
    reaper: Arc<Reaper>,
}

impl Processes<'static> {
    pub fn system() -> Self {
        Processes {
            root: Path::new(PROC),
            context: None,
            reaper: Arc::clone(worker::reaper()),
        }
    }
}

impl<'a> Processes<'a> {
    /// The folder `root` in the place of `/proc`. No process of it is ever reaped.
    pub fn new(root: &'a Path, context: ProcessContext) -> Self {
        Processes {
            root,
            context: Some(context),
            reaper: Reaper::new(root, Box::new(|_| Ok(false))),
        }
    }

    /// [`Processes::new`] over a scripted folder that is this namespace's only where its `self`
    /// says so, as a real `/proc` does.
    pub(crate) fn by_its_self_link(mut self) -> Self {
        self.reaper = Reaper::as_the_tree_says(self.root, Box::new(|_| Ok(false)));
        self
    }

    pub(crate) fn root(&self) -> &'a Path {
        self.root
    }

    pub(crate) fn reaper(&self) -> &Arc<Reaper> {
        &self.reaper
    }

    pub(crate) fn context(&self) -> Cow<'_, ProcessContext> {
        match &self.context {
            Some(context) => Cow::Borrowed(context),
            None => Cow::Owned(worker::read_process_context()),
        }
    }

    /// What the probe of a lock reads.
    pub(super) fn locks(&self) -> &dyn lock::Proc {
        match self.context {
            Some(_) => self,
            None => &lock::SystemProc,
        }
    }

    /// Whether the worker of `worker_process` still runs. What is no dict counts as an empty one,
    /// which nobody can verify.
    pub(crate) fn assess(
        &self,
        worker_process: &Value,
    ) -> Result<LivenessAssessment, WorkflowError> {
        let context = self.context().into_owned();
        worker::assess_in_context(self.root, worker_process, context)
    }

    /// [`worker::recorded_anchor_state`]
    pub(super) fn anchor_state(&self, record: &Value) -> super::Result<&'static str> {
        let field = |key| record.get(key).unwrap_or(&Value::None);
        let (anchor, process) = (field("worker_anchor"), field("worker_process"));
        let state = worker::recorded_anchor_state(self.root, anchor, process, &self.context());
        state.map_err(super::JobError::Raised)
    }

    /// Whether the process with the recorded `pid` and `start_ticks` runs; `None` when nobody can
    /// tell.
    pub(super) fn alive(&self, recorded: &Value) -> Option<bool> {
        let field = |key| recorded.get(key).unwrap_or(&Value::None);
        worker::identity_alive(self.root, field("pid"), field("start_ticks"))
    }
}

impl lock::Proc for Processes<'_> {
    fn read_text(&self, rel_path: &str) -> Result<String, lock::ProcReadError> {
        read_text(&self.root.join(rel_path)).map_err(|error| match error {
            ReadTextFail::Os(_) => lock::ProcReadError::Os,
            ReadTextFail::Decode(error) => lock::ProcReadError::Decode(error.to_string()),
        })
    }

    fn pid_namespace(&self) -> Option<String> {
        self.context().pid_namespace.clone()
    }
}
