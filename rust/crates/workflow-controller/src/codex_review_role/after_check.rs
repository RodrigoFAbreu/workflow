//! Whether the clone is as it was when the run began.
//!
//! The worker can write the index, the configuration and the attributes of its clone. So the tree is
//! compared with the commit through an index that the worker never had, and each tracked file by its kind,
//! its executable bit and its bytes. No filter and no program of the clone runs: only its refs and `HEAD`
//! are read with its settings, which starts nothing, and its objects through a [`View`].

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pure_state::verifier::git_blob_sha1;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{oserror, py_join, read_bytes, str_units, walk_scan};
use workflow_core::pyfmt::{py_strip, splitlines};
use workflow_platform::process::Interrupts;

use super::{shown, InputManifest, MAX_INPUT_FILE_BYTES};
use crate::codex_worker_sandbox::WorkerLayout;
use crate::codex_worker_tree::{scrubbed_runner, Prepared};
use crate::gitrepo::{subprocess_runner, Basis, Runner, View};
use crate::review::{private_git_environ, Result, ReviewError};
use crate::runtime::{git_exception, path_repr, random_hex, Raised};

/// The folder of the inputs, which are compared with their digests.
const INPUTS: &str = ".ai-review";

fn is_input(rel: &[u8]) -> bool {
    let rest = rel.strip_prefix(INPUTS.as_bytes());
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(b"/"))
}

fn changed(rel: &[u8]) -> String {
    format!("changed or new path {}", shown(OsStr::from_bytes(rel)))
}

/// `str(exc)` of an `OSError`; every other error goes on.
fn os_text(error: ReviewError) -> Result<String> {
    match error {
        ReviewError::Raised(error) if error.is_a("OSError") => Ok(error.to_string()),
        other => Err(other),
    }
}

/// Says in which ways the clone differs from what the run got; nothing when it is unchanged.
pub fn after_check(
    prepared: &Prepared,
    layout: &WorkerLayout,
    manifest: &InputManifest,
    interrupts: &Interrupts,
) -> Result<Vec<String>> {
    let runner = scrubbed_runner(&layout.base());
    let clone = Clone {
        path: &prepared.path,
        runner: &runner,
        interrupts,
    };
    let mut problems = Vec::new();
    if let Err(error) = clone.compare(prepared, &layout.base(), &mut problems) {
        problems.push(os_text(error)?);
    }
    compare_inputs(&prepared.path, manifest, &mut problems)?;
    Ok(problems)
}

/// The clone after the run.
struct Clone<'a> {
    path: &'a Path,
    runner: &'a Runner<'a>,
    interrupts: &'a Interrupts,
}

impl Clone<'_> {
    fn check(&self) -> Result<()> {
        self.interrupts
            .check()
            .map_err(|_| ReviewError::Interrupted)
    }

    fn git(&self, runner: &Runner, args: &[&str]) -> Result<Vec<u8>> {
        self.check()?;
        let mut argv: Vec<OsString> = vec!["git".into(), "-C".into(), self.path.into()];
        argv.extend(args.iter().map(OsString::from));
        let done = runner(&argv).map_err(|error| git_exception(&error));
        let failure = match done {
            Ok(done) if done.status == 0 => return Ok(done.stdout),
            Ok(done) => {
                let said = String::from_utf8_lossy(&done.stderr);
                let message = format!("git {} failed: {}", args.join(" "), py_strip(&said));
                WorkflowError::builtin("OSError", message)
            }
            Err(error) => error,
        };
        // A Ctrl-C reaches Git too, so when both are there it is why Git failed.
        self.check()?;
        Err(failure.into())
    }

    /// Adds what differs in the files, the refs and `HEAD`. What was found before an error stays.
    fn compare(&self, prepared: &Prepared, base: &Path, problems: &mut Vec<String>) -> Result<()> {
        let scratch = Scratch::new(base)?;
        match self.compare_files(prepared, base, &scratch.0, problems) {
            Err(ReviewError::Interrupted) => return Err(ReviewError::Interrupted),
            found => {
                scratch.remove()?;
                found?;
            }
        }
        let format = "--format=%(refname) %(objectname)";
        let refs = lines(&self.git(self.runner, &["for-each-ref", format])?);
        let branch = format!("refs/heads/{}", prepared.branch);
        if refs != [OsString::from(format!("{branch} {}", prepared.base))] {
            problems.push(format!("refs are {}", repr_list(&refs)));
        }
        let head = self.git(self.runner, &["symbolic-ref", "-q", "HEAD"])?;
        let head = shown(OsStr::from_bytes(&head));
        let head = py_strip(&head);
        if head != branch {
            problems.push(format!("HEAD is {head}"));
        }
        Ok(())
    }

    /// Adds every path that the commit does not have, ignored ones too, and every tracked one that differs.
    /// The first needs an index of the commit, which is kept in `scratch`, outside the clone.
    fn compare_files(
        &self,
        prepared: &Prepared,
        base: &Path,
        scratch: &Path,
        problems: &mut Vec<String>,
    ) -> Result<()> {
        let commit = prepared.base.as_str();
        let view = View::new(&scratch.join("git"), self.path, &Basis::of_commit(commit))?;
        let mut env = private_git_environ(base);
        env.insert("GIT_INDEX_FILE".into(), scratch.join("index").into());
        let fresh = subprocess_runner(Some(env), None);
        let fresh = |argv: &[OsString]| view.run(&fresh, argv);
        self.git(&fresh, &["read-tree", commit])?;
        let listing = self.git(&fresh, &["ls-files", "-z", "--others"])?;
        let args = ["ls-tree", "-r", "-l", "-z", "--full-tree", commit];
        let tree = self.git(&fresh, &args)?;
        let others = listing.split(|byte| *byte == 0);
        let others = others.filter(|rel| !rel.is_empty() && !is_input(rel));
        problems.extend(others.map(changed));
        problems.extend(self.tracked_problems(&fresh, &tree)?);
        Ok(())
    }

    /// The tracked paths that differ from the output of `ls-tree -r -l -z`.
    fn tracked_problems(&self, objects: &Runner, tree: &[u8]) -> Result<Vec<String>> {
        let mut problems = Vec::new();
        for entry in tree.split(|byte| *byte == 0).filter(|e| !e.is_empty()) {
            let tab = entry.iter().position(|byte| *byte == b'\t');
            let (head, rel) = entry.split_at(tab.unwrap_or(entry.len()));
            let rel = rel.get(1..).unwrap_or_default();
            if is_input(rel) {
                continue;
            }
            let head = String::from_utf8_lossy(head);
            if !self.is_same(objects, &head, rel)? {
                problems.push(changed(rel));
            }
        }
        Ok(problems)
    }

    /// Whether the file at `rel` is what the entry `<mode> blob <id> <size>` says.
    ///
    /// A file is the same when its bytes have the id, or when both sides are equal with each CRLF read as
    /// LF, because a checkout may convert line ends. A file of more than twice the size can be neither, so
    /// it is not read: the worker chose how large it is.
    fn is_same(&self, objects: &Runner, head: &str, rel: &[u8]) -> Result<bool> {
        let head: Vec<&str> = head.split_ascii_whitespace().collect();
        let [mode, _, id, size] = head[..] else {
            return Ok(false);
        };
        let path = py_join(self.path, Path::new(OsStr::from_bytes(rel)));
        let Ok(info) = fs::symlink_metadata(&path) else {
            return Ok(false);
        };
        let kind = info.file_type();
        match mode {
            "160000" => Ok(kind.is_dir()),
            "120000" if kind.is_symlink() => {
                let target = fs::read_link(&path).map_err(|e| oserror(&e, Some(&path), None))?;
                Ok(blob_id(target.as_os_str().as_bytes(), id.len()) == id)
            }
            "100644" | "100755" if kind.is_file() => {
                // Git prints `-` or `BAD` for a blob that it cannot read.
                let Ok(size) = size.parse::<u64>() else {
                    return Ok(false);
                };
                let is_executable = info.mode() & 0o100 != 0;
                if is_executable != (mode == "100755") || info.len() > size.saturating_mul(2) {
                    return Ok(false);
                }
                let Ok(data) = read_bytes(&path) else {
                    return Ok(false);
                };
                if blob_id(&data, id.len()) == id {
                    return Ok(true);
                }
                match self.git(objects, &["cat-file", "blob", id]) {
                    Ok(blob) => Ok(blob_id(&blob, id.len()) == id && lf(&data) == lf(&blob)),
                    Err(error) => os_text(error).map(|_| false),
                }
            }
            _ => Ok(false),
        }
    }
}

/// The id that Git gives `data` in a repository whose ids have `width` digits.
fn blob_id(data: &[u8], width: usize) -> String {
    if width != 64 {
        return git_blob_sha1(data);
    }
    sha256_hex(&[format!("blob {}\0", data.len()).as_bytes(), data].concat())
}

/// `data` with each CRLF as LF.
fn lf(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for (at, byte) in data.iter().enumerate() {
        if *byte != b'\r' || data.get(at + 1) != Some(&b'\n') {
            out.push(*byte);
        }
    }
    out
}

/// The lines of an output. Python's other line ends count only where all of it is text.
fn lines(output: &[u8]) -> Vec<OsString> {
    match std::str::from_utf8(output) {
        Ok(text) => splitlines(text, false)
            .into_iter()
            .map(OsString::from)
            .collect(),
        Err(_) => {
            let lines = output.strip_suffix(b"\n").unwrap_or(output);
            let lines = lines.split(|byte| *byte == b'\n');
            lines
                .map(|line| OsString::from_vec(line.to_vec()))
                .collect()
        }
    }
}

fn repr_list(items: &[OsString]) -> String {
    let items: Vec<String> = items.iter().map(path_repr).collect();
    format!("[{}]", items.join(", "))
}

/// A folder of our own beside the clone, removed at the end.
struct Scratch(PathBuf);

impl Scratch {
    fn new(base: &Path) -> Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let path = base.join(format!("tmp{}", random_hex(8)?));
        let made = fs::DirBuilder::new().mode(0o700).create(&path);
        made.map_err(|error| oserror(&error, Some(&path), None))?;
        Ok(Scratch(path))
    }

    /// Removes it. As for Python, a clone is not known to be unchanged when this fails.
    fn remove(&self) -> Result<()> {
        match fs::remove_dir_all(&self.0) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(oserror(&error, Some(&self.0), None).into())
            }
            _ => Ok(()),
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Adds what differs between the folder of the inputs and the manifest. A file is read only while it can
/// still be the input.
fn compare_inputs(
    clone: &Path,
    manifest: &InputManifest,
    problems: &mut Vec<String>,
) -> Result<()> {
    let folder = clone.join(INPUTS);
    if fs::symlink_metadata(&folder).is_ok_and(|info| info.is_symlink()) {
        problems.push(format!("symlink {INPUTS}"));
    }
    let mut seen = BTreeSet::new();
    let mut walk = Walk {
        manifest,
        problems,
        seen: &mut seen,
    };
    walk.folder(&folder, OsStr::new(INPUTS))?;
    let known: BTreeSet<OsString> = manifest.keys().cloned().collect();
    let mut other: Vec<OsString> = seen.symmetric_difference(&known).cloned().collect();
    if !other.is_empty() {
        other.sort_by_cached_key(|rel| str_units(rel.as_bytes()));
        problems.push(format!(
            "{INPUTS} holds {} beyond or short of the inputs",
            repr_list(&other)
        ));
    }
    Ok(())
}

struct Walk<'a> {
    manifest: &'a InputManifest,
    problems: &'a mut Vec<String>,
    seen: &'a mut BTreeSet<OsString>,
}

impl Walk<'_> {
    /// Looks at one folder and then at those below it, never through a link. The first folder may itself be
    /// a link, as for Python. A folder that cannot be listed is empty here, so its inputs are missing.
    fn folder(&mut self, path: &Path, rel: &OsStr) -> Result<()> {
        let Some((folders, files)) = walk_scan(path) else {
            return Ok(());
        };
        let below = |name: &OsStr| {
            let mut below = rel.to_owned();
            below.push("/");
            below.push(name);
            (path.join(name), below)
        };
        let mut open = Vec::new();
        for name in folders {
            let (path, rel) = below(&name);
            if lstat(&path)?.is_symlink() {
                self.problems.push(format!("symlink {}", shown(&rel)));
            } else {
                open.push((path, rel));
            }
        }
        for name in files {
            let (path, rel) = below(&name);
            self.file(&path, rel)?;
        }
        open.iter()
            .try_for_each(|(path, rel)| self.folder(path, rel))
    }

    fn file(&mut self, path: &Path, rel: OsString) -> Result<()> {
        let info = lstat(path)?;
        let name = shown(&rel);
        if !info.is_file() {
            self.problems.push(format!("non-regular {name}"));
            return Ok(());
        }
        let problem = self.manifest.get(&rel).and_then(|copied| {
            if info.len() > MAX_INPUT_FILE_BYTES as u64 {
                return Some(format!("input {name} changed"));
            }
            match read_bytes(path) {
                Err(error) => {
                    let problem = Raised::from(error.exception(path));
                    Some(format!("input {name} cannot be read: {problem}"))
                }
                Ok(data) if sha256_hex(&data) != copied.sha256 => {
                    Some(format!("input {name} changed"))
                }
                Ok(_) if info.mode() & 0o7777 != copied.mode => {
                    Some(format!("input {name} changed mode"))
                }
                Ok(_) => None,
            }
        });
        self.problems.extend(problem);
        self.seen.insert(rel);
        Ok(())
    }
}

fn lstat(path: &Path) -> Result<fs::Metadata> {
    let info = fs::symlink_metadata(path);
    info.map_err(|error| oserror(&error, Some(path), None).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_scratch_folder_that_cannot_be_removed_is_an_error() {
        let base = std::env::temp_dir().join(format!("after-check-{}", random_hex(8).unwrap()));
        fs::create_dir(&base).unwrap();
        let mode = |mode| fs::set_permissions(&base, fs::Permissions::from_mode(mode)).unwrap();
        let scratch = Scratch::new(&base).unwrap();
        mode(0o500);
        let refused = scratch.remove();
        mode(0o700);
        // Root may remove it all the same.
        if scratch.0.exists() {
            assert!(os_text(refused.unwrap_err())
                .unwrap()
                .starts_with("[Errno 13]"));
        }
        assert!(scratch.remove().is_ok() && scratch.remove().is_ok());
        fs::remove_dir(&base).unwrap();
    }
}
