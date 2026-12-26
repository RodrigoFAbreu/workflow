//! The commands that change a repository, `update --dry-run` and `package verify`.

use std::collections::HashSet;

use workflow_core::errors::WorkflowError;
use workflow_core::pyargparse::os_args;
use workflow_core::pyfmt::os;
use workflow_pyvalue::value::Value;

use super::failure::{Raised, Result};
use super::{io, Cli, Output};
use crate::advice;
use crate::compatibility::{has_builtin_data, is_comparable, render_report, Destinations, Refusal};
use crate::install::{self, Origin, UpdatePlan};
use crate::installation::{is_managed, not_managed_text};
use crate::package::{extract_package, file_sha256, gettempdir, mkdtemp};
use crate::pyops;
use crate::release::{Release, ReleaseError, ReleaseIntegrityError};
use crate::retention_policy::{self as policy, ApplyError, PolicyState};
use crate::source::{is_strict_version, SnapshotRelease, TempTree};

impl Cli<'_> {
    /// What `bootstrap` and `update` install: the version named, else the newest usable
    /// release. A bare `update` never goes below the installed one.
    fn release_to_install(&self) -> Result<SnapshotRelease> {
        if !self.chooses() {
            let version = self.args().release_version.clone().map(Value::Str);
            return self.resolve_compatible(version.as_ref(), None);
        }
        let floor = match self.options.command.as_str() {
            "update" => self.floor()?,
            _ => None,
        };
        let (release, _) = self.choose_and_resolve(floor.as_deref(), None, false)?;
        Ok(release)
    }

    /// A release without a complete `manager` block installs, but `doctor` cannot assess it.
    fn note_missing_metadata(&self, release: &Release) -> Result<()> {
        let version = pyops::text(&release.version)?;
        if has_builtin_data(&version) || !is_comparable(&version) {
            return Ok(());
        }
        let block = match release.manager() {
            Ok(block) => block,
            Err(ReleaseError::Integrity(_)) => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        if block.is_none_or(|block| !block.missing_items().is_empty()) {
            io::note(&format!(
                "workflow-manager: note: workflow {version} carries no complete `manager` block, \
                 so its downgrade guarantees and notes are not assessed; `doctor` reports an \
                 incomplete inspection"
            ))?;
        }
        Ok(())
    }

    fn success_line(&self, output: &mut Output) -> Result<()> {
        let context = self.context(false)?;
        output.line(&format!("next: {}", advice::success_step(&context)));
        Ok(())
    }

    pub(super) fn bootstrap(&self, output: &mut Output) -> Result<u8> {
        let release = self.release_to_install()?;
        let from = Origin {
            release: &release,
            source: &release.source,
        };
        let profile = self.args().profile.as_deref().unwrap_or_default();
        let installation = install::bootstrap(
            self.target(),
            from,
            profile,
            self.options.force,
            None,
            self.interrupts,
        )?;
        self.note_missing_metadata(&release)?;
        drop(release);
        output.line(&format!(
            "bootstrapped workflow {} ({}) into {}",
            pyops::text(&installation.workflow_version)?,
            pyops::text(&installation.profile)?,
            self.shown_target()
        ));
        output.line(&format!(
            "  {} managed files, {} state files, {} merged files",
            installation.managed.len(),
            installation.generated.len(),
            installation.merged.len()
        ));
        self.success_line(output)?;
        Ok(0)
    }

    pub(super) fn update(&self, output: &mut Output) -> Result<u8> {
        if self.args().dry_run {
            return self.dry_run(output);
        }
        let release = self.release_to_install()?;
        let from = Origin {
            release: &release,
            source: &release.source,
        };
        let (installation, changes) = install::update(
            self.target(),
            from,
            self.args().profile.as_deref(),
            self.options.force,
            None,
            self.interrupts,
        )?;
        drop(release);
        output.line(&format!(
            "updated {} to workflow {}",
            self.shown_target(),
            pyops::text(&installation.workflow_version)?
        ));
        for change in &changes {
            output.line(&format!("  {change}"));
        }
        if changes.is_empty() {
            output.line("  (no change)");
        }
        self.success_line(output)?;
        Ok(0)
    }

    /// `update --dry-run`: the plan of `update`, the report, then the same refusal.
    fn dry_run(&self, output: &mut Output) -> Result<u8> {
        let target = self.target();
        if !is_managed(target) {
            return Err(Raised::not_managed(not_managed_text(target)));
        }
        // Only a strict version is passed on: nothing else reaches a path or the cache.
        let installed = match self.recorded()? {
            Value::Str(version) if is_strict_version(&version) => Value::Str(version),
            _ => Value::None,
        };
        let (release, destinations): (SnapshotRelease, Destinations) = if self.chooses() {
            let floor = self.floor()?;
            let named = match &installed {
                Value::Str(name) => Some(name.as_str()),
                _ => None,
            };
            self.choose_readonly(floor.as_deref(), named)?
        } else {
            let destinations = self.readonly_destinations(&installed)?;
            let version = self.args().release_version.clone().map(Value::Str);
            let release = self.resolve_compatible(version.as_ref(), Some(&destinations))?;
            (release, destinations)
        };
        let (plan, refusal) = self.plan_or_refusal(&release)?;
        let resolves = self.installed_resolves(&installed, &destinations)?;
        if let Some(plan) = &plan {
            self.print_dry_run(plan, &release, output)?;
            output.line("");
        }
        let found = refusal.as_ref().and_then(Refusal::of);
        let report =
            self.compatibility_report(plan.as_ref(), found.as_ref(), &release, resolves)?;
        output.write(&render_report(&report));
        drop(release);
        match refusal {
            Some(refusal) => Err(refusal.into()),
            None => Ok(0),
        }
    }

    fn print_dry_run(
        &self,
        plan: &UpdatePlan,
        release: &Release,
        output: &mut Output,
    ) -> Result<()> {
        let recorded = &plan.current.workflow_version;
        let strict = matches!(recorded, Value::Str(v) if is_strict_version(v));
        let current = match recorded {
            Value::None => "a record with no workflow_version".to_owned(),
            _ if strict => format!("workflow {}", pyops::text(recorded)?),
            _ => format!(
                "a record whose workflow_version {} is not a version",
                recorded.py_repr()?
            ),
        };
        let version = pyops::text(&release.version)?;
        output.line(&format!(
            "would update {} from {current} to workflow {version}     (dry run: nothing written)",
            self.shown_target()
        ));
        let overwrites: HashSet<&str> = plan.overwrites.iter().map(String::as_str).collect();
        for change in &plan.changes {
            let path = change
                .split_once(' ')
                .map_or(change.as_str(), |(_, rest)| rest);
            let note = match overwrites.contains(path) {
                true => "     (discards your local edit; --force)",
                false => "",
            };
            output.line(&format!("  {}{note}", would(change)?));
        }
        if plan.changes.is_empty() {
            match strict {
                true => output.line("  (no change)"),
                false => output.line(&format!(
                    "  (no file changes; the installation record would be rewritten to workflow \
                     {version})"
                )),
            }
        }
        output.line("left alone:");
        for kept in &plan.left_alone {
            output.line(&format!("  {}   {}", kept.path, kept.reason));
        }
        Ok(())
    }

    pub(super) fn uninstall(&self, output: &mut Output) -> Result<u8> {
        let removed = install::uninstall(self.target(), self.interrupts)?;
        output.line(&format!(
            "removed {} managed files from {}",
            removed.len(),
            self.shown_target()
        ));
        output.line("repository-local state (WORKFLOW_STATE.json, ACTIVE_MILESTONE.md) was kept");
        Ok(0)
    }

    pub(super) fn adopt_retention_policy(&self, output: &mut Output) -> Result<u8> {
        let target = self.target();
        if !is_managed(target) {
            return Err(Raised::not_managed(not_managed_text(target)));
        }
        let refused = |refusal: policy::Refusal| {
            io::error_line(&format!("error: {}", refusal.cause));
            io::error_line(&format!("next: {}", refusal.step));
            Ok(2)
        };
        let state = match policy::usable_policy(target) {
            Ok(state) => state,
            Err(refusal) => return refused(refusal),
        };
        let Some(confirm) = &self.options.confirm else {
            self.preview_policy(&state, output)?;
            return Ok(0);
        };
        self.interrupts.check()?;
        let record = match policy::apply(target, &state, &os_args::decode(confirm)) {
            Ok(record) => record,
            Err(ApplyError::Refusal(refusal)) => return refused(refusal),
            Err(ApplyError::Python(error)) => return Err(error.into()),
        };
        let adopted = pyops::subscript(&record, "policy")?;
        output.line(&format!(
            "adopted the retention policy {}: mode {}",
            pyops::text(pyops::subscript(&record, "sha256")?)?,
            pyops::text(pyops::subscript(adopted, "mode")?)?
        ));
        output.line(&format!(
            "wrote {}; commit it with {} (both files are the owner's)",
            os::path_text(&policy::record_path(target)),
            policy::POLICY_FILE
        ));
        output.line(
            "this Manager release reads the policy and, for notify and both, evaluates its \
             thresholds in verify and doctor: nothing is archived, removed, pruned or sent",
        );
        Ok(0)
    }

    /// The policy, its digest and the sentence that adopts it.
    fn preview_policy(&self, state: &PolicyState, output: &mut Output) -> Result<()> {
        let target = self.target();
        // A usable policy has both.
        let (Some(found), Some(digest)) = (&state.policy, &state.digest) else {
            return Err(WorkflowError::builtin("TypeError", "the policy has no digest").into());
        };
        output.line(&format!(
            "retention policy file: {}",
            os::path_text(&policy::policy_path(target))
        ));
        output.line(&format!(
            "digest: {digest} ({})",
            policy::digest_shown(digest)
        ));
        output.line(&format!(
            "mode: {}",
            pyops::text(pyops::subscript(found, "mode")?)?
        ));
        output.line(&format!("thresholds: {}", policy::describe(found)));
        output.line(&format!(
            "state: {}; mode {} is in force",
            state.state, state.mode
        ));
        output.lines(&policy::unattended_lines(state, target, true));
        output.line(
            "nothing was written. Only the repository's owner adopts a policy: to adopt this \
             file, --confirm must contain the sentence",
        );
        if found.get("unattended").is_some() {
            output.line(&format!("  {}", policy::unattended_sentence(digest)));
            output.line(
                "this file has an unattended key: only the unattended sentence adopts it, and \
                 the ordinary sentence is refused",
            );
        } else {
            output.line(&format!("  {}", policy::sentence(digest)));
        }
        Ok(())
    }

    /// `package verify`: the digest first, then the archive is unpacked and checked in a folder
    /// that is removed on every way out.
    pub(super) fn package_verify(&self, output: &mut Output) -> Result<u8> {
        let archive = &self.options.archive;
        if let Some(wanted) = &self.options.sha256 {
            let actual = file_sha256(archive);
            self.interrupts.check()?;
            let actual = actual?;
            if actual != wanted.to_ascii_lowercase() {
                let message = format!(
                    "{} has digest {actual}, not {wanted}",
                    os::path_text(archive)
                );
                return Err(ReleaseError::Integrity(ReleaseIntegrityError {
                    message,
                    kind: Some("package"),
                    version: Value::None,
                    newer_manager: false,
                })
                .into());
            }
        }
        // Python's `TemporaryDirectory` would raise an error of its removal; here it is ignored.
        let temporary = TempTree(mkdtemp(b"workflow-package-", &gettempdir()?)?);
        let release = extract_package(archive, &temporary.0.join("tree"), None);
        // Looked at before either outcome is told.
        self.interrupts.check()?;
        let release = release?;
        let files = release.artifacts()?.len() + release.templates()?.len();
        output.line(&format!(
            "{}: release {}, {files} files, verified",
            os::path_text(archive),
            pyops::text(&release.version)?
        ));
        Ok(0)
    }
}

/// `_would`: a change line of `update` as the dry run says it.
fn would(change: &str) -> Result<String> {
    const VERBS: [(&str, &str); 8] = [
        ("removed", "would remove"),
        ("added", "would add"),
        ("updated", "would update"),
        ("fixed", "would fix"),
        ("created", "would create"),
        ("appended", "would append"),
        ("replaced", "would replace"),
        ("prepended", "would prepend"),
    ];
    let (verb, rest) = change.split_once(' ').unwrap_or((change, ""));
    let Some((_, dry)) = VERBS.iter().find(|(known, _)| *known == verb) else {
        let message = format!(
            "no dry-run verb for the change {}; add {} to _DRY_VERBS",
            Value::Str(change.to_owned()).py_repr()?,
            Value::Str(verb.to_owned()).py_repr()?
        );
        return Err(WorkflowError::builtin("ValueError", message).into());
    };
    Ok(format!("{dry} {rest}"))
}
