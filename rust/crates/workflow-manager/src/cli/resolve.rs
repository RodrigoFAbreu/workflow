//! Resolving a release (`D-CLI`).

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use workflow_core::pyargparse::os_args;
use workflow_core::pyfmt::os;
use workflow_pyvalue::value::Value;

use super::failure::{Raised, Result};
use super::{io, refuse_unparseable_record, Cli};
use crate::advice;
use crate::compatibility::{has_builtin_data, Destinations, Dropped, ReleaseMetadata};
use crate::installation::{is_managed, Installation};
use crate::pyops;
use crate::release::{
    manager_version_ok, parse_manifest_manager, version_key, Release, ReleaseError,
};
use crate::source::{
    cache_root, incompatible, local_release, pinned_only, Admit, Chooser, Origin, ReleaseCache,
    ReleaseFloorError, ReleaseNotPublishedError, ReleaseSource, SnapshotRelease, SourceError,
    AVAILABILITY_KINDS,
};

type Sourced<T> = std::result::Result<T, SourceError>;

fn none_pinned() -> SourceError {
    SourceError::NotPublished(ReleaseNotPublishedError {
        message: "no Workflow release is published: this Manager pins none".to_owned(),
        kind: "none-pinned",
        origin: Origin::Option,
    })
}

impl Cli<'_> {
    /// Whether a release with no pin may be installed (`--pinned-only` says not).
    pub(super) fn discovering(&self) -> bool {
        !pinned_only(self.options.pinned_only, &|name| std::env::var_os(name))
    }

    pub(super) fn cache_root(&self) -> Sourced<PathBuf> {
        let named = self.cache_root_path();
        Ok(cache_root(named.as_deref(), &|name| {
            std::env::var_os(name)
        })?)
    }

    pub(super) fn cache_without_source(&self) -> Result<ReleaseCache<'_>> {
        let mut cache = ReleaseCache::new(&self.cache_root()?, None, self.pins);
        cache.interrupts = Some(self.interrupts);
        Ok(cache)
    }

    /// `_cache`
    pub(super) fn cache<'c>(&'c self, admit: Option<Admit<'c>>) -> Result<ReleaseCache<'c>> {
        let root = self.cache_root()?;
        let option = self.args().release_source.as_deref().map(os_args::decode);
        let source = ReleaseSource::select(
            option.as_deref(),
            &|name| std::env::var_os(name),
            &self.transport,
        )?;
        let mut cache = ReleaseCache::new(&root, Some(source), self.pins);
        cache.discover = self.discovering();
        cache.admit = admit;
        cache.interrupts = Some(self.interrupts);
        Ok(cache)
    }

    /// The releases of the `--manager-root` alias's checkout, oldest first; none without it.
    pub(super) fn alias_releases(&self) -> Result<Vec<(String, PathBuf)>> {
        let Some(checkout) = &self.args().manager_root else {
            return Ok(Vec::new());
        };
        let base = os::py_join(checkout, Path::new("distribution/workflow"));
        if !base.is_dir() {
            return Ok(Vec::new());
        }
        let oserror = |e: std::io::Error| Raised::from(os::oserror(&e, Some(&base), None));
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&base).map_err(oserror)? {
            names.push(entry.map_err(oserror)?.file_name());
        }
        names.sort();
        let mut found = Vec::new();
        for name in names {
            let folder = os::py_join(&base, Path::new(&name));
            let name = os::path_text(Path::new(&name));
            found.push((version_key(&name)?, name, folder));
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));
        let held =
            |folder: &PathBuf| os::py_is_file(&os::py_join(folder, Path::new("manifest.json")));
        let releases = found.into_iter().filter(|(_, _, folder)| held(folder));
        Ok(releases.map(|(_, name, folder)| (name, folder)).collect())
    }

    /// The newest pinned version, else the newest alias checkout version.
    pub(super) fn default_version(&self) -> Result<String> {
        let mut versions = self.pins.versions()?;
        if versions.is_empty() {
            versions = self.alias_releases()?.into_iter().map(|(v, _)| v).collect();
        }
        match versions.pop() {
            Some(version) => Ok(version),
            None => Err(none_pinned().into()),
        }
    }

    /// The release `version` (default: the newest) as a verified private snapshot.
    /// `destinations` is where a read-only command puts the snapshot; `check` whether a fetched
    /// release must be one this Manager can use before it is stored.
    pub(super) fn resolve(
        &self,
        version: Option<&Value>,
        destinations: Option<&Destinations>,
        check: bool,
    ) -> Result<SnapshotRelease> {
        let parent = destinations.map(|d| d.snapshot_parent.as_path());
        // A record's `null` is Python's `None`: no version is asked for.
        let version = version.filter(|version| **version != Value::None);
        if let Some(directory) = &self.args().release_dir {
            let release = local_release(directory, version, self.pins, parent)?;
            *self.release_dir_version.borrow_mut() = release.version.clone();
            return Ok(release);
        }
        let version = match version {
            Some(version) => version.clone(),
            None => Value::Str(self.default_version()?),
        };
        let candidates = self.alias_releases()?;
        pyops::require_hashable(&version)?;
        if let Value::Str(name) = &version {
            if let Some((_, folder)) = candidates.iter().find(|(known, _)| known == name) {
                return Ok(local_release(folder, Some(&version), self.pins, parent)?);
            }
        }
        let admit = |release: &Release| self.require_compatible(release);
        let admit: Option<Admit> = if check { Some(&admit) } else { None };
        let cache = self.cache(admit)?;
        Ok(cache.resolve(&version, parent, destinations.is_some())?)
    }

    /// The `min_manager_version` of `release` when this Manager is older than it.
    fn needs_newer_manager(
        &self,
        release: &Release,
    ) -> std::result::Result<Option<String>, ReleaseError> {
        if matches!(&release.version, Value::Str(v) if has_builtin_data(v)) {
            return Ok(None);
        }
        let minimum = release
            .manager()?
            .and_then(|block| block.min_manager_version);
        let ok = manager_version_ok(minimum.as_deref(), self.version)?;
        Ok(minimum.filter(|_| !ok))
    }

    fn require_compatible(&self, release: &Release) -> Sourced<()> {
        match self.needs_newer_manager(release) {
            Ok(None) => Ok(()),
            Ok(Some(needs)) => {
                let version = pyops::text(&release.version)?;
                Err(SourceError::Incompatible(incompatible(
                    &version,
                    &needs,
                    self.version,
                )))
            }
            Err(ReleaseError::Integrity(mut error)) => {
                if error.version == Value::None {
                    error.version = release.version.clone();
                }
                Err(ReleaseError::Integrity(error).into())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// `_resolve` for a command that refuses a release needing a newer Manager or carrying a
    /// bad `manager` block.
    pub(super) fn resolve_compatible(
        &self,
        version: Option<&Value>,
        destinations: Option<&Destinations>,
    ) -> Result<SnapshotRelease> {
        let release = self.resolve(version, destinations, true)?;
        self.require_compatible(&release)?;
        Ok(release)
    }

    /// `status` and `verify` only read, so a release that needs a newer Manager is a note.
    pub(super) fn note_release_needs(&self, release: &Release) -> Result<()> {
        let needs = match self.needs_newer_manager(release) {
            Ok(Some(needs)) => needs,
            Ok(None) | Err(ReleaseError::Integrity(_)) => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let version = pyops::text(&release.version)?;
        let refusal = incompatible(&version, &needs, self.version);
        io::note(&format!("workflow-manager: note: {}", refusal.message))?;
        Ok(())
    }

    /// The installed release, a floor for a choice.
    pub(super) fn floor(&self) -> Result<Option<String>> {
        let Some(target) = self.args().target.as_deref().filter(|t| is_managed(t)) else {
            return Ok(None);
        };
        // The command itself reports a damaged record.
        let Ok(record) = Installation::read(target) else {
            return Ok(None);
        };
        refuse_unparseable_record(&record.workflow_version)?;
        Ok(Some(pyops::text(&record.workflow_version)?))
    }

    /// Whether the command means "the newest usable release": no version, no directory.
    pub(super) fn chooses(&self) -> bool {
        self.args().release_version.is_none() && self.args().release_dir.is_none()
    }

    fn floor_error(
        &self,
        installed: &str,
        chooser: &Chooser,
        blocked: &[String],
    ) -> Result<SourceError> {
        let (kind, reason) = if let Some(first) = blocked.first() {
            (
                "archive",
                format!("the archive of {first} could not be fetched"),
            )
        } else if !chooser.cache.discover {
            let newest = chooser.cache.pins.versions()?.pop();
            let newest = newest.unwrap_or_else(|| "none".to_owned());
            let reason = format!(
                "--pinned-only offers only the releases this Manager pins, and the newest of them \
                 is {newest}"
            );
            ("pinned-only", reason)
        } else if chooser.offline.is_some() {
            (
                "offline",
                "could not look for newer releases (offline)".to_owned(),
            )
        } else {
            (
                "none-at-floor",
                "the release source offers no release at or above it".to_owned(),
            )
        };
        Ok(SourceError::Floor(ReleaseFloorError {
            message: format!(
                "no usable release at or above the installed Workflow {installed}: {reason}"
            ),
            kind,
            installed: installed.to_owned(),
            version: blocked.first().cloned(),
            needs: None,
        }))
    }

    /// [`Cli::choose_and_resolve`] for a command that only reads the repository.
    pub(super) fn choose_readonly(
        &self,
        floor: Option<&str>,
        installed: Option<&str>,
    ) -> Result<(SnapshotRelease, Destinations)> {
        let (release, destinations) = self.choose_and_resolve(floor, installed, true)?;
        let destinations = destinations.expect("a read-only choice plans its destinations");
        Ok((release, destinations))
    }

    /// Choose the newest usable release and acquire it. Candidates are walked newest first; an
    /// availability failure skips one with a line, an integrity failure refuses. A `readonly`
    /// choice plans the destinations of each candidate and writes no cache lock.
    pub(super) fn choose_and_resolve(
        &self,
        floor: Option<&str>,
        installed: Option<&str>,
        readonly: bool,
    ) -> Result<(SnapshotRelease, Option<Destinations>)> {
        let cache = self.cache(None)?;
        let local = self.alias_releases()?.into_iter().map(|(v, _)| v);
        let mut chooser = Chooser::new(&cache, local, floor);
        let mut first_error = None;
        let mut blocked = Vec::new();
        let mut skipped = Vec::new();
        for version in chooser.by_ref() {
            let version = version?;
            self.interrupts.check()?;
            let destinations = match readonly {
                true => {
                    let mut leaves = vec![version.clone()];
                    if let Some(installed) = installed.filter(|i| !i.is_empty()) {
                        leaves.push(installed.to_owned());
                    }
                    Some(self.plan_destinations(&leaves)?)
                }
                false => None,
            };
            let named = Value::Str(version.clone());
            match self.resolve_compatible(Some(&named), destinations.as_ref()) {
                Ok(release) => {
                    if let Some(error) = skipped.first() {
                        note_incompatible(error)?;
                    }
                    return Ok((release, destinations));
                }
                Err(Raised::Source(SourceError::Incompatible(error))) => skipped.push(error),
                Err(Raised::Source(SourceError::Unavailable(error)))
                    if error.kind.is_some_and(|k| AVAILABILITY_KINDS.contains(&k)) =>
                {
                    io::note(&format!(
                        "workflow-manager: could not fetch release {version}: {}; trying an older \
                         one",
                        error.message
                    ))?;
                    blocked.push(version);
                    first_error.get_or_insert(error);
                }
                Err(error) => return Err(error),
            }
        }
        if let Some(newest) = skipped.into_iter().next() {
            let Some(floor) = floor else {
                return Err(SourceError::Incompatible(newest).into());
            };
            return Err(SourceError::Floor(ReleaseFloorError {
                message: format!(
                    "no usable release at or above the installed Workflow {floor}: {}",
                    newest.message
                ),
                kind: "manager",
                installed: floor.to_owned(),
                version: Some(newest.version),
                needs: Some(newest.needs),
            })
            .into());
        }
        if let Some(floor) = floor.filter(|_| chooser.cut_by_floor) {
            return Err(self.floor_error(floor, &chooser, &blocked)?.into());
        }
        Err(match first_error {
            Some(error) => SourceError::Unavailable(error).into(),
            None => none_pinned().into(),
        })
    }

    /// The release a report about the target is measured against: the one named, else the one
    /// it records, never whatever is newest.
    pub(super) fn release_for_target(&self) -> Result<Option<SnapshotRelease>> {
        if let Some(version) = &self.args().release_version {
            let version = Value::Str(version.clone());
            return self.resolve(Some(&version), None, false).map(Some);
        }
        let target = self.target();
        if !is_managed(target) {
            return Ok(None);
        }
        let installed = self.recorded()?;
        // A named release directory is the release asked for.
        if self.args().release_dir.is_none() {
            refuse_unparseable_record(&installed)?;
        }
        self.resolve(Some(&installed), None, false).map(Some)
    }

    /// `explicit_latest`'s `needs`: what keeps a release this Manager cannot use out of an
    /// explicit run's latest. An error goes to `failed`.
    pub(super) fn latest_filter<'f>(
        &'f self,
        cache: &'f ReleaseCache<'f>,
        metadata: &'f ReleaseMetadata,
        pins: &'f [String],
        default: Option<&'f str>,
        failed: &'f RefCell<Option<Raised>>,
    ) -> impl Fn(&str) -> Option<Dropped> + 'f {
        let judged = move |version: &str| -> Result<Option<Dropped>> {
            if has_builtin_data(version) {
                return Ok(None);
            }
            let block = match metadata.blocks.get(version) {
                Some(block) => block.clone(),
                None => {
                    let named = Value::Str(version.to_owned());
                    let Some(manifest) = cache.cached_manifest(&named)? else {
                        let kept = default == Some(version) || pins.iter().any(|p| p == version);
                        return Ok((!kept).then_some(Dropped::Unreadable));
                    };
                    match parse_manifest_manager(&manifest) {
                        Ok(block) => block,
                        Err(ReleaseError::Integrity(error)) => {
                            return Ok(Some(match error.newer_manager {
                                true => Dropped::NewerBlock,
                                false => Dropped::MalformedBlock,
                            }))
                        }
                        Err(error) => return Err(error.into()),
                    }
                }
            };
            let minimum = block.and_then(|b| b.min_manager_version);
            let ok = manager_version_ok(minimum.as_deref(), self.version)?;
            Ok(minimum.filter(|_| !ok).map(Dropped::Minimum))
        };
        move |version| match judged(version) {
            Ok(why) => why,
            Err(error) => {
                failed.borrow_mut().get_or_insert(error);
                None
            }
        }
    }
}

/// The first release that was skipped because it needs a newer Manager.
fn note_incompatible(
    error: &crate::source::ReleaseIncompatibleError,
) -> std::result::Result<(), workflow_core::errors::WorkflowError> {
    io::note(&format!(
        "workflow-manager: {}; to install it, upgrade the Manager first ({})",
        error.message,
        advice::update_manager_page()
    ))
}
