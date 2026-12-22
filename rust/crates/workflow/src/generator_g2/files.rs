//! File operations and archive assembly in shell execution order.

use super::{
    io_message, is_link, nul_fields, status, substitution, Review, Shell, Step, AMENDMENT, ARCHIVE,
    CHANGES, CONFLICTING_PATHSPEC_ENV,
};
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufRead, BufReader};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{symlink, DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

impl Shell<'_> {
    pub(super) fn redirect(&mut self, path: &Path, line: usize) -> Step<File> {
        File::create(path).map_err(|error| self.redirect_error(path, line, &error))
    }

    fn redirect_error(&mut self, path: &Path, line: usize, error: &io::Error) -> i32 {
        self.argument_error(
            &format!("{}: line {line}: ", self.prog.to_string_lossy()),
            path.as_os_str(),
            &format!(": {}", io_message(error)),
        )
    }

    pub(super) fn write(
        &mut self,
        out: &mut File,
        body: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> Step {
        body(out).map_err(|error| self.error(format!("write error: {}", io_message(&error))))
    }

    pub(super) fn mkdir(&mut self, path: &Path, line: usize) -> Step {
        self.run_mkdir(Command::new("mkdir"), path, line)
    }

    fn run_mkdir(&mut self, mut command: Command, path: &Path, line: usize) -> Step {
        for name in CONFLICTING_PATHSPEC_ENV {
            command.env_remove(name);
        }
        match command.arg("-p").arg(path).stdin(Stdio::inherit()).output() {
            Ok(result) => {
                self.out.stdout.extend(result.stdout);
                self.out.stderr.extend(result.stderr);
                status(
                    result
                        .status
                        .code()
                        .unwrap_or_else(|| 128 + result.status.signal().unwrap_or(1)),
                )
            }
            Err(error) => {
                self.error(format!(
                    "{}: line {line}: mkdir: {}",
                    self.prog.to_string_lossy(),
                    if error.kind() == io::ErrorKind::NotFound {
                        "command not found".into()
                    } else {
                        io_message(&error)
                    }
                ));
                Err(if error.kind() == io::ErrorKind::NotFound {
                    127
                } else {
                    126
                })
            }
        }
    }

    pub(super) fn remove(&mut self, path: &Path) -> Step {
        let result = match path.symlink_metadata() {
            Ok(meta) if meta.is_dir() => {
                let mut failed = false;
                match fs::read_dir(path) {
                    Ok(entries) => {
                        for entry in entries {
                            match entry {
                                Ok(entry) => failed |= self.remove(&entry.path()).is_err(),
                                Err(error) => {
                                    self.utility_error("rm: cannot remove ", path, &error);
                                    failed = true;
                                }
                            }
                        }
                    }
                    Err(error) => {
                        return Err(self.utility_error("rm: cannot remove ", path, &error));
                    }
                }
                if failed {
                    return Err(1);
                }
                fs::remove_dir(path)
            }
            Ok(_) => fs::remove_file(path),
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => Ok(()),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                Ok(())
            }
            Err(error) => Err(self.utility_error("rm: cannot remove ", path, &error)),
        }
    }

    pub(super) fn glob_prefix(&self, parent: &Path, prefix: &str) -> Vec<PathBuf> {
        let mut paths: Vec<_> = fs::read_dir(parent)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_name().as_bytes().starts_with(prefix.as_bytes()))
            .map(|entry| entry.path())
            .collect();
        paths.sort_unstable_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
        paths
    }

    pub(super) fn make_outgoing(&mut self) -> Step<PathBuf> {
        let tmp = std::env::var_os("TMPDIR")
            .filter(|path| !path.is_empty())
            .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
        loop {
            let token = self.generator("token", &[], false)?;
            let token = std::str::from_utf8(&token).expect("ASCII token");
            let path = tmp.join(format!("tmp.{}", &token[..10]));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(self.utility_error(
                        "mktemp: failed to create directory via template ",
                        &tmp.join("tmp.XXXXXXXXXX"),
                        &error,
                    ))
                }
            }
        }
    }

    pub(super) fn copy(&mut self, src: &Path, dest: &Path, no_follow: bool) -> Step {
        let target;
        let dest = if dest.is_dir() {
            target = dest.join(src.file_name().expect("copy source has a name"));
            &target
        } else {
            dest
        };
        if no_follow && is_link(src) {
            let result = fs::read_link(src).and_then(|link| {
                if dest.symlink_metadata().is_ok() {
                    fs::remove_file(dest)?;
                }
                symlink(link, dest)
            });
            return result.map_err(|error| {
                self.utility_error("cp: cannot create symbolic link ", dest, &error)
            });
        }
        let mut source = File::open(src).map_err(|error| {
            self.argument_error(
                "cp: cannot open ",
                &quoted(src),
                &format!(" for reading: {}", io_message(&error)),
            )
        })?;
        let mode = source
            .metadata()
            .map_err(|error| self.utility_error("cp: cannot stat ", src, &error))?
            .permissions()
            .mode();
        if is_link(dest) && !dest.exists() && std::env::var_os("POSIXLY_CORRECT").is_none() {
            return Err(self.argument_error(
                "cp: not writing through dangling symlink ",
                &quoted(dest),
                "",
            ));
        }
        let mut output = OpenOptions::new()
            .mode(mode & 0o777)
            .write(true)
            .create(true)
            .truncate(true)
            .open(dest)
            .map_err(|error| self.utility_error("cp: cannot create regular file ", dest, &error))?;
        io::copy(&mut source, &mut output)
            .map_err(|error| self.utility_error("cp: error writing ", dest, &error))?;
        Ok(())
    }

    pub(super) fn copy_changed(&mut self, review: &Review<'_>) -> Step {
        self.remove(&review.files)?;
        self.mkdir(&review.files, 579)?;
        let diff = self.git_raw(
            &["diff", "--name-status", "-z", &review.base, "--", "."],
            None,
        );
        self.out.stderr.extend(diff.stderr);
        let mut fields = nul_fields(&diff.stdout);
        while let (Some(kind), Some(mut name)) = (fields.next(), fields.next()) {
            if name.is_empty() {
                continue;
            }
            if kind.starts_with(b"R") {
                name = fields.next().ok_or(1)?;
            }
            if kind.starts_with(b"D") || name.starts_with(b".ai-review/source/") {
                continue;
            }
            let path = Path::new(OsStr::from_bytes(&name));
            if path.is_file() && has_symlink_component(&name) {
                let real = self.realpath(path);
                if real.status != 0 {
                    self.warn_changed(&substitution(real.stdout), path);
                    continue;
                }
                if !self.git_lists(&substitution(real.stdout)) {
                    self.warn_changed(b"it resolves to a path Git does not track", path);
                    continue;
                }
            }
            if path.is_file() {
                self.copy_into_files(&review.files, path, false, 622)?;
            }
        }
        Ok(())
    }

    pub(super) fn copy_context(&mut self, review: &Review<'_>) -> Step {
        let list = review.bundle.join("CONTEXT_FILES.txt");
        if !fs::metadata(&list).is_ok_and(|meta| meta.len() > 0) {
            return Ok(());
        }
        let input = File::open(&list).map_err(|error| self.redirect_error(&list, 700, &error))?;
        let mut input = BufReader::new(input);
        let mut name = Vec::new();
        loop {
            name.clear();
            input
                .read_until(b'\n', &mut name)
                .map_err(|error| self.redirect_error(&list, 650, &error))?;
            if name.pop() != Some(b'\n') {
                break;
            }
            name.retain(|byte| *byte != 0);
            if name.is_empty() {
                continue;
            }
            let path = Path::new(OsStr::from_bytes(&name));
            if name.starts_with(b".ai-review/source/") {
                self.argument_error(
                    "warning: skipping source-proposal path in CONTEXT_FILES.txt (WFR-16): ",
                    path.as_os_str(),
                    "",
                );
                continue;
            }
            if let Some(reason) = context_refusal(&name) {
                self.warn_context(reason.as_bytes(), path);
                continue;
            }
            if is_link(path) {
                self.warn_context(b"a symlink", path);
                continue;
            }
            if !path.is_file() {
                self.argument_error(
                    "warning: context file listed but not found: ",
                    path.as_os_str(),
                    "",
                );
                continue;
            }
            if !self.git_lists(&name) || review.untracked.iter().any(|file| file.as_bytes() == name)
            {
                self.warn_context(b"not a file Git tracks", path);
                continue;
            }
            let real = self.realpath(path);
            if real.status != 0 {
                self.warn_context(&substitution(real.stdout), path);
                continue;
            }
            self.copy_into_files(&review.files, path, true, 697)?;
        }
        Ok(())
    }

    fn git_lists(&mut self, name: &[u8]) -> bool {
        let result = if let Ok(path) = std::str::from_utf8(name) {
            self.git_raw(
                &["--literal-pathspecs", "ls-files", "-z", "--", path],
                Some(Vec::new()),
            )
        } else {
            // No pathspec-from-file support in ls-files. Find the exact index entry
            // in the same NUL-delimited listing instead of decoding its name.
            let result = self.git_raw(
                &["--literal-pathspecs", "ls-files", "-z", "--"],
                Some(Vec::new()),
            );
            self.out.stderr.extend(result.stderr);
            return nul_fields(&result.stdout).any(|field| field == name);
        };
        self.out.stderr.extend(result.stderr);
        let first = nul_fields(&result.stdout).next();
        first.is_some_and(|field| field == name)
    }

    fn realpath(&mut self, path: &Path) -> workflow_core::generator_g1::Output {
        let out = workflow_core::generator_g1::run(&[
            "realpath".into(),
            self.root_arg(),
            path.as_os_str().into(),
        ]);
        self.out.stderr.extend_from_slice(&out.stderr);
        out
    }

    fn warn_changed(&mut self, reason: &[u8], path: &Path) {
        self.copy_warning(b"warning: skipping changed path (", reason, path);
    }

    fn warn_context(&mut self, reason: &[u8], path: &Path) {
        self.copy_warning(
            b"warning: skipping context file in CONTEXT_FILES.txt (",
            reason,
            path,
        );
    }

    fn copy_warning(&mut self, prefix: &[u8], reason: &[u8], path: &Path) {
        self.out.stderr.extend_from_slice(prefix);
        self.out.stderr.extend_from_slice(reason);
        self.out.stderr.extend_from_slice(b"): ");
        self.error(path.as_os_str().as_bytes());
    }

    fn copy_into_files(&mut self, files: &Path, src: &Path, no_follow: bool, line: usize) -> Step {
        let bytes = src.as_os_str().as_bytes();
        let base = bytes
            .iter()
            .rposition(|b| *b == b'/')
            .map_or(b".".as_slice(), |i| &bytes[..i]);
        // dirname is used inside a command substitution, so a trailing newline
        // in a directory name is removed before mkdir, but not from the cp path.
        let parent = OsString::from_vec(substitution(base.to_vec()));
        self.mkdir(&files.join(parent), line)?;
        self.copy(src, &files.join(src), no_follow)
    }

    pub(super) fn write_archive(&mut self, review: &Review<'_>) -> Step<PathBuf> {
        let archive = review.archive_root.join(ARCHIVE);
        let temp = review.archive_root.join("review-bundle.tar.gz.tmp");
        let mut tar = Command::new("tar");
        for name in CONFLICTING_PATHSPEC_ENV {
            tar.env_remove(name);
        }
        tar.arg("-czf")
            .arg(&temp)
            .arg("-C")
            .arg(&review.archive_root);
        if review.plan() && review.archive_root.join(AMENDMENT).is_file() {
            tar.arg(AMENDMENT);
        }
        let changes = review.archive_root.join(CHANGES);
        if (review.plan() || !review.item.is_empty())
            && changes.is_file()
            && self.changes_stage_matches(review, &changes)
        {
            tar.arg(CHANGES);
        }
        // GNU tar and its gzip filter define the archive's bytes, including member
        // order, header fields, hard links and compression. Neither is a coreutil.
        match tar.arg("current").stdin(Stdio::inherit()).output() {
            Ok(result) => {
                self.out.stdout.extend(result.stdout);
                self.out.stderr.extend(result.stderr);
                status(
                    result
                        .status
                        .code()
                        .unwrap_or_else(|| -result.status.signal().unwrap_or(1)),
                )?;
            }
            Err(error) => {
                self.error(format!(
                    "{}: line 952: tar: {}",
                    self.prog.to_string_lossy(),
                    if error.kind() == io::ErrorKind::NotFound {
                        "command not found".into()
                    } else {
                        io_message(&error)
                    }
                ));
                return Err(if error.kind() == io::ErrorKind::NotFound {
                    127
                } else {
                    126
                });
            }
        }
        let dest = if archive.is_dir() {
            archive.join("review-bundle.tar.gz.tmp")
        } else {
            archive.clone()
        };
        fs::rename(&temp, &dest).map_err(|error| {
            if dest.is_dir() {
                self.out
                    .stderr
                    .extend_from_slice(b"mv: cannot overwrite directory ");
                self.out.stderr.extend_from_slice(quoted(&dest).as_bytes());
                return self.argument_error(" with non-directory ", &quoted(&temp), "");
            }
            self.out.stderr.extend_from_slice(b"mv: cannot move ");
            self.out.stderr.extend_from_slice(quoted(&temp).as_bytes());
            self.argument_error(" to ", &quoted(&dest), &format!(": {}", io_message(&error)))
        })?;
        Ok(archive)
    }

    fn changes_stage_matches(&mut self, review: &Review<'_>, path: &Path) -> bool {
        let result = fs::read(path);
        let wanted = if review.plan() {
            b"stage: plan".as_slice()
        } else {
            b"stage: implementation"
        };
        match result {
            Ok(bytes) => bytes
                .split(|byte| *byte == b'\n')
                .any(|line| line == wanted),
            Err(error) => {
                self.argument_error(
                    "grep: ",
                    path.as_os_str(),
                    &format!(": {}", io_message(&error)),
                );
                false
            }
        }
    }

    fn utility_error(&mut self, prefix: &str, path: &Path, error: &io::Error) -> i32 {
        let path = if prefix.starts_with("mkdir:") || prefix.starts_with("mktemp:") {
            locale_quoted(path)
        } else {
            quoted(path)
        };
        self.argument_error(prefix, &path, &format!(": {}", io_message(error)))
    }
}

fn has_symlink_component(path: &[u8]) -> bool {
    path.iter()
        .enumerate()
        .filter_map(|(i, byte)| (*byte == b'/').then_some(&path[..i]))
        .chain([path])
        .any(|prefix| is_link(Path::new(OsStr::from_bytes(prefix))))
}

fn context_refusal(path: &[u8]) -> Option<&'static str> {
    let components = || path.split(|byte| *byte == b'/');
    if path.starts_with(b"/") {
        Some("an absolute path")
    } else if path.starts_with(b"~") {
        Some("a path starting with ~")
    } else if components().any(|component| component == b"..") {
        Some("a .. path component")
    } else if components().any(|component| component == b".git") {
        Some("inside .git")
    } else if components().any(|component| matches!(component, b"." | b"")) {
        Some("not a normalized repository-relative path")
    } else {
        None
    }
}

// mktemp uses gnulib's locale quotes. cp and mv use shell quotes.
fn locale_quoted(path: &Path) -> OsString {
    let utf8 = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .filter_map(std::env::var_os)
        .find(|value| !value.is_empty())
        .is_some_and(|locale| {
            let lower = locale.to_string_lossy().to_ascii_lowercase();
            lower.ends_with(".utf8") || lower.ends_with(".utf-8")
        });
    if utf8 {
        let mut result = OsString::from("‘");
        result.push(path);
        result.push("’");
        result
    } else {
        quoted(path)
    }
}

fn quoted(path: &Path) -> OsString {
    let mut quoted = Vec::new();
    let mut escaping = false;
    quoted.push(b'\'');
    for byte in path.as_os_str().as_bytes() {
        let control = byte.is_ascii_control();
        if control != escaping {
            quoted.extend_from_slice(if control { b"'$'" } else { b"''" });
            escaping = control;
        }
        match byte {
            b'\n' => quoted.extend_from_slice(b"\\n"),
            b'\r' => quoted.extend_from_slice(b"\\r"),
            b'\t' => quoted.extend_from_slice(b"\\t"),
            b'\'' => quoted.extend_from_slice(b"'\\''"),
            _ if control => quoted.extend_from_slice(format!("\\{byte:03o}").as_bytes()),
            _ => quoted.push(*byte),
        }
    }
    quoted.push(b'\'');
    OsString::from_vec(quoted)
}

#[cfg(test)]
mod mkdir_tests {
    use super::*;
    use workflow_core::generator_g1::Output;
    use workflow_core::git::SystemGit;

    #[test]
    fn mkdir_success() {
        let root = std::env::temp_dir().join(format!("g2-mkdir-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let git = SystemGit::default();
        let mut shell = Shell {
            git: &git,
            out: Output::default(),
            cwd: None,
            prog: OsStr::new("script"),
        };
        assert_eq!(shell.mkdir(&root.join("nested"), 226), Ok(()));
        assert!(root.join("nested").is_dir());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mkdir_failure_preserves_stderr_and_status() {
        let git = SystemGit::default();
        let mut shell = Shell {
            git: &git,
            out: Output::default(),
            cwd: None,
            prog: OsStr::new("script"),
        };
        let mut command = Command::new("sh");
        command.args(["-c", "printf 'fixture failure\\n' >&2; exit 42"]);
        assert_eq!(shell.run_mkdir(command, Path::new("unused"), 226), Err(42));
        assert_eq!(shell.out.stderr, b"fixture failure\n");
    }

    #[test]
    fn mkdir_missing_reports_bash_diagnostic() {
        let git = SystemGit::default();
        let mut shell = Shell {
            git: &git,
            out: Output::default(),
            cwd: None,
            prog: OsStr::new("script"),
        };
        let mut command = Command::new("mkdir");
        command.env("PATH", "/nonexistent-g2-mkdir-test");
        assert_eq!(shell.run_mkdir(command, Path::new("unused"), 226), Err(127));
        assert_eq!(
            shell.out.stderr,
            b"script: line 226: mkdir: command not found\n"
        );
    }
}
