//! Python's `shutil.move` and what it falls back to (`copytree`, `copy2`,
//! `copystat`, `rmtree`), CPython 3.14 on Linux (slice 2b-i).
//!
//! `shutil.move(src, dst)` is `os.rename` first; only when the rename fails does
//! it copy and delete. The copy half keeps content, the permission bits and the
//! access and modification times; it does not copy extended attributes (no
//! `libc` here, and none exist on the files a Workflow bundle holds) and
//! `st_flags` do not exist on Linux.

use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::errors::WorkflowError;
use crate::pyfmt::os::{
    oserror, py_exists, py_is_dir, py_is_symlink, py_join, py_name, py_normalize, py_realpath,
};
use crate::pyfmt::py_repr_str;

fn shutil_error(message: String) -> WorkflowError {
    WorkflowError::stdlib("Error", message)
}

/// `str(Error(errors))`: the repr of the list of `(src, dst, why)` tuples.
fn errors_text(errors: &[(String, String, String)]) -> String {
    let parts: Vec<String> = errors
        .iter()
        .map(|(a, b, c)| {
            format!(
                "({}, {}, {})",
                py_repr_str(a),
                py_repr_str(b),
                py_repr_str(c)
            )
        })
        .collect();
    format!("[{}]", parts.join(", "))
}

/// `shutil.Error`'s `args[0]` list, recovered from its text; the only producer is [`copytree`].
struct CopyErrors(Vec<(String, String, String)>);

enum CopyFail {
    /// A raw `OSError` (or other exception) that propagates.
    Raw(WorkflowError),
    /// `shutil.Error(errors)`.
    Collected(CopyErrors),
}

impl From<WorkflowError> for CopyFail {
    fn from(e: WorkflowError) -> Self {
        CopyFail::Raw(e)
    }
}

impl CopyFail {
    fn into_error(self) -> WorkflowError {
        match self {
            CopyFail::Raw(e) => e,
            CopyFail::Collected(CopyErrors(v)) => shutil_error(errors_text(&v)),
        }
    }
}

fn samefile(a: &Path, b: &Path) -> bool {
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
        _ => false,
    }
}

/// `os.makedirs(path, exist_ok=False)`.
fn makedirs(path: &Path) -> Result<(), WorkflowError> {
    let head = crate::pyfmt::os::py_parent(path);
    if !py_name(path).is_empty() && head != path && !py_exists(&head) {
        match makedirs_exist_ok(&head) {
            Ok(()) => {}
            Err(e) if e.class() == "FileExistsError" => {}
            Err(e) => return Err(e),
        }
    }
    fs::create_dir(path).map_err(|e| oserror(&e, Some(path), None))
}

fn makedirs_exist_ok(path: &Path) -> Result<(), WorkflowError> {
    let head = crate::pyfmt::os::py_parent(path);
    if !py_name(path).is_empty() && head != path && !py_exists(&head) {
        match makedirs_exist_ok(&head) {
            Ok(()) => {}
            Err(e) if e.class() == "FileExistsError" => {}
            Err(e) => return Err(e),
        }
    }
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(e) if py_is_dir(path) => {
            let _ = e;
            Ok(())
        }
        Err(e) => Err(oserror(&e, Some(path), None)),
    }
}

/// `shutil.copystat(src, dst)` for regular files and directories: the access
/// and modification times, then the permission bits.
fn copystat(src: &Path, dst: &Path) -> Result<(), WorkflowError> {
    let st = fs::metadata(src).map_err(|e| oserror(&e, Some(src), None))?;
    let times = fs::FileTimes::new()
        .set_accessed(st.accessed().map_err(|e| oserror(&e, Some(dst), None))?)
        .set_modified(st.modified().map_err(|e| oserror(&e, Some(dst), None))?);
    let handle = fs::File::open(dst)
        .or_else(|_| fs::OpenOptions::new().write(true).open(dst))
        .map_err(|e| oserror(&e, Some(dst), None))?;
    handle
        .set_times(times)
        .map_err(|e| oserror(&e, Some(dst), None))?;
    drop(handle);
    fs::set_permissions(dst, fs::Permissions::from_mode(st.mode() & 0o7777))
        .map_err(|e| oserror(&e, Some(dst), None))
}

/// `shutil.copy2(src, dst)` for a regular file whose destination is not a directory.
fn copy2(src: &Path, dst: &Path) -> Result<(), WorkflowError> {
    let special = |p: &Path| {
        fs::metadata(p)
            .map(|m| m.file_type().is_fifo())
            .unwrap_or(false)
    };
    if samefile(src, dst) {
        return Err(WorkflowError::stdlib(
            "SameFileError",
            format!(
                "{} and {} are the same file",
                py_repr_str(&crate::pyfmt::os::path_text(src)),
                py_repr_str(&crate::pyfmt::os::path_text(dst))
            ),
        ));
    }
    for p in [src, dst] {
        if special(p) {
            return Err(WorkflowError::stdlib(
                "SpecialFileError",
                format!("`{}` is a named pipe", crate::pyfmt::os::path_text(p)),
            ));
        }
    }
    let mut input = fs::File::open(src).map_err(|e| oserror(&e, Some(src), None))?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o666)
        .open(dst)
        .map_err(|e| {
            if e.raw_os_error() == Some(21) && !py_exists(dst) {
                return WorkflowError::builtin(
                    "FileNotFoundError",
                    format!(
                        "Directory does not exist: {}",
                        crate::pyfmt::os::path_text(dst)
                    ),
                );
            }
            oserror(&e, Some(dst), None)
        })?;
    io::copy(&mut input, &mut output).map_err(|e| oserror(&e, None, None))?;
    drop(output);
    copystat(src, dst)
}

fn copytree(src: &Path, dst: &Path) -> Result<(), CopyFail> {
    let entries = fs::read_dir(src)
        .map_err(|e| oserror(&e, Some(src), None))?
        .flatten()
        .collect::<Vec<_>>();
    makedirs(dst)?;
    let mut errors: Vec<(String, String, String)> = Vec::new();
    for entry in entries {
        let name = entry.file_name();
        let srcname = py_join(src, Path::new(&name));
        let dstname = py_join(dst, Path::new(&name));
        let outcome: Result<(), CopyFail> = (|| {
            let kind = entry
                .file_type()
                .map_err(|e| oserror(&e, Some(&srcname), None))?;
            if kind.is_symlink() {
                let linkto =
                    fs::read_link(&srcname).map_err(|e| oserror(&e, Some(&srcname), None))?;
                std::os::unix::fs::symlink(&linkto, &dstname)
                    .map_err(|e| oserror(&e, Some(&linkto), Some(&dstname)))?;
                Ok(())
            } else if kind.is_dir() {
                copytree(&srcname, &dstname)
            } else {
                copy2(&srcname, &dstname).map_err(CopyFail::from)
            }
        })();
        match outcome {
            Ok(()) => {}
            Err(CopyFail::Collected(CopyErrors(more))) => errors.extend(more),
            Err(CopyFail::Raw(e))
                if e.is_a("OSError")
                    || matches!(e.class(), "Error" | "SameFileError" | "SpecialFileError") =>
            {
                errors.push((
                    crate::pyfmt::os::path_text(&srcname),
                    crate::pyfmt::os::path_text(&dstname),
                    e.message().to_owned(),
                ))
            }
            Err(other) => return Err(other),
        }
    }
    if let Err(e) = copystat(src, dst) {
        errors.push((
            crate::pyfmt::os::path_text(src),
            crate::pyfmt::os::path_text(dst),
            e.message().to_owned(),
        ));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(CopyFail::Collected(CopyErrors(errors)))
    }
}

/// `shutil.rmtree(path)` (errors raised): CPython's fd-based walk. A directory is
/// emptied (files first, then each subdirectory in reverse listing order) and then
/// removed; the first failure raises with the path of the item it failed on.
pub fn rmtree(path: &Path) -> Result<(), WorkflowError> {
    let path = py_normalize(path);
    let meta = fs::symlink_metadata(&path).map_err(|e| oserror(&e, Some(&path), None))?;
    if !meta.is_dir() {
        // `os.open(name, O_RDONLY | O_NONBLOCK)` of a link or file, then the `samestat` check.
        return match fs::File::open(&path) {
            Err(e) => Err(oserror(&e, Some(&path), None)),
            // `OSError("Cannot call rmtree on a symbolic link")` with `err.filename = path`: no errno.
            Ok(_) if meta.file_type().is_symlink() => Err(WorkflowError::builtin(
                "OSError",
                format!(
                    "[Errno None] None: {}",
                    py_repr_str(&crate::pyfmt::os::path_text(&path))
                ),
            )),
            Ok(_) => Err(WorkflowError::builtin(
                "NotADirectoryError",
                format!(
                    "[Errno 20] Not a directory: {}",
                    py_repr_str(&crate::pyfmt::os::path_text(&path))
                ),
            )),
        };
    }
    rmtree_dir(&path)
}

fn rmtree_dir(dir: &Path) -> Result<(), WorkflowError> {
    let entries = fs::read_dir(dir)
        .map_err(|e| oserror(&e, Some(dir), None))?
        .flatten()
        .collect::<Vec<_>>();
    let mut subdirs: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let full = py_join(dir, Path::new(&entry.file_name()));
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            subdirs.push(full);
            continue;
        }
        match fs::remove_file(&full) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(2) => {}
            // The directory's step catches the error and names the directory (`err.filename = path`).
            Err(e) => return Err(oserror(&e, Some(dir), None)),
        }
    }
    for sub in subdirs.into_iter().rev() {
        rmtree_dir(&sub)?;
    }
    match fs::remove_dir(dir) {
        Ok(()) => Ok(()),
        Err(e) => Err(oserror(&e, Some(dir), None)),
    }
}

/// `shutil.move(src, dst)`; the destination it moved to.
pub fn move_path(src: &Path, dst: &Path) -> Result<Option<PathBuf>, WorkflowError> {
    let mut real_dst = dst.to_path_buf();
    if py_is_dir(dst) {
        if samefile(src, dst) && !py_is_symlink(src) {
            fs::rename(src, dst).map_err(|e| oserror(&e, Some(src), Some(dst)))?;
            return Ok(None); // Python returns None here
        }
        real_dst = py_join(dst, std::ffi::OsStr::from_bytes(&basename(src)).as_ref());
        if py_exists(&real_dst) {
            return Err(shutil_error(format!(
                "Destination path '{}' already exists",
                crate::pyfmt::os::path_text(&real_dst)
            )));
        }
    }
    if fs::rename(src, &real_dst).is_ok() {
        return Ok(Some(real_dst));
    }
    if py_is_symlink(src) {
        let linkto = fs::read_link(src).map_err(|e| oserror(&e, Some(src), None))?;
        std::os::unix::fs::symlink(&linkto, &real_dst)
            .map_err(|e| oserror(&e, Some(&linkto), Some(&real_dst)))?;
        fs::remove_file(src).map_err(|e| oserror(&e, Some(src), None))?;
    } else if py_is_dir(src) {
        let mut inside_src = py_realpath(src)?.into_os_string().into_encoded_bytes();
        let mut inside_dst = py_realpath(dst)?.into_os_string().into_encoded_bytes();
        for b in [&mut inside_src, &mut inside_dst] {
            if b.last() != Some(&b'/') {
                b.push(b'/');
            }
        }
        if inside_dst.starts_with(&inside_src) {
            return Err(shutil_error(format!(
                "Cannot move a directory '{}' into itself '{}'.",
                crate::pyfmt::os::path_text(src),
                crate::pyfmt::os::path_text(dst)
            )));
        }
        copytree(src, &real_dst).map_err(CopyFail::into_error)?;
        rmtree(src)?;
    } else {
        copy2(src, &real_dst)?;
        fs::remove_file(src).map_err(|e| oserror(&e, Some(src), None))?;
    }
    Ok(Some(real_dst))
}

/// `shutil._basename(path)`: the part after the last separator once trailing separators are
/// stripped (`"."` stays `"."`, `"a/b/"` is `"b"`).
fn basename(path: &Path) -> Vec<u8> {
    let raw = path.as_os_str().as_bytes();
    let end = raw.iter().rposition(|b| *b != b'/').map_or(0, |i| i + 1);
    let trimmed = &raw[..end];
    match trimmed.iter().rposition(|b| *b == b'/') {
        Some(i) => trimmed[i + 1..].to_vec(),
        None => trimmed.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wc-shutil-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Permission bits are not enforced for root.
    fn enforced(dir: &Path) -> bool {
        let probe = dir.join("probe-dir");
        fs::create_dir(&probe).unwrap();
        fs::set_permissions(&probe, fs::Permissions::from_mode(0o555)).unwrap();
        let denied = fs::write(probe.join("f"), "x").is_err();
        fs::set_permissions(&probe, fs::Permissions::from_mode(0o755)).unwrap();
        denied
    }

    #[test]
    fn a_plain_move_is_a_rename() {
        let dir = scratch("rename");
        fs::create_dir_all(dir.join("src/sub")).unwrap();
        fs::write(dir.join("src/sub/f"), "x").unwrap();
        assert_eq!(
            move_path(&dir.join("src"), &dir.join("dst"))
                .unwrap()
                .unwrap()
                .as_os_str(),
            dir.join("dst").as_os_str()
        );
        assert!(dir.join("dst/sub/f").is_file() && !dir.join("src").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn moving_into_an_existing_directory_nests_the_source() {
        let dir = scratch("nest");
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/f"), "x").unwrap();
        fs::create_dir_all(dir.join("dst")).unwrap();
        assert_eq!(
            move_path(&dir.join("src"), &dir.join("dst"))
                .unwrap()
                .unwrap()
                .as_os_str(),
            dir.join("dst/src").as_os_str()
        );
        assert!(dir.join("dst/src/f").is_file());
        fs::create_dir_all(dir.join("again")).unwrap();
        fs::create_dir_all(dir.join("dst2/again")).unwrap();
        let e = move_path(&dir.join("again"), &dir.join("dst2")).unwrap_err();
        assert_eq!(e.class(), "Error");
        assert!(e.message().starts_with("Destination path '"), "{e}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_rename_falls_back_to_copy_and_remove() {
        let dir = scratch("fallback");
        if !enforced(&dir) {
            return;
        }
        fs::create_dir_all(dir.join("ro/tree/sub")).unwrap();
        fs::write(dir.join("ro/tree/f"), "data").unwrap();
        fs::write(dir.join("ro/tree/sub/g"), "more").unwrap();
        symlink("f", dir.join("ro/tree/link")).unwrap();
        fs::set_permissions(dir.join("ro/tree/f"), fs::Permissions::from_mode(0o751)).unwrap();
        fs::create_dir_all(dir.join("out")).unwrap();
        // The parent of the source is read-only: rename fails, the copy works, the removal of
        // the source directory itself fails and names it.
        fs::set_permissions(dir.join("ro"), fs::Permissions::from_mode(0o555)).unwrap();
        let e = move_path(&dir.join("ro/tree"), &dir.join("out/tree")).unwrap_err();
        fs::set_permissions(dir.join("ro"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(e.class(), "PermissionError");
        assert_eq!(
            e.message(),
            format!(
                "[Errno 13] Permission denied: '{}'",
                dir.join("ro/tree").display()
            )
        );
        assert_eq!(fs::read(dir.join("out/tree/f")).unwrap(), b"data");
        assert_eq!(fs::read(dir.join("out/tree/sub/g")).unwrap(), b"more");
        assert_eq!(
            fs::read_link(dir.join("out/tree/link")).unwrap(),
            Path::new("f")
        );
        let mode = fs::metadata(dir.join("out/tree/f"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o751);
        assert!(
            !dir.join("ro/tree/f").exists(),
            "the contents were removed first"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rmtree_names_the_directory_it_failed_in() {
        let dir = scratch("rmtree");
        if !enforced(&dir) {
            return;
        }
        fs::create_dir_all(dir.join("t/sub")).unwrap();
        fs::write(dir.join("t/sub/f"), "x").unwrap();
        fs::set_permissions(dir.join("t/sub"), fs::Permissions::from_mode(0o555)).unwrap();
        let e = rmtree(&dir.join("t")).unwrap_err();
        fs::set_permissions(dir.join("t/sub"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            e.message(),
            format!(
                "[Errno 13] Permission denied: '{}'",
                dir.join("t/sub").display()
            )
        );
        rmtree(&dir.join("t")).unwrap();
        assert!(!dir.join("t").exists());
        assert_eq!(
            rmtree(&dir.join("t")).unwrap_err().class(),
            "FileNotFoundError"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn copy_errors_are_collected_like_shutil_error() {
        let dir = scratch("collect");
        if !enforced(&dir) {
            return;
        }
        fs::create_dir_all(dir.join("s/locked")).unwrap();
        fs::write(dir.join("s/ok"), "x").unwrap();
        fs::set_permissions(dir.join("s/locked"), fs::Permissions::from_mode(0o000)).unwrap();
        let e = match copytree(&dir.join("s"), &dir.join("d")) {
            Err(f) => f.into_error(),
            Ok(()) => panic!("the unlistable directory must be reported"),
        };
        fs::set_permissions(dir.join("s/locked"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(e.class(), "Error");
        let (s, d) = (dir.join("s/locked"), dir.join("d/locked"));
        assert_eq!(
            e.message(),
            format!(
                "[('{}', '{}', \"[Errno 13] Permission denied: '{}'\")]",
                s.display(),
                d.display(),
                s.display()
            )
        );
        assert!(dir.join("d/ok").is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rmtree_of_a_symlink_is_python_s_errnoless_oserror() {
        let dir = scratch("rmlink");
        fs::create_dir_all(dir.join("t")).unwrap();
        symlink(dir.join("t"), dir.join("l")).unwrap();
        let e = rmtree(&dir.join("l")).unwrap_err();
        assert_eq!(e.class(), "OSError");
        assert_eq!(
            e.message(),
            format!("[Errno None] None: '{}'", dir.join("l").display())
        );
        assert!(dir.join("t").is_dir());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn basename_strips_trailing_separators_only() {
        let b = |p: &str| basename(Path::new(p));
        assert_eq!(b("."), b".");
        assert_eq!(b("a/."), b".");
        assert_eq!(b("a/b/"), b"b");
        assert_eq!(b("a//"), b"a");
        assert_eq!(b("/"), b"");
        assert_eq!(b("x"), b"x");
    }
}
