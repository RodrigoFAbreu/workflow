//! The preparation of a job.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use workflow_core::pyfmt::os::{mkdir_parents_exist_ok, py_normalize};
use workflow_platform::process::Interrupts;

use super::{
    argv, check_argv, check_home, child_environment, config_toml, readable_roots, Launch, Role,
    SandboxLayout, StandIns, Tester,
};
use crate::functional_review::{self, write_launchers, Interpreter};
use crate::gitrepo::Environment;
use crate::review::{build_home, check_outside_layers, refuse, Result, ReviewError};
use crate::runtime::write_private_bytes;

/// What a job is prepared for and with.
#[derive(Clone, Copy, Debug)]
pub struct BuildPlan<'a> {
    pub runtime_root: &'a Path,
    pub job_id: &'a OsStr,
    /// The Codex home of the operator, whose credential is copied.
    pub operator_home: &'a Path,
    pub binary: &'a Path,
    pub ownership_tag: &'a OsStr,
    pub launch: Launch<'a>,
    /// Without it Codex reads its input.
    pub prompt: Option<&'a OsStr>,
    pub stand_ins: StandIns<'a>,
    pub extra_readable: &'a [PathBuf],
    /// The environment of this process, for its ownership tag.
    pub inherited: &'a Environment,
    /// The operator's home, which no readable folder may hold; without it that of the current user.
    pub real_home: Option<&'a Path>,
    /// [`super::SYSTEM_READ_DIRS`] and [`crate::review::SYSTEM_LAYER_DIR`], but in a test.
    pub system_dirs: &'a [&'a str],
    pub system_dir: &'a Path,
}

/// A prepared job: its files, and the command to launch.
#[derive(Clone, Debug)]
pub struct Built<R = Tester> {
    pub layout: SandboxLayout<R>,
    pub config_text: String,
    pub roots: Vec<PathBuf>,
    pub argv: Vec<OsString>,
    pub environment: Environment,
    /// The digest of the credential that was copied, for its way back.
    pub credential_digest: String,
    pub model: String,
    pub effort: String,
    /// The program of `argv` as given, so that a launch can refuse another one.
    pub binary: OsString,
}

fn launcher_error(error: functional_review::ReviewError) -> ReviewError {
    match error {
        functional_review::ReviewError::Raised(raised) => ReviewError::Raised(raised),
        functional_review::ReviewError::Interrupted => ReviewError::Interrupted,
        functional_review::ReviewError::Refused(refusal) => {
            let evidence = refusal.evidence.iter();
            let evidence = evidence.map(|(key, value)| (key.as_str(), value.clone()));
            refuse(refusal.message.as_str(), evidence.collect())
        }
    }
}

/// Writes the private home with the copy of the credential and the profile, the scratch folder and the
/// stand-ins, and checks what can be checked without a process. The clone is the caller's.
///
/// Everything that can refuse for its paths does so before the first file. After that an error, or a
/// Ctrl-C between two steps, leaves what was written, the credential too: the caller removes the folder.
pub fn build<R: Role>(plan: &BuildPlan, interrupts: &Interrupts) -> Result<Built<R>> {
    let go_on = || interrupts.check().map_err(|_| ReviewError::Interrupted);
    let layout = SandboxLayout::<R>::new(plan.runtime_root, plan.job_id);
    let root = layout.runtime_root();
    check_outside_layers(plan.system_dir)?;
    let python = plan.stand_ins.program()?;
    let roots = readable_roots(
        &layout,
        plan.binary,
        &plan.stand_ins,
        plan.extra_readable,
        plan.system_dirs,
        plan.real_home,
    )?;
    let config_text = config_toml(&layout, &roots)?;
    go_on()?;
    let credential_digest = build_home(&layout.job, plan.operator_home)?;
    go_on()?;
    let config = layout.rel(&["codex-home", "config.toml"]);
    write_private_bytes(root, config, config_text.as_bytes())?;
    go_on()?;
    let fake_logs = layout.fake_logs();
    for folder in [&layout.scratch_tmp(), &fake_logs] {
        mkdir_parents_exist_ok(folder)?;
    }
    go_on()?;
    let interpreter = Interpreter {
        python: python.as_os_str(),
        ..plan.stand_ins.interpreter
    };
    write_launchers(root, &layout.rel(&[]), &fake_logs, interpreter).map_err(launcher_error)?;
    check_home(&layout, &config_text)?;
    let argv = argv(&layout, plan.binary, &plan.launch, plan.prompt)?;
    check_argv(&argv, &layout, &plan.launch)?;
    let environment = child_environment(&layout, plan.binary, plan.ownership_tag, plan.inherited);
    Ok(Built {
        config_text,
        roots,
        argv,
        environment,
        credential_digest,
        model: plan.launch.model.to_owned(),
        effort: plan.launch.effort.to_owned(),
        binary: py_normalize(plan.binary).into(),
        layout,
    })
}
