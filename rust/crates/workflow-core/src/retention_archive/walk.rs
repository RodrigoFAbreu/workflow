use std::ffi::OsStr;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::PathBuf;

use crate::pyfmt::os::{str_units, O_NOFOLLOW};
use crate::tar_writer::{Kind, TarInfo, TarWriter};

use super::{
    expected_name, named_io, refuse, shown, why, Error, Hashing, Record, CHUNK, RETRY_FOLDER,
};

const O_NONBLOCK: i32 = 0o4000;
const O_NOATIME: i32 = 0o1000000;

#[cfg(test)]
type OpenHook = Option<Box<dyn FnOnce(&mut File)>>;
#[cfg(test)]
pub(crate) type ReadlinkHook = Box<dyn FnMut(&OsStr) -> io::Result<()>>;

#[cfg(test)]
thread_local! {
    static AFTER_OPEN: std::cell::RefCell<OpenHook> = std::cell::RefCell::new(None);
    /// Called after each `readlink` of a walk with the entry's name; an error it answers replaces
    /// the call's result.
    pub(crate) static AFTER_READLINK: std::cell::RefCell<Option<ReadlinkHook>> =
        std::cell::RefCell::new(None);
}

pub(super) enum OpenKind {
    File,
    Archive,
}

fn fd_path(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

fn child_path(dir: &File, name: &OsStr) -> io::Result<PathBuf> {
    let name_bytes = name.as_bytes();
    if matches!(name_bytes, b"" | b"." | b"..")
        || name_bytes.contains(&b'/')
        || name_bytes.contains(&0)
    {
        return Err(io::Error::from_raw_os_error(22));
    }
    Ok(fd_path(dir).join(name))
}

pub(super) fn open_at(dir: &File, name: &OsStr, kind: OpenKind) -> io::Result<File> {
    let path = child_path(dir, name)?;
    let open = |flags| {
        OpenOptions::new()
            .read(true)
            .custom_flags(flags | O_NOFOLLOW)
            .open(&path)
    };
    match kind {
        OpenKind::Archive => open(0),
        OpenKind::File => match open(O_NONBLOCK | O_NOATIME) {
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => open(O_NONBLOCK),
            other => other,
        },
    }
}

fn open_walk_dir(parent: &File, name: &OsStr, top: bool) -> io::Result<Option<File>> {
    let path = child_path(parent, name)?;
    let listed = fs::symlink_metadata(&path)?;
    let fd = OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)?;
    if top && !listed.is_dir() {
        return Ok(None);
    }
    let opened = fd.metadata()?;
    Ok(((opened.dev(), opened.ino()) == (listed.dev(), listed.ino())).then_some(fd))
}

pub(crate) fn kind_of(stat: &Metadata) -> Option<Kind> {
    if stat.is_dir() {
        Some(Kind::Directory)
    } else if stat.is_file() {
        Some(Kind::File)
    } else if stat.is_symlink() {
        Some(Kind::Symlink)
    } else {
        None
    }
}

fn mtime_ns(stat: &Metadata) -> i128 {
    i128::from(stat.mtime()) * 1_000_000_000 + i128::from(stat.mtime_nsec())
}

fn ctime_ns(stat: &Metadata) -> i128 {
    i128::from(stat.ctime()) * 1_000_000_000 + i128::from(stat.ctime_nsec())
}

pub(crate) fn tarinfo<'a>(name: &'a [u8], record: &'a Record) -> TarInfo<'a> {
    TarInfo {
        name,
        kind: record.kind,
        mode: record.mode,
        mtime: record.mtime_ns.div_euclid(1_000_000_000) as i64,
        size: if record.kind == Kind::File {
            record.size
        } else {
            0
        },
        linkname: record.target.as_deref().unwrap_or_default(),
        ..TarInfo::default()
    }
}

pub(crate) fn record(
    path: Vec<u8>,
    kind: Kind,
    stat: &Metadata,
    target: Option<Vec<u8>>,
) -> Record {
    Record {
        path,
        kind,
        mode: stat.mode() & 0o7777,
        size: if kind == Kind::Directory {
            0
        } else {
            stat.size()
        },
        mtime_ns: mtime_ns(stat),
        ctime_ns: ctime_ns(stat),
        target,
        sha256: None,
    }
}

fn changed(path: &[u8], detail: &str) -> Error {
    refuse(
        "folder_changed",
        format!("{} {detail}", shown(path)),
        RETRY_FOLDER,
    )
}

fn no_directory() -> Error {
    refuse(
        "folder_changed",
        "the review folder is no longer a directory",
        "run it again",
    )
}

fn read_target(dir: &File, name: &OsStr, path: &[u8]) -> Result<Vec<u8>, Error> {
    let read = fs::read_link(child_path(dir, name)?);
    #[cfg(test)]
    let read = AFTER_READLINK.with(|hook| match hook.borrow_mut().as_mut() {
        Some(hook) => hook(name).and(read),
        None => read,
    });
    read
        .map(|target| target.as_os_str().as_bytes().to_vec())
        .map_err(|error| {
            let why = why(&error);
            match error.raw_os_error() {
                Some(2 | 22) => changed(path, &format!("changed while it was read ({why})")),
                _ => refuse("unreadable", format!("{} cannot be read ({why})", shown(path)), "grant read access to the review folder, then run it again; the engine does not act from a partial view"),
            }
        })
}

struct Walker<'a, W> {
    item: &'a [u8],
    tar: Option<&'a mut TarWriter<W>>,
    records: Vec<Record>,
    command: &'static str,
    stat_only: bool,
}

impl<W: Write> Walker<'_, W> {
    fn command(&self) -> &'static str {
        self.command
    }

    fn leave_step(&self) -> &'static str {
        if self.command == "archive" {
            "leave the item unarchived"
        } else {
            "leave the review folder where it is"
        }
    }

    fn unreadable(&self, path: &[u8], error: &io::Error) -> Error {
        refuse(
            "unreadable",
            format!("{} cannot be read: {}", shown(path), why(error)),
            format!(
                "grant read access to the review folder, or {}",
                self.leave_step()
            ),
        )
    }

    fn walk_error(&self, name: &[u8], error: &io::Error) -> Error {
        if matches!(error.raw_os_error(), Some(2 | 20)) {
            changed(self.item, "vanished while the folder was read")
        } else {
            self.unreadable(name, error)
        }
    }

    fn unsupported(&self, path: &[u8], kind: &str) -> Error {
        refuse(
            "unsupported_entry",
            format!(
                "{} is {kind}, which the archive does not store",
                shown(path)
            ),
            format!(
                "move it out of the review folder by hand, or {}",
                self.leave_step()
            ),
        )
    }

    fn add(&mut self, record: Record) -> Result<(), Error> {
        if let Some(tar) = &mut self.tar {
            let name = expected_name(self.item, &record.path);
            tar.add(&tarinfo(&name, &record), None)?;
        }
        self.records.push(record);
        Ok(())
    }

    fn file(
        &mut self,
        dir: &File,
        name: &OsStr,
        path: Vec<u8>,
        listed: &Metadata,
    ) -> Result<(), Error> {
        let reading_error = |detail: &str, command: &str| {
            refuse(
                "unreadable",
                format!("{} cannot be read ({detail})", shown(&path)),
                format!("repair it; the engine does not {command} from a partial view"),
            )
        };
        let mut fd = open_at(dir, name, OpenKind::File).map_err(|error| {
            if error.kind() == io::ErrorKind::PermissionDenied {
                refuse(
                    "unreadable", format!("{} cannot be read ({})", shown(&path), why(&error)),
                    format!("grant read access to the review folder; the engine does not {} from a partial view", self.command()),
                )
            } else {
                changed(&path, &format!("changed while the folder was read ({})", why(&error)))
            }
        })?;
        let opened = fd.metadata()?;
        if !opened.is_file()
            || opened.nlink() > 1
            || opened.size() != listed.size()
            || mtime_ns(&opened) != mtime_ns(listed)
            || ctime_ns(&opened) != ctime_ns(listed)
        {
            return Err(changed(&path, "changed after the folder was listed"));
        }
        #[cfg(test)]
        AFTER_OPEN.with(|hook| {
            if let Some(hook) = hook.borrow_mut().take() {
                hook(&mut fd);
            }
        });
        let mut rec = record(path.clone(), Kind::File, &opened, None);
        let mut source = Hashing::new(&mut fd, rec.size);
        let mut extra = [0];
        if let Some(tar) = &mut self.tar {
            let member = expected_name(self.item, &rec.path);
            if let Err(error) = tar.add(&tarinfo(&member, &rec), Some(&mut source)) {
                if error.kind() == io::ErrorKind::BrokenPipe {
                    return Err(error.into());
                }
                if let Some(detail) = &source.error {
                    return Err(reading_error(detail, "archive"));
                }
                if source.count == rec.size {
                    return Err(error.into());
                }
            }
        } else {
            let mut chunk = vec![0; CHUNK.min(rec.size as usize)];
            loop {
                let count = source
                    .read(&mut chunk)
                    .map_err(|error| reading_error(&why(&error), "remove"))?;
                if count == 0 {
                    break;
                }
            }
        }
        let count = source.count;
        rec.sha256 = Some(source.hexdigest());
        let extra = if self.tar.is_none() {
            fd.read(&mut extra)
                .map_err(|error| reading_error(&why(&error), "remove"))?
        } else if count == rec.size {
            fd.read(&mut extra)?
        } else {
            0
        };
        if count != rec.size || extra != 0 {
            return Err(changed(&path, "changed size while it was read"));
        }
        self.records.push(rec);
        Ok(())
    }

    fn directory(&mut self, dir: &File, rel: &[u8]) -> Result<(), Error> {
        let names = fs::read_dir(fd_path(dir))
            .and_then(|entries| {
                entries
                    .map(|entry| entry.map(|entry| entry.file_name()))
                    .collect::<io::Result<Vec<_>>>()
            })
            .map_err(|error| self.walk_error(self.item, &error))?;
        let mut names = names;
        names.sort_by_cached_key(|name| str_units(name.as_bytes()));
        let mut dirs = Vec::new();
        let mut others = Vec::new();
        for name in names {
            let path = if rel.is_empty() {
                name.as_bytes().to_vec()
            } else {
                expected_name(rel, name.as_bytes())
            };
            let stat = fs::symlink_metadata(child_path(dir, &name)?)
                .map_err(|_| changed(&path, "vanished while the folder was read"))?;
            match kind_of(&stat) {
                None => return Err(self.unsupported(&path, "a socket, FIFO or device")),
                Some(Kind::Directory) => dirs.push((name, path)),
                Some(Kind::File) if stat.nlink() > 1 => {
                    return Err(self.unsupported(&path, "a file with more than one hard link"))
                }
                Some(kind) => others.push((name, path, stat, kind)),
            }
        }
        self.add(record(
            rel.to_vec(),
            Kind::Directory,
            &dir.metadata()?,
            None,
        ))?;
        for (name, path, stat, kind) in others {
            if kind == Kind::Symlink {
                let target = read_target(dir, &name, &path)?;
                self.add(record(path, kind, &stat, Some(target)))?;
            } else if self.stat_only {
                self.add(record(path, kind, &stat, None))?;
            } else {
                self.file(dir, &name, path, &stat)?;
            }
        }
        for (name, path) in dirs {
            let next = open_walk_dir(dir, &name, false)
                .map_err(|error| self.unreadable(name.as_bytes(), &error))?;
            if let Some(next) = next {
                self.directory(&next, &path)?;
            }
        }
        Ok(())
    }
}

pub(super) fn walk<W: Write>(
    root: &File,
    item: &OsStr,
    tar: Option<&mut TarWriter<W>>,
) -> Result<Vec<Record>, Error> {
    let command = if tar.is_some() { "archive" } else { "remove" };
    walk_records(root, item, tar, command, false)
}

pub(crate) fn scan(root: &File, item: &OsStr, command: &'static str) -> Result<Vec<Record>, Error> {
    walk_records::<io::Sink>(root, item, None, command, true)
}

fn walk_records<W: Write>(
    root: &File,
    item: &OsStr,
    tar: Option<&mut TarWriter<W>>,
    command: &'static str,
    stat_only: bool,
) -> Result<Vec<Record>, Error> {
    let meta = child_path(root, item)
        .and_then(fs::symlink_metadata)
        .map_err(|err| {
            refuse(
                "folder_changed",
                format!("the review folder vanished: {}", named_io(&err, item)),
                "run it again",
            )
        })?;
    if !meta.is_dir() {
        return Err(no_directory());
    }
    let mut walker = Walker {
        item: item.as_bytes(),
        tar,
        records: Vec::new(),
        command,
        stat_only,
    };
    let dir = open_walk_dir(root, item, true)
        .map_err(|error| walker.walk_error(item.as_bytes(), &error))?
        .ok_or_else(no_directory)?;
    walker.directory(&dir, b"")?;
    Ok(walker.records)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;

    /// `test_w37_t1` of `RetentionReport`: the whole text of each refusal, by errno.
    #[test]
    fn a_link_target_is_read_or_refused_by_errno() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                AFTER_READLINK.with(|hook| hook.replace(None));
            }
        }
        let root = TestDir::new("read-target");
        std::os::unix::fs::symlink("a.txt", root.join("ln")).unwrap();
        fs::write(root.join("file"), "x").unwrap();
        let dir = File::open(&*root).unwrap();
        let read = |name: &str| read_target(&dir, OsStr::new(name), b"sub/ln");
        let refusal = |name: &str| match read(name).unwrap_err() {
            Error::Refused(error) => (
                error.code,
                String::from_utf8(error.message).unwrap(),
                String::from_utf8(error.next_step).unwrap(),
            ),
            other => panic!("not a refusal: {other:?}"),
        };
        let again = "run it again when nothing writes to the review folder";
        let access = "grant read access to the review folder, then run it again; the engine does not act from a partial view";
        assert_eq!(read("ln").unwrap(), b"a.txt");
        // the two errors a swap gives, from the system itself
        for (name, why) in [
            ("gone", "No such file or directory"),
            ("file", "Invalid argument"),
        ] {
            let message = format!("sub/ln changed while it was read ({why})");
            assert_eq!(refusal(name), ("folder_changed", message, again.into()));
        }
        let _clear = Clear;
        for (errno, code, phrase, why, step) in [
            (
                2,
                "folder_changed",
                "changed while it was read",
                "No such file or directory",
                again,
            ),
            (
                22,
                "folder_changed",
                "changed while it was read",
                "Invalid argument",
                again,
            ),
            (
                13,
                "unreadable",
                "cannot be read",
                "Permission denied",
                access,
            ),
            (
                5,
                "unreadable",
                "cannot be read",
                "Input/output error",
                access,
            ),
            (
                40,
                "unreadable",
                "cannot be read",
                "Too many levels of symbolic links",
                access,
            ),
            (
                36,
                "unreadable",
                "cannot be read",
                "File name too long",
                access,
            ),
        ] {
            AFTER_READLINK.with(|hook| {
                hook.replace(Some(Box::new(move |_| {
                    Err(io::Error::from_raw_os_error(errno))
                })))
            });
            let message = format!("sub/ln {phrase} ({why})");
            assert_eq!(refusal("ln"), (code, message, step.into()), "errno {errno}");
        }
    }

    #[test]
    fn both_walks_detect_changes_and_source_read_errors_after_open() {
        for pack in [false, true] {
            for mode in ["short", "growth", "read-error"] {
                let root = TestDir::new("rt2-read-fault");
                let item = root.join("item");
                fs::create_dir(&item).unwrap();
                let path = item.join("member");
                fs::write(&path, b"abc").unwrap();
                let changed_path = path.clone();
                let replacement = item.clone();
                AFTER_OPEN.with(|hook| {
                    *hook.borrow_mut() = Some(Box::new(move |fd| match mode {
                        "short" => fs::write(changed_path, b"a").unwrap(),
                        "growth" => fs::write(changed_path, b"abcd").unwrap(),
                        _ => *fd = File::open(replacement).unwrap(),
                    }))
                });
                let dir = File::open(root.as_ref()).unwrap();
                let result = if pack {
                    super::super::pack(&dir, OsStr::new("item"), &mut TarWriter::new(io::sink()))
                } else {
                    super::super::hash_folder(&dir, OsStr::new("item"))
                };
                let error = result.unwrap_err();
                if mode == "read-error" {
                    assert!(matches!(&error, Error::Refused(e) if e.code == "unreadable"));
                    assert_eq!(error.to_string(), "member cannot be read (Is a directory)");
                } else {
                    assert!(matches!(&error, Error::Refused(e) if e.code == "folder_changed"));
                    assert_eq!(error.to_string(), "member changed size while it was read");
                }
            }
        }
    }

    #[test]
    fn pack_keeps_tar_output_errors_distinct_from_source_errors() {
        struct FailingOutput(usize);
        impl Write for FailingOutput {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                if self.0 >= 1 {
                    return Err(io::Error::other("output failed"));
                }
                let count = data.len().min(1 - self.0);
                self.0 += count;
                Ok(count)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let root = TestDir::new("rt2-output-fault");
        fs::create_dir(root.join("item")).unwrap();
        fs::write(root.join("item/member"), vec![b'a'; 12000]).unwrap();
        let dir = File::open(root.as_ref()).unwrap();
        let error = super::super::pack(
            &dir,
            OsStr::new("item"),
            &mut TarWriter::new(FailingOutput(0)),
        )
        .unwrap_err();
        assert!(matches!(error, Error::Io(ref e) if e.to_string() == "output failed"));
    }

    #[test]
    fn both_walks_refuse_a_file_changed_after_listing() {
        let root = TestDir::new("rt2-list");
        let path = root.join("member");
        fs::write(&path, b"before").unwrap();
        let listed = fs::symlink_metadata(&path).unwrap();
        fs::write(&path, b"after").unwrap();
        let dir = File::open(root.as_ref()).unwrap();
        let mut tar = TarWriter::new(io::sink());
        for tar in [Some(&mut tar), None] {
            let mut walker = Walker {
                item: b"item",
                records: Vec::new(),
                command: if tar.is_some() { "archive" } else { "remove" },
                stat_only: false,
                tar,
            };
            let error = walker
                .file(&dir, OsStr::new("member"), b"member".to_vec(), &listed)
                .unwrap_err();
            assert!(matches!(error, Error::Refused(ref error)
                if error.code == "folder_changed" && error.next_step == RETRY_FOLDER.as_bytes()));
            assert_eq!(
                error.to_string(),
                "member changed after the folder was listed"
            );
            assert!(walker.records.is_empty());
        }
    }
}
