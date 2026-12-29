use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;

use crate::pyfmt::os::str_units;

use super::*;

const NOTHING_RENAMED: &str = "this run renamed nothing: the review folder is where it was before it started; repair the cause, then run the same command again";
const NOTHING_MOVED: &str = "nothing was moved or deleted";

fn stopped(code: &str, why: &str, deleted: usize, place: &str, id: &str) -> Failure {
    let extra = if code == "remove_failed" {
        format!("; check the permissions of `.removing/{id}`")
    } else {
        String::new()
    };
    refuse(code, format!("{why}; stopped after deleting {deleted} entries, each proven archived; the rest is in {place}"),
        format!("run `remove {id} --apply` again{extra}"))
}

struct Deletion<'a> {
    known: BTreeMap<&'a [u8], &'a Record>,
    deleted: usize,
    place: &'a str,
    id: &'a str,
}

impl Deletion<'_> {
    fn fail(&self, code: &str, why: &str) -> Failure {
        stopped(code, why, self.deleted, self.place, self.id)
    }

    fn walk_failed(&self, error: &io::Error) -> Failure {
        if matches!(error.raw_os_error(), Some(2 | 20)) {
            self.fail("folder_changed", &format!("{} vanished", self.id))
        } else {
            self.fail(
                "remove_failed",
                &format!("{} cannot be read ({})", self.id, why(error)),
            )
        }
    }

    fn remove_dir(&mut self, path: &Path, shown: &str) -> R<()> {
        fs::remove_dir(path).map_err(|error| {
            let code = if error.kind() == io::ErrorKind::DirectoryNotEmpty {
                "folder_changed"
            } else {
                "remove_failed"
            };
            self.fail(
                code,
                &format!("{shown} cannot be removed ({})", why(&error)),
            )
        })?;
        self.deleted += 1;
        Ok(())
    }

    fn walk(&mut self, dir: &File, rel: &[u8]) -> R<()> {
        let listing = fs::read_dir(fd_path(dir))
            .and_then(|entries| {
                entries
                    .map(|entry| entry.map(|entry| entry.file_name()))
                    .collect::<io::Result<Vec<_>>>()
            })
            .map_err(|error| self.walk_failed(&error))?;
        for name in &listing {
            let path = at(dir, name)?;
            let Ok(info) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !info.is_dir() {
                continue;
            }
            // Bottom-up fwalk without onerror skips a nested open failure.
            let Ok(child) = open_directory(&path) else {
                continue;
            };
            let opened = child.metadata().map_err(|error| self.walk_failed(&error))?;
            if identity(&opened) == identity(&info) {
                self.walk(&child, &relative(rel, name))?;
            }
        }
        let mut names = listing;
        names.sort_by_cached_key(|name| str_units(name.as_bytes()));
        for name in names {
            let path = at(dir, &name)?;
            let bytes = relative(rel, &name);
            let shown = path_text(Path::new(OsStr::from_bytes(&bytes)));
            let info = fs::symlink_metadata(&path).map_err(|error| {
                self.fail(
                    "folder_changed",
                    &format!("{shown} vanished ({})", why(&error)),
                )
            })?;
            let expected = self.known.get(bytes.as_slice()).copied();
            if info.is_dir() {
                if !expected.is_some_and(|entry| entry.kind == Kind::Directory) {
                    return Err(self.fail(
                        "folder_changed",
                        &format!("{shown} is a directory that was not verified"),
                    ));
                }
                self.remove_dir(&path, &shown)?;
                continue;
            }
            let changed = || {
                self.fail(
                    "folder_changed",
                    &format!("{shown} is not the entry that was verified"),
                )
            };
            let (Some(kind), Some(expected)) = (tar::kind_of(&info), expected) else {
                return Err(changed());
            };
            if tar::comparable(&tar::record(bytes, kind, &info, None)) != tar::comparable(expected)
            {
                return Err(changed());
            }
            if kind == Kind::Symlink {
                let read = fs::read_link(&path);
                #[cfg(test)]
                let read = crate::retention_archive::AFTER_READLINK.with(|hook| {
                    match hook.borrow_mut().as_mut() {
                        Some(hook) => hook(&name).and(read),
                        None => read,
                    }
                });
                let target = read.map_err(|error| {
                    let message = why(&error);
                    if matches!(error.raw_os_error(), Some(2 | 22)) {
                        self.fail(
                            "folder_changed",
                            &format!("{shown} changed while it was read ({message})"),
                        )
                    } else {
                        self.fail("unreadable", &format!("{shown} cannot be read ({message})"))
                    }
                })?;
                if Some(target.as_os_str().as_bytes()) != expected.target.as_deref() {
                    return Err(changed());
                }
            }
            fs::remove_file(path).map_err(|error| {
                self.fail(
                    "remove_failed",
                    &format!("{shown} cannot be deleted ({})", why(&error)),
                )
            })?;
            self.deleted += 1;
        }
        Ok(())
    }
}

fn relative(rel: &[u8], name: &OsStr) -> Vec<u8> {
    if rel.is_empty() {
        name.as_bytes().to_vec()
    } else {
        tar::expected_name(rel, name.as_bytes())
    }
}

fn identity(info: &Metadata) -> (u64, u64) {
    (info.dev(), info.ino())
}

fn remove_tree(parent: &File, id: &str, records: &[Record], place: &str) -> R<()> {
    let mut deletion = Deletion {
        known: records
            .iter()
            .map(|record| (record.path.as_slice(), record))
            .collect(),
        deleted: 0,
        place,
        id,
    };
    let path = at(parent, id)?;
    let info = fs::symlink_metadata(&path).map_err(|error| deletion.walk_failed(&error))?;
    if info.is_dir() {
        let dir = open_directory(&path).map_err(|error| deletion.walk_failed(&error))?;
        let opened = dir
            .metadata()
            .map_err(|error| deletion.walk_failed(&error))?;
        if identity(&opened) == identity(&info) {
            deletion.walk(&dir, b"")?;
        }
    }
    deletion.remove_dir(&path, id)
}

fn drop_container(dir: &File) {
    let _ = at(dir, REMOVING)
        .and_then(fs::remove_dir)
        .and_then(|()| dir.sync_all());
}

fn restore(
    removing: &File,
    ai: Option<&File>,
    id: &str,
    removing_place: &Path,
    ai_place: &Path,
) -> R<()> {
    let left = path_text(removing_place);
    let shown = path_text(ai_place);
    let Some(ai) = ai else {
        return Err(refuse(
            "restore_failed",
            format!(
                "{} is absent, so the folder was not moved back: it stays in {left}",
                path_text(ai_place.parent().expect("review parent"))
            ),
            format!("create `.ai-review`, then `mv` the folder from {left} to {shown}"),
        ));
    };
    let compare =
        || format!("compare the two by hand, move one aside, then `mv` {left} to {shown}");
    if lstat_at(
        ai,
        id,
        ai_place,
        "restore_failed",
        &format!("the folder stays in {left}; once it is readable `mv` it to {shown}"),
    )?
    .is_some()
    {
        return Err(refuse(
            "restore_failed",
            format!("{shown} exists, so nothing was moved back: the folder stays in {left}"),
            compare(),
        ));
    }
    let source = at(removing, id)?;
    let target = at(ai, id)?;
    probe("restore.rename").and_then(|()| fs::rename(source, target)).map_err(|error| {
        if matches!(error.raw_os_error(), Some(39 | 17 | 20)) {
            return refuse("restore_failed", format!("{shown} is in the way, so nothing was moved back: the folder stays in {left}"), compare());
        }
        refuse("restore_failed", format!("the folder could not be renamed back ({}): it is in {left}", why(&error)),
            format!("`mv` {left} to {shown} by hand"))
    })?;
    let where_ = format!("the folder is back in {shown}, not confirmed durable");
    sync(
        ai,
        ".ai-review",
        "restore_failed",
        &where_,
        "restore.sync_review",
    )?;
    sync(
        removing,
        REMOVING,
        "restore_failed",
        &where_,
        "restore.sync_removing",
    )
}

fn open_removing(dir: &File, create: bool) -> R<Option<File>> {
    let path = at(dir, REMOVING)?;
    match open_directory(&path) {
        Ok(dir) => Ok(Some(dir)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if !create {
                return Ok(None);
            }
            mkdir(&path)
                .and_then(|()| open_directory(&path))
                .map(Some)
                .map_err(|error| {
                    refuse(
                        "place_failed",
                        format!("{REMOVING} cannot be created: {}", why(&error)),
                        "check the permissions and free space of the archive directory",
                    )
                })
        }
        Err(error) => Err(refuse(
            "unreadable",
            format!("{REMOVING} cannot be opened: {}", why(&error)),
            "repair it; the engine does not remove from a partial view",
        )),
    }
}

fn judge_removal_archive(finished: &Finished, id: &str) -> R<u64> {
    let dest = &finished.dest;
    let name = format!("{id}{ARCHIVE_SUFFIX}");
    let (info, index) = if let Some(dir) = dest.dir() {
        let index = archive::read_index(dir)?;
        (
            lstat_at(
                dir,
                &name,
                &dest.resolved.join(&name),
                "unreadable",
                NOTHING,
            )?
            .filter(Metadata::is_file),
            index,
        )
    } else {
        (None, archive::Index::default())
    };
    let missing = match (info, index.contains(id)) {
        (Some(info), true) => {
            let us = finished.us();
            archive::check_owner(index.owner(id, us), id, us, cli_text(&finished.repository))?;
            return Ok(info.size());
        }
        (Some(_), false) => "its line in index.jsonl",
        (None, true) => "the archive file",
        (None, false) => "the archive file and its line in index.jsonl",
    };
    Err(refuse("not_archived", format!("{id} has no verified archive: {missing} is missing"),
        format!("run `archive {id} --apply` first; the engine never removes a folder without an archive")))
}

fn cross_device() -> Failure {
    refuse("cross_device", ".ai-review and the archive directory are on different file systems",
        "run the engine by hand with an --archive-root on the repository's file system (archive there, then remove), or leave the folder; nothing was moved")
}

fn has_leftover(dest: &Destination, id: &str) -> bool {
    let removing = dest.dir().and_then(|dir| {
        at(dir, REMOVING)
            .and_then(|path| open_directory(&path))
            .ok()
    });
    is_real_dir(removing.as_ref(), id)
}

fn note(error: Failure, dest: Option<&Destination>, id: &str) -> Failure {
    let error = match error {
        Failure::Io(error) => stray("remove", &error, NOTHING_RENAMED),
        other => other,
    };
    if let (Failure::Report(ReportError::Refused(error)), Some(dest)) = (&error, dest) {
        let mut error = error.clone();
        let left = path_text(&dest.resolved.join(REMOVING).join(id));
        let note = format!("an earlier run's leftover is untouched in {left}; once this is resolved, run `remove {id} --apply` again");
        if has_leftover(dest, id)
            && error.code != "leftover_conflict"
            && !error.next_step.contains(&note)
        {
            error.next_step.push_str("; ");
            error.next_step.push_str(&note);
        }
        return Failure::Report(ReportError::Refused(error));
    }
    error
}

struct Selection {
    finished: Finished,
    removing: Option<File>,
    leftover: bool,
    folder_path: PathBuf,
    entries: Vec<Record>,
    program: OsString,
    archive_bytes: u64,
}

fn select(
    context: &ReportContext<'_>,
    repo: &Path,
    id: &str,
    options: &ApplyOptions<'_>,
) -> R<Selection> {
    let finished = select_finished(context, repo, id, options, "remove")
        .map_err(|error| note(error, None, id))?;
    let facts = || {
        let archive_bytes = judge_removal_archive(&finished, id)?;
        let dir = finished.dest.dir().expect("verified archive");
        git_tracked(context, &finished.root, id, "remove")?;
        let removing = open_removing(dir, false)?;
        let left = finished.dest.resolved.join(REMOVING).join(id);
        let ai_place = finished.root.join(".ai-review").join(id);
        let leftover = match &removing {
            Some(dir) => lstat_at(dir, id, &left, "unreadable", NOTHING)?.is_some(),
            None => false,
        };
        let in_place = match &finished.review {
            Some(dir) => lstat_at(dir, id, &ai_place, "unreadable", NOTHING)?.is_some(),
            None => false,
        };
        if let Some(removing) = removing.as_ref().filter(|_| leftover) {
            let real = lstat_at(removing, id, &left, "unreadable", NOTHING)?
                .is_some_and(|meta| meta.is_dir());
            if !real || in_place {
                let why = if real {
                    format!("{} exists too", path_text(&ai_place))
                } else {
                    "it is not a real directory".into()
                };
                return Err(refuse(
                    "leftover_conflict",
                    format!("{} cannot be resumed: {why}", path_text(&left)),
                    "compare the two by hand and move one aside; nothing was moved or deleted",
                ));
            }
        }
        let (folder, folder_path) = if leftover {
            (removing.as_ref(), left)
        } else {
            if !is_real_dir(finished.review.as_ref(), id) {
                return Err(refuse(
                    "review_folder_absent",
                    format!("{} is not a real directory", path_text(&ai_place)),
                    "there is nothing to remove",
                ));
            }
            check_read_errors(&finished.report, &ai_place, "remove")?;
            (finished.review.as_ref(), ai_place)
        };
        let folder = folder.expect("selected directory");
        let entries = tar::scan(folder, OsStr::new(id), "remove")?;
        if !leftover {
            let device_check = probe("remove.device");
            if device_check
                .as_ref()
                .is_err_and(|error| error.raw_os_error() == Some(18))
                || (device_check.is_ok() && folder.metadata()?.dev() != dir.metadata()?.dev())
            {
                return Err(cross_device());
            }
            device_check?;
        }
        let program = program(context, &finished.root, options)?;
        Ok((
            removing,
            leftover,
            folder_path,
            entries,
            program,
            archive_bytes,
        ))
    };
    let (removing, leftover, folder_path, entries, program, archive_bytes) =
        facts().map_err(|error| note(error, Some(&finished.dest), id))?;
    Ok(Selection {
        finished,
        removing,
        leftover,
        folder_path,
        entries,
        program,
        archive_bytes,
    })
}

pub fn remove_item(
    context: &ReportContext<'_>,
    repo: &Path,
    id: &str,
    options: &ApplyOptions<'_>,
) -> Result<Value, ReportError> {
    backstop(remove(context, repo, id, options), "remove", &format!(
        "the review folder may be in the archive directory's `.removing/{id}`, renamed aside and not yet compared with the archive, so it may hold files the archive does not: keep it, never delete it as clutter; repair the cause, then run `remove {id} --apply` again, which compares it before deleting anything"))
}

fn remove(
    context: &ReportContext<'_>,
    repo: &Path,
    id: &str,
    options: &ApplyOptions<'_>,
) -> R<Value> {
    let sel = select(context, repo, id, options)?;
    let dir = sel.finished.dest.dir().expect("verified archive");
    let name = format!("{id}{ARCHIVE_SUFFIX}");
    let archive = sel.finished.dest.resolved.join(&name);
    let left = sel.finished.dest.resolved.join(REMOVING).join(id);
    let (result, entries) = if options.apply {
        flow(context, repo, id, options, &sel, &name, &archive, &left)?
    } else {
        let folder = if sel.leftover {
            sel.removing.as_ref()
        } else {
            sel.finished.review.as_ref()
        }
        .expect("selected folder");
        compare(
            folder,
            dir,
            &sel.program,
            id,
            &name,
            &archive,
            sel.leftover,
            &mut None,
        )
        .map_err(|error| note(error, Some(&sel.finished.dest), id))?;
        (json!({"removed": false}), sel.entries)
    };
    let mut folder = folder_view(&sel.folder_path, &entries);
    folder["state"] = json!(if sel.leftover { "leftover" } else { "in_place" });
    Ok(json!({
        "schema_version": 1, "kind": "retention-remove", "mode": mode(options),
        "generated_at": super::super::iso(options.now),
        "repository": sel.finished.repository, "work_item_id": id, "pull_request": sel.finished.pull_request,
        "review_folder": folder, "archive": {"path": path_text(&archive), "bytes": sel.archive_bytes, "indexed": true},
        "target": {"removing": path_text(&left)}, "verify": {"matches": true},
        "zstd": path_text(Path::new(&sel.program)), "result": result,
    }))
}

#[allow(clippy::too_many_arguments)]
fn compare(
    folder: &File,
    dir: &File,
    program: &OsStr,
    id: &str,
    name: &str,
    archive: &Path,
    leftover: bool,
    missing: &mut Option<usize>,
) -> R<Vec<Record>> {
    let records = tar::hash_folder(folder, OsStr::new(id))?;
    let table = tar::archive_table(program, dir, OsStr::new(name), OsStr::new(id))?;
    let (diffs, count) = tar::differences(&table, &records, leftover);
    *missing = Some(count);
    if !diffs.is_empty() {
        return Err(tar::mismatch(&diffs, count, archive.as_os_str()).into());
    }
    Ok(records)
}

#[allow(clippy::too_many_arguments)]
fn flow(
    context: &ReportContext<'_>,
    repo: &Path,
    id: &str,
    options: &ApplyOptions<'_>,
    sel: &Selection,
    name: &str,
    archive: &Path,
    left: &Path,
) -> R<(Value, Vec<Record>)> {
    let dir = sel.finished.dest.dir().expect("verified archive");
    let ai_place = sel.finished.root.join(".ai-review").join(id);
    let ai_shown = path_text(&ai_place);
    let left_shown = path_text(left);
    let mut created = false;
    let mut prepare = || {
        lock(dir, "`archive` or `remove`")?;
        probe("remove.reselect")?;
        let mut again = select(context, repo, id, options)?;
        // Judged as ours in both, so a name that changed is one that is not the preview's.
        let (us, now) = (sel.finished.us(), again.finished.us());
        if let Some(now) = now.filter(|now| !us.is_some_and(|us| us.eq_ignore_ascii_case(now))) {
            let owner = archive::Owner::Foreign(now.into());
            archive::check_owner(owner, id, us, cli_text(&sel.finished.repository))?;
        }
        let now_dir = again.finished.dest.dir().expect("verified archive");
        let changed = if identity(&dir.metadata()?) != identity(&now_dir.metadata()?) {
            Some("the archive directory was replaced while the lock was taken".into())
        } else if again.leftover != sel.leftover {
            Some(if again.leftover {
                format!("{left_shown} appeared while the lock was taken")
            } else {
                format!("{left_shown} is gone while the lock was taken, the folder is in {ai_shown} again")
            })
        } else {
            None
        };
        if let Some(changed) = changed {
            return Err(refuse(
                "folder_changed",
                changed,
                "nothing was moved or deleted; run it again",
            ));
        }
        if again.removing.is_none() {
            again.removing = open_removing(dir, true)?;
            created = true;
            sync(
                again.removing.as_ref().expect("created directory"),
                REMOVING,
                "place_failed",
                "nothing was kept",
                "removing.sync",
            )?;
            sync(
                dir,
                "the archive directory",
                "place_failed",
                "nothing was kept",
                "removing.sync_parent",
            )?;
        }
        Ok(again)
    };
    let again = prepare().map_err(|error| {
        if created && matches!(error, Failure::Report(ReportError::Refused(_))) {
            drop_container(dir);
        }
        note(error, Some(&sel.finished.dest), id)
    })?;
    let removing = again.removing.as_ref().expect("opened removal directory");
    let ai = again.finished.review.as_ref();
    let before = if sel.leftover {
        None
    } else {
        let moved = move_aside(ai.expect("in-place folder"), removing, id, &ai_shown, left)
            .inspect_err(|_| {
                if created {
                    drop_container(dir);
                }
            })?;
        let where_ = format!("the rename is done: the folder is whole in {left_shown}, not confirmed durable, nothing was renamed back or deleted; run `remove {id} --apply` again");
        sync(
            ai.expect("in-place folder"),
            ".ai-review",
            "place_failed",
            &where_,
            "remove.sync_review",
        )?;
        sync(
            removing,
            REMOVING,
            "place_failed",
            &where_,
            "remove.sync_removing",
        )?;
        Some(moved)
    };
    let resume = format!("once it is readable run `remove {id} --apply` again");
    let after = if sel.leftover {
        format!("the leftover is untouched in {left_shown}, it may be incomplete and the missing entries exist only in the archive; nothing was renamed or deleted; {resume}")
    } else {
        format!(
            "the folder is whole in {left_shown}; nothing was renamed back or deleted; {resume}"
        )
    };
    let info = lstat_at_with(removing, id, left, "unreadable", &after, |path| {
        probe("remove.examine")?;
        fs::symlink_metadata(path)
    })?;
    if !info.is_some_and(|info| {
        info.is_dir()
            && before
                .as_ref()
                .is_none_or(|old| identity(&info) == identity(old))
    }) {
        return Err(refuse(
            "folder_changed",
            format!("{left_shown} is not the folder that was moved"),
            format!("nothing was renamed back or deleted; inspect {left_shown} by hand"),
        ));
    }

    let mut missing = None;
    let verified = compare(
        removing,
        dir,
        &again.program,
        id,
        name,
        archive,
        sel.leftover,
        &mut missing,
    )
    .and_then(|records| {
        probe("remove.rescan")?;
        if !same_entries(&tar::scan(removing, OsStr::new(id), "remove")?, &records) {
            return Err(refuse(
                "folder_changed",
                "the folder changed while it was verified",
                "nothing was deleted; run it again when nothing writes to the folder",
            ));
        }
        Ok(records)
    });
    let records = match verified {
        Err(Failure::Report(ReportError::Refused(mut error)))
            if matches!(
                error.code.as_str(),
                "archive_mismatch" | "folder_changed" | "unreadable" | "unsupported_entry"
            ) =>
        {
            if sel.leftover && missing.is_none() {
                error.message.push_str(&format!("; the folder is in {left_shown}, it may be incomplete and the missing entries exist only in the archive"));
                error.next_step.push_str(&format!(
                    "; repair the cause and run `remove {id} --apply` again"
                ));
            } else {
                match restore(removing, ai, id, left, &ai_place) {
                    Err(Failure::Report(ReportError::Refused(failed))) => {
                        return Err(refuse(
                            "restore_failed",
                            format!(
                                "{}; the refusal was {}: {}",
                                failed.message, error.code, error.message
                            ),
                            format!("{}; {}", failed.next_step, error.next_step),
                        ))
                    }
                    other => other?,
                }
                if created {
                    drop_container(dir);
                }
                error
                    .message
                    .push_str(&format!("; the folder is back in {ai_shown}"));
                if error.code != "archive_mismatch" {
                    if let Some(count) = missing.filter(|count| *count > 0) {
                        error.next_step.push_str("; ");
                        error
                            .next_step
                            .push_str(&path_text(Path::new(OsStr::from_bytes(
                                &tar::incomplete_note(count, archive.as_os_str()),
                            ))));
                    }
                }
            }
            return Err(Failure::Report(error.into()));
        }
        other => other?,
    };
    probe("remove.delete")?;
    remove_tree(removing, id, &records, &left_shown)?;
    sync(removing, REMOVING, "remove_failed", "the folder is deleted, every entry proven archived, durability unconfirmed; there is nothing to restore", "remove.sync_deleted")?;
    dir.unlock()?;
    let (files, bytes) = folder_counts(&records);
    Ok((
        json!({"removed": true, "files": files, "bytes": bytes}),
        records,
    ))
}

fn move_aside(ai: &File, removing: &File, id: &str, ai_place: &str, left: &Path) -> R<Metadata> {
    probe("remove.before_move")?;
    if lstat_at(removing, id, left, "unreadable", NOTHING_MOVED)?.is_some() {
        return Err(refuse(
            "leftover_conflict",
            format!("{} appeared after the check", path_text(left)),
            "compare it by hand and move one aside; nothing was moved or deleted",
        ));
    }
    let path = at(ai, id)?;
    let before = fs::symlink_metadata(&path).map_err(|_| {
        refuse(
            "folder_changed",
            format!("{ai_place} vanished before it was moved"),
            "nothing was moved; run it again",
        )
    })?;
    let target = at(removing, id)?;
    probe("remove.rename")
        .and_then(|()| fs::rename(path, target))
        .map_err(|error| {
            if error.raw_os_error() == Some(18) {
                return cross_device();
            }
            refuse(
                "place_failed",
                format!("the folder could not be moved: {}", why(&error)),
                "nothing was moved",
            )
        })?;
    Ok(before)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retention_archive::AFTER_READLINK;
    use crate::testdir::TestDir;

    /// The half of `test_w37_t1` of `RetentionReport` where the caller builds the refusal: the
    /// deletion keeps its count and names the place. The texts are what `_remove_tree` answers for
    /// the same folder.
    #[test]
    fn an_unreadable_link_stops_the_deletion_with_its_count() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                AFTER_READLINK.with(|hook| hook.replace(None));
            }
        }
        let _clear = Clear;
        for (errno, code, why) in [
            (
                2,
                "folder_changed",
                "changed while it was read (No such file or directory)",
            ),
            (
                22,
                "folder_changed",
                "changed while it was read (Invalid argument)",
            ),
            (13, "unreadable", "cannot be read (Permission denied)"),
            (5, "unreadable", "cannot be read (Input/output error)"),
        ] {
            let removing = TestDir::new("remove-readlink");
            let folder = removing.join("w00");
            fs::create_dir_all(folder.join("sub")).unwrap();
            for name in ["a.txt", "z.txt", "sub/b.txt", "sub/y.txt"] {
                fs::write(folder.join(name), name).unwrap();
            }
            std::os::unix::fs::symlink("b.txt", folder.join("sub/ln")).unwrap();
            let parent = File::open(&*removing).unwrap();
            let records = tar::hash_folder(&parent, OsStr::new("w00")).unwrap();
            AFTER_READLINK.with(|hook| {
                hook.replace(Some(Box::new(move |name| {
                    assert_eq!(name, "ln");
                    Err(io::Error::from_raw_os_error(errno))
                })))
            });
            let result = remove_tree(&parent, "w00", &records, "PLACE");
            AFTER_READLINK.with(|hook| hook.replace(None));
            let Err(Failure::Report(ReportError::Refused(error))) = result else {
                panic!("errno {errno}: not a refusal");
            };
            assert_eq!(error.code, code);
            assert_eq!(
                error.message,
                format!("sub/ln {why}; stopped after deleting 1 entries, each proven archived; the rest is in PLACE")
            );
            assert_eq!(error.next_step, "run `remove w00 --apply` again");
            // `sub` goes first, by name: only `sub/b.txt` was deleted before the link
            assert!(!folder.join("sub/b.txt").exists());
            for name in ["sub/ln", "sub/y.txt", "a.txt", "z.txt"] {
                assert!(fs::symlink_metadata(folder.join(name)).is_ok(), "{name}");
            }
        }
    }

    /// `_remove_tree` compares a link's target too, not only what `lstat` says of the link.
    #[test]
    fn a_link_with_another_target_than_the_verified_one_stays() {
        let removing = TestDir::new("remove-target");
        let folder = removing.join("w00");
        fs::create_dir(&folder).unwrap();
        std::os::unix::fs::symlink("new", folder.join("link")).unwrap();
        let parent = File::open(&*removing).unwrap();
        let mut records = tar::hash_folder(&parent, OsStr::new("w00")).unwrap();
        for record in &mut records {
            if record.kind == Kind::Symlink {
                record.target = Some(b"old".to_vec());
            }
        }
        let result = remove_tree(&parent, "w00", &records, "PLACE");
        let Err(Failure::Report(ReportError::Refused(error))) = result else {
            panic!("not a refusal");
        };
        assert_eq!(error.code, "folder_changed");
        assert!(error
            .message
            .starts_with("link is not the entry that was verified; "));
        assert_eq!(
            fs::read_link(folder.join("link")).unwrap(),
            Path::new("new")
        );
    }
}
