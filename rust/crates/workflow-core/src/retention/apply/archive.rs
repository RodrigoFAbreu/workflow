use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};

use crate::pyfmt::os::O_NOFOLLOW;

use super::*;

#[cfg(test)]
mod tests;

const PARTIAL_STEP: &str =
    "confirm no other `archive` run is active, remove that file by hand and run it again";
const OTHER_ROOT: &str = "use another --archive-root for this repository";
const PLACE_STEP: &str = "check the permissions and free space of the archive directory";

fn index_type_error(why: &str) -> Failure {
    refuse(concat!("index_un", "safe"), format!("{INDEX} {why}"),
        format!("replace {INDEX} by an ordinary file with one link, by hand; the engine never follows or rewrites it"))
}

/// What the lines of `index.jsonl` say, by work item id: the OWNER/NAME that each line's pull
/// request has in its address, or `None` where a line shows none.
#[derive(Debug, Default)]
pub(in crate::retention) struct Index(BTreeMap<String, Vec<Option<String>>>);

/// Whose archive the index says one is.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::retention) enum Owner {
    Ours,
    Foreign(String),
    /// Why the index does not show it.
    Unproven(String),
}

/// OWNER/NAME of exactly `https://github.com/OWNER/NAME/pull/NUMBER`.
pub(in crate::retention) fn repository_of(url: &Value) -> Option<&str> {
    let (repository, number) = url
        .as_str()?
        .strip_prefix("https://github.com/")?
        .rsplit_once("/pull/")?;
    (repository_matches(repository)
        && !repository.ends_with('\n')
        && !number.is_empty()
        && number.bytes().all(|byte| byte.is_ascii_digit()))
    .then_some(repository)
}

impl Index {
    pub(super) fn contains(&self, id: &str) -> bool {
        self.0.contains_key(id)
    }

    /// Ours only when every line for `id` names `us`; a line that names another repository
    /// outweighs one that names none.
    pub(in crate::retention) fn owner(&self, id: &str, us: Option<&str>) -> Owner {
        let Some(us) = us else {
            return Owner::Unproven("the item's pull request has no address on github.com".into());
        };
        let lines = self.0.get(id).map_or(&[][..], Vec::as_slice);
        if let Some(name) = lines
            .iter()
            .flatten()
            .find(|name| !name.eq_ignore_ascii_case(us))
        {
            Owner::Foreign(name.clone())
        } else if lines.is_empty() {
            Owner::Unproven("no line".into())
        } else if lines.contains(&None) {
            Owner::Unproven("no pull request URL".into())
        } else {
            Owner::Ours
        }
    }
}

fn index_ids(file: &File, size: u64) -> R<Index> {
    let mut data = Vec::new();
    let mut buffer = [0; 8192];
    while (data.len() as u64) < size {
        let length = (size - data.len() as u64).min(buffer.len() as u64) as usize;
        let count = file.read_at(&mut buffer[..length], data.len() as u64)?;
        if count == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..count]);
    }
    let mut index = Index::default();
    if data.is_empty() {
        return Ok(index);
    }
    let lines = data.strip_suffix(b"\n").ok_or_else(|| {
        refuse(
            "index_invalid",
            format!("{INDEX} does not end in a newline (a half line)"),
            "repair or remove its last line by hand, then run it again",
        )
    })?;
    for (number, line) in lines.split(|&byte| byte == b'\n').enumerate() {
        let record = crate::pyjson::loads_index_line(line)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| {
                refuse(
                    "index_invalid",
                    format!("line {} of {INDEX} is not a JSON object", number + 1),
                    "repair or remove that line by hand, then run it again",
                )
            })?;
        if let Some(id) = record["work_item_id"].as_str() {
            let name = repository_of(&record["pull_request"]["url"]).map(str::to_owned);
            index.0.entry(id.into()).or_default().push(name);
        }
    }
    Ok(index)
}

fn append_line(file: &mut File, line: &[u8]) -> io::Result<()> {
    if let Err(error) = probe("index.write") {
        file.write_all(&line[..1])?;
        return Err(error);
    }
    file.write_all(line)
}

fn open_index(dir: &File, write: bool, create: bool) -> R<Option<(File, bool)>> {
    let path = at(dir, INDEX)?;
    let mut options = fs::OpenOptions::new();
    options
        .read(true)
        .append(write)
        .custom_flags(O_NOFOLLOW | 0o4000)
        .mode(0o600);
    let opened = match (if write { probe("index.open") } else { Ok(()) })
        .and_then(|()| options.open(&path))
    {
        Ok(file) => Ok((file, false)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if !create {
                return Ok(None);
            }
            options
                .create_new(true)
                .open(&path)
                .map(|file| (file, true))
        }
        Err(error) => Err(error),
    };
    let (file, created) = opened.map_err(|error| match error.raw_os_error() {
        Some(17) => index_type_error("appeared while the archive was being placed"),
        Some(40 | 21 | 6) => index_type_error("is a symlink, a directory or not an ordinary file"),
        _ if write => refuse(
            "index_failed",
            format!("{INDEX} cannot be opened for appending: {}", why(&error)),
            "check its permissions and the free space, then run it again",
        ),
        _ => refuse(
            "unreadable",
            format!("{INDEX} cannot be read: {}", why(&error)),
            "grant read access to it",
        ),
    })?;
    let info = file.metadata()?;
    if !info.is_file() || info.nlink() != 1 {
        return Err(index_type_error(
            "is not an ordinary file with exactly one link",
        ));
    }
    Ok(Some((file, created)))
}

pub(super) fn read_index(dir: &File) -> R<Index> {
    match open_index(dir, false, false)? {
        Some((file, _)) => index_ids(&file, file.metadata()?.size()),
        None => Ok(Index::default()),
    }
}

/// An index that a report or `prune` can ask, or why it cannot be used.
pub(in crate::retention) type Readable = Result<Index, String>;

pub(super) fn readable(index: R<Index>) -> Readable {
    index.map_err(|error| match error {
        Failure::Report(ReportError::Refused(error)) => error.message,
        Failure::Report(ReportError::Python(error)) => error.message(),
        Failure::Io(error) => format!("{INDEX} cannot be read: {}", why(&error)),
    })
}

/// The index as the report reads it, without the lock. A directory that cannot be opened holds no
/// proof, and the report names it among its read errors.
pub(in crate::retention) fn index_of(archive_dir: &Path) -> Readable {
    readable(
        open_directory(archive_dir).map_or_else(|_| Ok(Index::default()), |dir| read_index(&dir)),
    )
}

pub(in crate::retention) fn owner(index: &Readable, id: &str, us: Option<&str>) -> Owner {
    match index {
        Ok(index) => index.owner(id, us),
        Err(why) => Owner::Unproven(format!("index cannot be used: {why}")),
    }
}

/// Refuse the archive of `id` unless it is ours. `repository` is the name to show for us when the
/// item's pull request has none.
pub(super) fn check_owner(owner: Owner, id: &str, us: Option<&str>, repository: &str) -> R<()> {
    let us = us.unwrap_or(repository);
    let name = format!("{id}{ARCHIVE_SUFFIX}");
    match owner {
        Owner::Ours => Ok(()),
        Owner::Foreign(them) => Err(refuse(
            "archive_foreign",
            format!("{name} belongs to {them} by {INDEX}, not to {us}"),
            format!("{OTHER_ROOT}; nothing was removed"),
        )),
        Owner::Unproven(why) => Err(refuse(
            "archive_unproven",
            format!("{INDEX} does not show that {name} belongs to {us}: {why}"),
            "compare the archive with the repository by hand; nothing was removed",
        )),
    }
}

fn judge_archive_side(
    dir: Option<&File>,
    id: &str,
    us: Option<&str>,
    resolved: &Path,
    check_partial: bool,
    after: &str,
) -> R<()> {
    let Some(dir) = dir else {
        return Ok(());
    };
    let index = read_index(dir)?;
    let foreign = match index.owner(id, us) {
        Owner::Foreign(them) => Some(format!("{INDEX} has a line for {id} from {them}")),
        _ => None,
    };
    let name = format!("{id}{ARCHIVE_SUFFIX}");
    if lstat_at(dir, &name, &resolved.join(&name), "unreadable", after)?.is_some() {
        return Err(if let Some(line) = foreign {
            refuse(
                "already_archived",
                format!("{name} exists and {line}"),
                OTHER_ROOT,
            )
        } else if index.contains(id) {
            refuse(
                "already_archived",
                format!("{name} exists and {INDEX} has its line"),
                "the item is archived; nothing to do",
            )
        } else {
            refuse("already_archived", format!("{name} exists but {INDEX} has no line for {id}"),
                format!("the index has no line for {id}, so a run was killed after placing the archive; the folder is intact: compare it with the archive (`zstd -dc {name} | tar -tvf -`), then remove {name} by hand (and a `.{id}.partial` beside it) and run it again"))
        });
    }
    if let Some(line) = foreign {
        return Err(refuse(
            "already_indexed",
            format!("{line} but there is no {name}"),
            OTHER_ROOT,
        ));
    }
    if index.contains(id) {
        return Err(refuse("already_indexed", format!("{INDEX} has a line for {id} but there is no {name}"),
            format!("the archive was pruned or removed by hand; the engine never rewrites {INDEX}, so the owner decides")));
    }
    let partial = format!(".{id}.partial");
    if check_partial
        && lstat_at(
            dir,
            &partial,
            &resolved.join(&partial),
            "unreadable",
            NOTHING,
        )?
        .is_some()
    {
        return Err(refuse(
            "partial_present",
            format!("{partial} exists in the archive directory"),
            PARTIAL_STEP,
        ));
    }
    Ok(())
}

pub fn archive_item(
    context: &ReportContext<'_>,
    repo: &Path,
    id: &str,
    options: &ApplyOptions<'_>,
) -> Result<Value, ReportError> {
    archive_item_with_warning(context, repo, id, options, |warning| eprint!("{warning}"))
}

pub(in crate::retention) fn archive_item_with_warning(
    context: &ReportContext<'_>,
    repo: &Path,
    id: &str,
    options: &ApplyOptions<'_>,
    warn: impl FnOnce(String),
) -> Result<Value, ReportError> {
    backstop(archive(context, repo, id, options, warn), "archive",
        "the review folder was not touched; `report` shows whether the archive was placed; repair the cause, then run it again")
}

fn archive(
    context: &ReportContext<'_>,
    repo: &Path,
    id: &str,
    options: &ApplyOptions<'_>,
    warn: impl FnOnce(String),
) -> R<Value> {
    let sel = select_finished(context, repo, id, options, "archive")?;
    let resolved = &sel.dest.resolved;
    judge_archive_side(sel.dest.dir(), id, sel.us(), resolved, true, NOTHING)?;
    let folder = sel.root.join(".ai-review").join(id);
    let review = sel
        .review
        .as_ref()
        .filter(|dir| is_real_dir(Some(dir), id))
        .ok_or_else(|| {
            refuse(
                "review_folder_absent",
                format!("{} is not a real directory", path_text(&folder)),
                "there is nothing to archive",
            )
        })?;
    git_tracked(context, &sel.root, id, "archive")?;
    check_read_errors(&sel.report, &folder, "archive")?;
    let mut entries = tar::scan(review, OsStr::new(id), "archive")?;
    let program = program(context, &sel.root, options)?;
    let name = format!("{id}{ARCHIVE_SUFFIX}");
    let partial = format!(".{id}.partial");
    let mut result = json!({"archived": false});
    if options.apply {
        let mut placement = Placement::default();
        (result, entries) = placement
            .apply(review, id, &program, &sel, options.now, &name, &partial)
            .inspect_err(|_| placement.undo(&name, &partial, warn))?;
    }
    Ok(json!({
        "schema_version": 1, "kind": "retention-archive", "mode": mode(options),
        "generated_at": super::super::iso(options.now),
        "repository": sel.repository, "work_item_id": id, "pull_request": sel.pull_request,
        "review_folder": folder_view(&folder, &entries),
        "target": {"archive": path_text(&resolved.join(name)), "temporary": path_text(&resolved.join(partial)), "index": path_text(&resolved.join(INDEX))},
        "zstd": path_text(Path::new(&program)), "result": result,
    }))
}

#[derive(Default)]
struct Placement {
    chain: Vec<File>,
    created: Vec<(usize, OsString)>,
    directory_open: bool,
    tmp: bool,
    placed: bool,
    index: Option<(File, bool)>,
    index_size: Option<u64>,
    locked: bool,
}

impl Placement {
    #[allow(clippy::too_many_arguments)]
    fn apply(
        &mut self,
        review: &File,
        id: &str,
        program: &OsStr,
        sel: &Finished,
        now: i64,
        name: &str,
        partial: &str,
    ) -> R<(Value, Vec<Record>)> {
        let resolved = &sel.dest.resolved;
        walk_chain(resolved, &mut self.chain, Some(&mut self.created))?;
        self.directory_open = true;
        let dir = self.chain.last().expect("complete chain");
        for pair in self.chain.windows(2) {
            sync(
                &pair[1],
                &format!("the directory {}", path_text(resolved)),
                "place_failed",
                "nothing was kept",
                "chain.sync_dir",
            )?;
            sync(
                &pair[0],
                "its parent directory",
                "place_failed",
                "nothing was kept",
                "chain.sync_parent",
            )?;
        }
        let tmp_path = at(dir, partial)?;
        let tmp = probe("partial.open")
            .and_then(|()| {
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .custom_flags(O_NOFOLLOW)
                    .open(&tmp_path)
            })
            .map_err(|error| {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    return refuse(
                        "partial_present",
                        format!("{partial} appeared in the archive directory"),
                        PARTIAL_STEP,
                    );
                }
                refuse(
                    "place_failed",
                    format!("{partial} cannot be created: {}", why(&error)),
                    PLACE_STEP,
                )
            })?;
        self.tmp = true;
        let item = OsStr::new(id);
        let records = tar::pack_to(program, &tmp, review, item)?;
        tar::verify(program, dir, OsStr::new(partial), item, &records)?;
        probe("archive.rescan")?;
        if !same_entries(&tar::scan(review, item, "archive")?, &records) {
            return Err(refuse(
                "folder_changed",
                "the review folder changed while it was packed",
                "nothing was placed; run it again when nothing writes to the review folder",
            ));
        }
        let size = tmp.metadata()?.size();
        lock(dir, "`archive`")?;
        self.locked = true;
        judge_archive_side(
            Some(dir),
            id,
            sel.us(),
            resolved,
            false,
            "nothing was archived; the temporary and the directories this run created were removed",
        )?;
        sync(
            &tmp,
            partial,
            "place_failed",
            "nothing was kept",
            "partial.sync",
        )?;
        drop(tmp);
        let final_path = at(dir, name)?;
        probe("archive.link")
            .and_then(|()| fs::hard_link(&tmp_path, final_path))
            .map_err(|error| {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    return refuse(
                        "already_archived",
                        format!("{name} appeared while the archive was being placed"),
                        "the item is archived by another run; nothing to do",
                    );
                }
                refuse(
                    "place_failed",
                    format!("{name} cannot be linked into place: {}", why(&error)),
                    "the file system needs hard links; nothing was kept",
                )
            })?;
        self.placed = true;
        probe("partial.unlink")
            .and_then(|()| fs::remove_file(&tmp_path))
            .map_err(|error| {
                refuse(
                    "place_failed",
                    format!("{partial} cannot be removed: {}", why(&error)),
                    "nothing was kept",
                )
            })?;
        self.tmp = false;
        sync(
            dir,
            "the archive directory",
            "place_failed",
            "nothing was kept",
            "archive.sync",
        )?;

        let (files, _) = folder_counts(&records);
        let line = json!({"archived_at": super::super::iso(now), "bytes": size, "files": files,
            "pull_request": sel.pull_request, "work_item_id": id});
        let text = crate::git_transitions_5g3::dumps_sorted_default(&line)
            .map_err(PythonError::from)?
            + "\n";
        self.index = open_index(dir, true, true)?;
        let (file, created) = self.index.as_mut().expect("index created or opened");
        probe("index.stat")?;
        let before = file.metadata()?.size();
        self.index_size = Some(before);
        probe("index.read")?;
        index_ids(file, before)?;
        append_line(file, text.as_bytes()).map_err(|error| {
            refuse(
                "index_failed",
                format!("{INDEX} could not be appended to: {}", why(&error)),
                "check the free space, then run it again; nothing was kept",
            )
        })?;
        sync(
            file,
            INDEX,
            "index_failed",
            "nothing was kept",
            "index.sync",
        )?;
        if *created {
            sync(
                dir,
                "the archive directory",
                "index_failed",
                "nothing was kept",
                "index.sync_dir",
            )?;
        }
        probe("archive.unlock")?;
        dir.unlock()?;
        self.locked = false;
        Ok((
            json!({"archived": true, "bytes": size, "index_line": line}),
            records,
        ))
    }

    fn undo(&self, name: &str, partial: &str, warn: impl FnOnce(String)) {
        let mut problems = Vec::new();
        let dir = self
            .directory_open
            .then(|| self.chain.last().expect("complete chain"));
        if let Some(dir) = dir {
            if let (Some((file, created)), Some(before)) = (&self.index, self.index_size) {
                remove_quietly(
                    || {
                        if *created {
                            fs::remove_file(at(dir, INDEX)?)?;
                            dir.sync_all()
                        } else {
                            file.set_len(before)?;
                            file.sync_all()
                        }
                    },
                    &mut problems,
                    INDEX,
                );
            }
            if self.placed {
                remove_quietly(
                    || {
                        fs::remove_file(at(dir, name)?)?;
                        dir.sync_all()
                    },
                    &mut problems,
                    name,
                );
            }
            if self.tmp {
                remove_quietly(
                    || fs::remove_file(at(dir, partial)?),
                    &mut problems,
                    partial,
                );
            }
        }
        for (index, name) in self.created.iter().rev() {
            let parent = &self.chain[*index];
            remove_quietly(
                || match fs::remove_dir(at(parent, name)?) {
                    Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(()),
                    result => result.and_then(|()| parent.sync_all()),
                },
                &mut problems,
                &name.to_string_lossy(),
            );
        }
        if let Some(dir) = dir.filter(|_| self.locked) {
            remove_quietly(|| dir.unlock(), &mut problems, "the lock");
        }
        if !problems.is_empty() {
            warn(format!(
                "warning: the undo could not remove: {}\n",
                problems.join("; ")
            ));
        }
    }
}
