//! The private directory of a run: made for it, and removed on every way out.

use std::fs::{self, File, Permissions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use workflow_core::pyfmt::os::{oserror_text, path_text};
use workflow_core::temp::{SystemTempRoot, TempRoot};

use super::{path_value, private_copy_failed, text, Context, QueryError, Res};
use crate::gitrepo::temp_error;

const PREFIX: &str = "workflow-controller-query-";

/// Removes the directory when a panic skips the explicit removal.
struct PrivateDir(PathBuf);

impl PrivateDir {
    /// `TemporaryDirectory.cleanup()`; an error is `str(OSError)`.
    fn remove(&self) -> Result<(), String> {
        let failed = match fs::remove_dir_all(&self.0) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                // As Python does: the run may have locked a directory of its own.
                unlock(&self.0);
                fs::remove_dir_all(&self.0).err()
            }
            other => other.err(),
        };
        match failed {
            Some(e) if e.kind() != io::ErrorKind::NotFound => {
                Err(oserror_text(&e, Some(&self.0), None))
            }
            _ => Ok(()),
        }
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

/// Give the owner every right on the directories below `dir`. A link is never followed.
fn unlock(dir: &Path) {
    let mut open = vec![dir.to_owned()];
    while let Some(dir) = open.pop() {
        let _ = fs::set_permissions(&dir, Permissions::from_mode(0o700));
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                open.push(entry.path());
            }
        }
    }
}

/// Make the directory, call `run` with it and remove it.
pub(super) fn with<T>(
    context: &mut Context,
    run: impl FnOnce(&Path, &mut Context) -> Res<T>,
) -> Res<T> {
    let dir = SystemTempRoot.make_dir(PREFIX).map_err(|e| {
        let problem = temp_error(&e);
        private_copy_failed(context, "create the private directory", problem.message())
    })?;
    let dir = PrivateDir(dir);
    let answer = run(&dir.0, context);
    let removed = dir.remove();
    match (answer, removed) {
        (answer, Ok(())) => answer,
        (Ok(_), Err(problem)) => {
            let action = "remove the private directory";
            Err(private_copy_failed(context, action, &problem))
        }
        (Err(QueryError::Refused(mut error)), Err(problem)) => {
            super::set(
                &mut error.evidence,
                "private_dir_removal_error",
                text(problem),
            );
            Err(error.into())
        }
        (Err(error), Err(_)) => Err(error),
    }
}

/// Refuse a private directory on a file system mounted `noexec`, before anything runs: a launcher
/// could not start the native executable there.
pub(super) fn require_executable(private_dir: &Path, context: &Context) -> Res<()> {
    let noexec = is_noexec(private_dir).map_err(|problem| {
        let action = "check that the private directory allows execution";
        private_copy_failed(context, action, &problem)
    })?;
    if !noexec {
        return Ok(());
    }
    let message = format!(
        "{} failed: the private directory {} is on a filesystem mounted noexec, so Workflow's native \
         executable cannot run there; point TMPDIR at an executable filesystem",
        context.query(),
        path_text(private_dir)
    );
    let more = vec![("private_dir", path_value(private_dir))];
    Err(context
        .error(message, "query_private_dir_noexec", more)
        .into())
}

/// The `ST_NOEXEC` of `os.statvfs(dir)`, read from `/proc`: the mount of the open directory is
/// looked up by its id.
fn is_noexec(dir: &Path) -> Result<bool, String> {
    let open = File::open(dir).map_err(|e| oserror_text(&e, Some(dir), None))?;
    let read = |path: String| {
        let bytes = fs::read(&path).map_err(|e| oserror_text(&e, Some(Path::new(&path)), None))?;
        Ok::<_, String>(String::from_utf8_lossy(&bytes).into_owned())
    };
    let fdinfo = read(format!("/proc/self/fdinfo/{}", open.as_raw_fd()))?;
    let id = fdinfo.lines().find_map(|line| line.strip_prefix("mnt_id:"));
    let id = id.ok_or("the kernel names no mount of it")?.trim();
    mount_options(&read("/proc/self/mountinfo".to_owned())?, id)
        .map(|options| options.split(',').any(|option| option == "noexec"))
        .ok_or_else(|| format!("its mount {id} is not in the kernel's list"))
}

/// The options of the mount itself: the sixth field.
fn mount_options<'a>(mountinfo: &'a str, id: &str) -> Option<&'a str> {
    let mut mounts = mountinfo.lines().map(|line| line.split(' '));
    mounts.find_map(|mut fields| (fields.next() == Some(id)).then(|| fields.nth(4))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mount_options_are_found_by_id() {
        let mounts = "21 1 8:1 / / rw,relatime shared:1 - ext4 /dev/a rw\n\
                      121 21 0:5 / /tmp rw,nosuid,noexec shared:2 - tmpfs tmpfs rw\n";
        assert_eq!(mount_options(mounts, "121"), Some("rw,nosuid,noexec"));
        assert_eq!(mount_options(mounts, "21"), Some("rw,relatime"));
        assert_eq!(mount_options(mounts, "2"), None);
    }

    #[test]
    fn proc_is_mounted_noexec_when_the_kernel_says_so() {
        let listed = fs::read_to_string("/proc/self/mountinfo").unwrap();
        let of = |point: &str| {
            let mut lines = listed.lines().rev();
            let line = lines.find(|line| line.split(' ').nth(4) == Some(point));
            line.and_then(|line| line.split(' ').nth(5))
        };
        for point in ["/", "/proc"] {
            if let Some(options) = of(point) {
                let expected = options.split(',').any(|o| o == "noexec");
                assert_eq!(is_noexec(Path::new(point)), Ok(expected), "{point}");
            }
        }
    }

    #[test]
    fn a_locked_folder_does_not_stop_the_removal() {
        let dir = PrivateDir(SystemTempRoot.make_dir(PREFIX).unwrap());
        let inner = dir.0.join("a/b");
        fs::create_dir_all(&inner).unwrap();
        fs::write(inner.join("file"), "x").unwrap();
        fs::set_permissions(&inner, Permissions::from_mode(0o000)).unwrap();
        fs::set_permissions(dir.0.join("a"), Permissions::from_mode(0o000)).unwrap();
        assert_eq!(dir.remove(), Ok(()));
        assert!(!dir.0.exists());
        assert_eq!(dir.remove(), Ok(()));
    }
}
