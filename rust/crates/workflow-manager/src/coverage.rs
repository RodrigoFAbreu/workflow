//! Port of `workflow_manager/coverage.py`: the release data a report needs beyond the built-in
//! tables, the only place a report reaches for the network.
//!
//! What cannot be read is recorded with its cause, never skipped.

use std::collections::BTreeSet;

use workflow_pyvalue::value::Value;

use crate::compatibility::{
    has_builtin_data, is_comparable, is_inspected, version_key, ReleaseMetadata, BUILTIN_THROUGH,
};
use crate::release::{parse_manifest_manager, ManagerBlock, Release, ReleaseError};
use crate::source::{
    is_strict_version, Deadline, ReleaseCache, ReleaseSource, ReleaseUnavailableError, SourceError,
};

/// Why a version's data could not be had, or the error itself when it is not one of those that
/// mean so.
fn cause(error: SourceError) -> Result<String, SourceError> {
    let unreadable = match &error {
        SourceError::Discovery(_) | SourceError::Unavailable(_) => true,
        SourceError::Release(ReleaseError::Integrity(_)) => true,
        // A refusal of the port's JSON domain is not Python's `ValueError`: Python reads the
        // document.
        SourceError::Release(ReleaseError::Python(e)) => {
            (e.is_a("OSError") || e.is_a("ValueError")) && !e.is_domain_refusal()
        }
        SourceError::NotPublished(_)
        | SourceError::Floor(_)
        | SourceError::Incompatible(_)
        | SourceError::NotPorted(_) => false,
    };
    if unreadable {
        Ok(error.to_string())
    } else {
        Err(error)
    }
}

/// Reads the listing into `metadata` and returns the versions it adds to the candidates.
fn read_listing(
    source: &ReleaseSource,
    repository: &str,
    deadline: &Deadline,
    metadata: &mut ReleaseMetadata,
) -> Result<Vec<String>, SourceError> {
    let listing = match source.listing(repository, deadline) {
        Ok(listing) => listing,
        Err(error) => {
            let listable = match &error {
                SourceError::Discovery(_) | SourceError::Unavailable(_) => true,
                SourceError::Release(ReleaseError::Python(e)) => e.is_a("OSError"),
                _ => false,
            };
            if !listable {
                return Err(error);
            }
            metadata.catalog_incomplete = Some(format!("the listing could not be read: {error}"));
            metadata.listing = "failed".to_owned();
            return Ok(Vec::new());
        }
    };
    let Some(listing) = listing else {
        metadata.listing = "no-listing".to_owned();
        metadata.catalog_incomplete = Some(
            "the source is a URL template and has no listing; name a directory mirror, or leave \
             --release-source unset"
                .to_owned(),
        );
        return Ok(Vec::new());
    };
    let listed = listing.versions.iter().filter(|v| is_strict_version(v));
    metadata.listed = listed.cloned().collect();
    metadata.listing = "read".to_owned();
    let mut candidates = listing.versions;
    for (version, why) in listing.rejected {
        metadata.unreadable.insert(version.clone(), why.to_owned());
        candidates.push(version);
    }
    if !listing.complete {
        metadata.listing = "truncated".to_owned();
        metadata.catalog_incomplete = Some("the listing may be truncated".to_owned());
    }
    Ok(candidates)
}

/// The metadata for a report on `installed` -> `target`; empty (and no network) when both lie
/// within the built-in data.
pub fn gather_metadata(
    cache: &ReleaseCache,
    installed: Option<&str>,
    target: &Release,
    deadline: Option<&Deadline>,
) -> Result<ReleaseMetadata, SourceError> {
    let mut metadata = ReleaseMetadata::default();
    let Value::Str(target_version) = &target.version else {
        return Ok(metadata);
    };
    let target_version = target_version.as_str();
    let Some(installed) = installed.filter(|v| is_comparable(v)) else {
        return Ok(metadata);
    };
    if !is_comparable(target_version) {
        return Ok(metadata);
    }
    let key = |version: &str| version_key(&Value::Str(version.to_owned()));
    let top = key(installed)?.max(key(target_version)?);
    if top <= key(BUILTIN_THROUGH)? {
        return Ok(metadata);
    }
    let own_deadline;
    let deadline = match deadline {
        Some(deadline) => deadline,
        None => {
            own_deadline = Deadline::default();
            &own_deadline
        }
    };
    let mut candidates = BTreeSet::from([installed.to_owned(), target_version.to_owned()]);
    let known = cache.known_local()?;
    candidates.extend(known.into_iter().filter(|v| is_strict_version(v)));
    let source = cache.source.as_ref().filter(|_| cache.discover);
    // Nothing lies between two equal ends: no listing.
    if installed != target_version {
        match source {
            None => {
                metadata.catalog_incomplete =
                    Some("discovery is off (--pinned-only), so no listing was read".to_owned());
            }
            Some(source) => {
                let listed = read_listing(source, &cache.pins.repository, deadline, &mut metadata)?;
                candidates.extend(listed);
            }
        }
    }
    let mut wanted = Vec::new();
    for version in candidates {
        if is_comparable(&version)
            && !has_builtin_data(&version)
            && is_inspected(&version, Some(installed), Some(target_version))?
        {
            wanted.push((key(&version)?, version));
        }
    }
    wanted.sort_by(|a, b| a.0.cmp(&b.0));
    metadata.versions = wanted.into_iter().map(|(_, version)| version).collect();
    for version in &metadata.versions {
        if metadata.unreadable.contains_key(version) {
            continue;
        }
        let block = || -> Result<Option<ManagerBlock>, SourceError> {
            if version == target_version {
                return Ok(target.manager()?);
            }
            let manifest = match cache.cached_manifest(&Value::Str(version.clone()))? {
                Some(manifest) => manifest,
                None => match source {
                    Some(source) => source.inspect(version, Some(deadline))?.manifest,
                    None => return Err(not_cached(version)),
                },
            };
            Ok(parse_manifest_manager(&manifest)?)
        };
        match block() {
            Ok(block) => {
                metadata.blocks.insert(version.clone(), block);
            }
            Err(error) => {
                let why = cause(error)?;
                metadata.unreadable.insert(version.clone(), why);
            }
        }
    }
    Ok(metadata)
}

fn not_cached(version: &str) -> SourceError {
    SourceError::Unavailable(ReleaseUnavailableError {
        message: format!("release {version} is not cached and discovery is off (--pinned-only)"),
        kind: None,
        version: None,
        source: None,
    })
}
