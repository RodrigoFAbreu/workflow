use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;

use super::super::{anchor, iso, load_state, modified_micros, origin, query, walk::removing_ids};
use super::archive::{check_owner, owner, read_index, readable, repository_of, Index, Owner};
use super::*;

const AGAIN: &str = "run `prune` again for a fresh preview";

struct Preview<'a> {
    ids: &'a [&'a str],
    entries: Vec<Value>,
    seen: BTreeMap<&'a str, (u64, i64, i64)>,
    /// OWNER/NAME that each archive has to belong to, as the preview knew it.
    us: Vec<Option<String>>,
    dest: Destination,
    root: PathBuf,
    repository: Value,
}

/// The repository of `id`: that of its pull request when the report has just asked for it, else
/// that of `origin`.
fn us_of<'a>(report: &'a Value, id: &str) -> Option<&'a str> {
    cli_array(&report["finished"])
        .iter()
        .find(|row| row["work_item_id"] == id)
        .map_or(report["repository"].as_str(), |row| {
            repository_of(&row["pull_request"]["url"])
        })
}

fn fingerprint(info: &Metadata) -> (u64, i64, i64) {
    (info.size(), info.mtime(), info.mtime_nsec())
}

fn seen_by_report(entry: &Value, info: &Metadata) -> bool {
    info.is_file()
        && entry["bytes"] == info.size()
        && modified_micros(info).is_some_and(|modified| entry["modified"] == iso(modified))
}

fn interrupted(dest: &Destination, id: &str, initial: bool) -> Failure {
    let left = path_text(&dest.resolved.join(REMOVING).join(id));
    let extra = if initial {
        "; the archive may be the only copy of the leftover's missing entries"
    } else {
        ""
    };
    refuse(
        "removal_interrupted",
        format!("{id} has an interrupted removal under {left}"),
        format!("finish it first with `remove {id} --apply`{extra}"),
    )
}

fn select<'a>(
    context: &ReportContext<'_>,
    repo: &Path,
    ids: &'a [&'a str],
    ttl_days: i64,
    options: &ApplyOptions<'_>,
) -> R<Preview<'a>> {
    for id in ids {
        check_id(
            id,
            "prune",
            "pass the ids exactly as the report's `archives` lists them",
        )?;
    }
    check_platform(context)?;
    let root = py_realpath(repo).map_err(PythonError::from)?;
    let base = archive_base(options.archive_root, context)?;
    let report = build_report(
        context,
        &root,
        &ReportOptions {
            archive_root: &base,
            ttl_days,
            now: options.now,
            review_root: None,
        },
    )?;
    let dest = select_destination(&root, &report, &base, "prune")?;
    let listed: BTreeMap<_, _> = cli_array(&report["archives"])
        .iter()
        .map(|entry| (cli_text(&entry["work_item_id"]), entry))
        .collect();
    let picked = ids
        .iter()
        .map(|&id| {
            listed.get(id).copied().ok_or_else(|| {
                refuse(
                    "not_in_report",
                    format!("{id}{ARCHIVE_SUFFIX} is not an archive the report lists"),
                    "prune only archives the report lists",
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    for id in ids {
        if cli_array(&report["removing"])
            .iter()
            .any(|entry| entry == *id)
        {
            return Err(interrupted(&dest, id, true));
        }
    }
    let repository = cli_text(&report["repository"]);
    let index = readable(dest.dir().map_or_else(|| Ok(Index::default()), read_index));
    let us: Vec<_> = ids.iter().map(|id| us_of(&report, id)).collect();
    for ((id, entry), us) in ids.iter().zip(&picked).zip(&us) {
        if !matches!(cli_text(&entry["item"]), "open" | "recent") {
            check_owner(owner(&index, id, *us), id, *us, repository)?;
        }
    }
    for entry in &picked {
        if entry["prunable"] != true {
            return Err(refuse(
                "not_prunable",
                format!(
                    "{} is {} days old, not above the time to live of {ttl_days} days",
                    cli_text(&entry["name"]),
                    entry["age_days"]
                ),
                "it becomes prunable when it is older than the time to live",
            ));
        }
    }
    for (id, entry) in ids.iter().zip(&picked) {
        let item = cli_text(&entry["item"]);
        if !matches!(item, "finished" | "other") {
            return Err(refuse(
                "item_not_finished",
                format!("{id} is {item}: its archive may be the only copy of its review folder"),
                "wait until the report classes the item `finished`",
            ));
        }
    }
    let mut seen = BTreeMap::new();
    let mut entries = Vec::new();
    for (&id, entry) in ids.iter().zip(picked) {
        let name = cli_text(&entry["name"]);
        let info = match dest.dir() {
            Some(dir) => probe("prune.preview")
                .and_then(|()| lstat_raw(dir, name))
                .map_err(|error| unexaminable(&error, name, &[], &dest, ids))?,
            None => None,
        };
        let Some(info) = info.filter(|info| seen_by_report(entry, info)) else {
            return Err(refuse(
                "archive_changed",
                format!("{name} is not the file the report saw"),
                format!("{AGAIN}; nothing was removed"),
            ));
        };
        seen.insert(id, fingerprint(&info));
        entries.push(json!({"work_item_id": id, "name": name, "path": path_text(&dest.resolved.join(name)),
            "bytes": entry["bytes"], "modified": entry["modified"], "age_days": entry["age_days"], "item": entry["item"]}));
    }
    Ok(Preview {
        ids,
        entries,
        seen,
        us: us.into_iter().map(|us| us.map(str::to_owned)).collect(),
        dest,
        root,
        repository: report["repository"].clone(),
    })
}

fn stop_after(removed: &[&str], pending: &[&str], why: &str) -> String {
    let list = |ids: &[&str]| {
        if ids.is_empty() {
            "none".into()
        } else {
            ids.join(", ")
        }
    };
    format!(
        "{why}; removed: {}; not removed: {}",
        list(removed),
        list(pending)
    )
}

fn prune_failed(dest: &Destination, removed: &[&str], pending: &[&str], why: &str) -> Failure {
    refuse(
        "prune_failed",
        stop_after(removed, pending, why),
        format!(
            "check the permissions of {}; {AGAIN}",
            path_text(&dest.resolved)
        ),
    )
}

fn unexaminable(
    error: &io::Error,
    name: &str,
    removed: &[&str],
    dest: &Destination,
    pending: &[&str],
) -> Failure {
    prune_failed(
        dest,
        removed,
        pending,
        &format!("{name} could not be examined: {}", detail(error)),
    )
}

impl<'a> Preview<'a> {
    fn check_unchanged(
        &self,
        dir: &File,
        entry: &Value,
        removed: &[&str],
        pending: &[&str],
    ) -> R<()> {
        let name = cli_text(&entry["name"]);
        let info = probe("prune.lstat")
            .and_then(|()| lstat_raw(dir, name))
            .map_err(|error| unexaminable(&error, name, removed, &self.dest, pending))?;
        if !info.is_some_and(|info| {
            info.is_file() && fingerprint(&info) == self.seen[cli_text(&entry["work_item_id"])]
        }) {
            return Err(refuse(
                "archive_changed",
                stop_after(
                    removed,
                    pending,
                    &format!("{name} changed after the preview"),
                ),
                AGAIN,
            ));
        }
        Ok(())
    }

    /// Every archive still belongs to the repository of the preview, and to the one that `origin`
    /// and the pull requests name now.
    fn check_owners(&self, context: &ReportContext<'_>, dir: &File) -> R<()> {
        let index = readable(read_index(dir));
        let origin = origin(context, &self.root)?;
        let state = load_state(&self.root)?;
        for ((id, entry), before) in self.ids.iter().zip(&self.entries).zip(&self.us) {
            let before = before.as_deref();
            check_owner(owner(&index, id, before), id, before, &origin)?;
            let facts;
            let now = if entry["item"] == "finished" {
                facts = match anchor(&state["work_items"][*id]) {
                    Some(commit) => query(context, &self.root, commit)?,
                    None => json!("no_anchor"),
                };
                if let Some(reason) = facts.as_str() {
                    let why = format!("its pull request could not be read again ({reason})");
                    check_owner(Owner::Unproven(why), id, before, &origin)?;
                }
                repository_of(&facts["pr"]["url"])
            } else {
                Some(&*origin)
            };
            check_owner(owner(&index, id, now), id, now, &origin)?;
        }
        Ok(())
    }

    fn delete(&self, dir: &File) -> R<Vec<&'a str>> {
        let mut removed = Vec::new();
        for (position, entry) in self.entries.iter().enumerate() {
            let pending = &self.ids[position..];
            probe("prune.check")?;
            self.check_unchanged(dir, entry, &removed, pending)?;
            let name = cli_text(&entry["name"]);
            let path = at(dir, name)?;
            probe("prune.unlink")
                .and_then(|()| fs::remove_file(path))
                .map_err(|error| {
                    prune_failed(
                        &self.dest,
                        &removed,
                        pending,
                        &format!("{name} could not be removed: {}", detail(&error)),
                    )
                })?;
            removed.push(self.ids[position]);
            probe("prune.sync")
                .and_then(|()| dir.sync_all())
                .map_err(|error| {
                    prune_failed(
                        &self.dest,
                        &removed,
                        &pending[1..],
                        &format!(
                            "{name} is removed, but its durability is unconfirmed: {}",
                            detail(&error)
                        ),
                    )
                })?;
        }
        Ok(removed)
    }

    fn apply(&self, context: &ReportContext<'_>) -> R<Vec<&'a str>> {
        let dir = self.dest.dir().expect("archives were examined");
        lock(dir, "`archive`, `remove` or `prune`")?;
        let result = (|| {
            probe("prune.recheck")?;
            let mut errors = ReadErrors::new();
            let leftovers = removing_ids(&self.dest.resolved, &mut errors);
            for &id in self.ids {
                if leftovers.iter().any(|item| item == id) {
                    return Err(interrupted(&self.dest, id, false));
                }
            }
            if let Some((_, (path, why))) = errors.first_key_value() {
                return Err(refuse(
                    "unreadable",
                    format!("{path} cannot be read ({why})"),
                    "repair it; the engine does not prune from a partial view",
                ));
            }
            self.check_owners(context, dir)?;
            for entry in &self.entries {
                self.check_unchanged(dir, entry, &[], self.ids)?;
            }
            self.delete(dir)
        })();
        let _ = dir.unlock();
        result
    }
}

pub fn prune_archives(
    context: &ReportContext<'_>,
    repo: &Path,
    ids: &[String],
    ttl_days: i64,
    options: &ApplyOptions<'_>,
) -> Result<Value, ReportError> {
    backstop(prune(context, repo, ids, ttl_days, options), "prune", AGAIN)
}

fn prune(
    context: &ReportContext<'_>,
    repo: &Path,
    ids: &[String],
    ttl_days: i64,
    options: &ApplyOptions<'_>,
) -> R<Value> {
    let ids: Vec<_> = ids
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if ids.is_empty() {
        return Err(refuse(
            "usage",
            "at least one work item id is required",
            "pass one or more ids",
        ));
    }
    let preview = select(context, repo, &ids, ttl_days, options)?;
    let removed = if options.apply {
        preview.apply(context)?
    } else {
        Vec::new()
    };
    let bytes: u64 = preview
        .entries
        .iter()
        .filter(|entry| removed.contains(&cli_text(&entry["work_item_id"])))
        .map(|entry| entry["bytes"].as_u64().expect("archive size"))
        .sum();
    Ok(
        json!({"schema_version": 1, "kind": "retention-prune", "mode": mode(options),
        "generated_at": iso(options.now), "repository": preview.repository, "archive_dir": path_text(&preview.dest.resolved),
        "ttl_days": ttl_days, "archives": preview.entries, "index": path_text(&preview.dest.resolved.join(INDEX)),
        "result": {"removed": removed, "bytes": bytes}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;

    /// `_seen_by_report`: an archive is a regular file of the size and the time that the report
    /// saw. A folder or a link with the same two is not that archive.
    #[test]
    fn only_a_regular_file_is_the_archive_of_the_report() {
        let dir = TestDir::new("prune-seen");
        fs::write(dir.join("file"), "abc").unwrap();
        fs::create_dir(dir.join("folder")).unwrap();
        std::os::unix::fs::symlink("file", dir.join("link")).unwrap();
        for (name, same) in [("file", true), ("folder", false), ("link", false)] {
            let info = fs::symlink_metadata(dir.join(name)).unwrap();
            let entry =
                json!({"bytes": info.size(), "modified": iso(modified_micros(&info).unwrap())});
            assert_eq!(seen_by_report(&entry, &info), same, "{name}");
            let other = json!({"bytes": info.size() + 1, "modified": entry["modified"]});
            assert!(!seen_by_report(&other, &info), "{name}: another size");
        }
    }
}
