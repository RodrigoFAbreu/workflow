//! What a clone holds that neither its commits nor its `git status` show.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use workflow_core::git::{GitError, GitOutput};
use workflow_core::pyfmt::os::oserror;

use super::{
    call_runner, could_not_run, failure, stripped, Basis, GitRepoError, Mode, Res, Runner, View,
    LANDING_CONFIG, NO_COMMIT_GRAPH, QUIET_READ_OPTIONS,
};

/// Runs a command that reads data from its standard input.
pub type Asker<'a> = dyn Fn(&[OsString], &[u8]) -> Result<GitOutput, GitError> + 'a;

/// Only the rules of the project and of `.git/info/exclude`.
const NO_FILE_OF_THE_SETTINGS: [&str; 2] = ["-c", "core.excludesFile=/dev/null"];
const IGNORE_FILE: &str = ".gitignore";
/// The start of a `CACHEDIR.TAG`, with which a tool marks a folder that it can make again.
const CACHE_TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// The output of `git -C <place> <args>`, whose exit status is 0 or also `accepted`.
pub(super) fn read(
    place: &Path,
    args: &[&OsStr],
    runner: Option<&Runner>,
    accepted: i32,
) -> Res<(i32, Vec<u8>)> {
    let start = [OsStr::new("git"), OsStr::new("-C"), place.as_os_str()];
    let argv = start.iter().chain(args);
    let argv: Vec<OsString> = argv.map(|arg| (*arg).to_owned()).collect();
    let result = call_runner(&argv, runner, Mode::Quiet);
    let result = result.map_err(|error| could_not_run("in the clone", &argv, error))?;
    if result.status == 0 || result.status == accepted {
        return Ok((result.status, result.stdout));
    }
    let said = stripped(&result.stderr);
    let message = format!("git failed in the clone (exit {}): {said}", result.status);
    Err(failure(message, &argv, Some(&result), &[]))
}

fn output(place: &Path, args: &[&str], runner: Option<&Runner>) -> Res<Vec<u8>> {
    let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    Ok(read(place, &args, runner, 0)?.1)
}

/// The same with the options that switch the programs of a repository off.
fn quiet(place: &Path, args: &[&str], runner: Option<&Runner>) -> Res<Vec<u8>> {
    output(place, &[LANDING_CONFIG, args].concat(), runner)
}

fn records(output: &[u8]) -> impl Iterator<Item = &[u8]> {
    let records = output.split(|byte| *byte == 0);
    records.filter(|record| !record.is_empty())
}

fn named(path: &[u8]) -> &Path {
    Path::new(OsStr::from_bytes(path))
}

/// What a system call for the path answered, as Python raises it.
fn at<T>(path: &Path, done: io::Result<T>) -> Res<T> {
    done.map_err(|error| GitRepoError::from(oserror(&error, Some(path), None)))
}

/// The refs of the clone that hold something other than what landed from `base` to `tip`, sorted: those at
/// another object, every replacement of an object, and `branch` when it is not at `tip` with `HEAD` on it.
pub fn other_refs(
    clone: &Path,
    branch: &str,
    base: &str,
    tip: &str,
    runner: Option<&Runner>,
) -> Res<Vec<String>> {
    let args = ["for-each-ref", "--format=%(objectname) %(HEAD)%(refname)"];
    let out = quiet(clone, &args, runner)?;
    let out = String::from_utf8_lossy(&out);
    let own = format!("refs/heads/{branch}");
    let mut has_own = false;
    let mut others = Vec::new();
    for line in out.split('\n').filter(|line| !line.is_empty()) {
        // Before the name is `*` for the branch of `HEAD`, a space for another ref.
        let (at, name) = line.split_once(' ').unwrap_or(("", line));
        let (is_head, name) = match name.strip_prefix('*') {
            Some(name) => (true, name),
            None => (false, name.strip_prefix(' ').unwrap_or(name)),
        };
        if name == own {
            has_own = is_head && at == tip;
        } else if (at != base && at != tip) || name.starts_with("refs/replace/") {
            others.push(name.to_owned());
        }
    }
    if !has_own {
        others.push(own);
    }
    others.sort();
    Ok(others)
}

/// The tracked paths that the index marks as `assume-unchanged` or `skip-worktree`, so that a change of
/// theirs is not shown.
pub fn unwatched_paths(clone: &Path, runner: Option<&Runner>) -> Res<Vec<OsString>> {
    let args = [
        QUIET_READ_OPTIONS,
        NO_COMMIT_GRAPH,
        &["ls-files", "-v", "-z"],
    ];
    let out = output(clone, &args.concat(), runner)?;
    let is_unwatched = |entry: &&[u8]| matches!(entry.first(), Some(tag) if *tag == b'S' || tag.is_ascii_lowercase());
    let unwatched = records(&out).filter(is_unwatched);
    let paths = unwatched.map(|entry| entry.get(2..).unwrap_or_default());
    Ok(paths.map(|path| named(path).into()).collect())
}

/// The tracked paths whose content is not that of `HEAD`. The index of the clone has no say: its entries
/// hold the times and sizes of the files, by which `git status` takes a file for unchanged, and the worker
/// can write them. A file that differs from its blob only in line ends is not changed: a fresh index shows
/// it so after a clean checkout too.
///
/// `basis` is that of the clone, and an index is made at `folder` for the time of the look.
pub fn changed_paths(
    clone: &Path,
    basis: &Basis,
    folder: &Path,
    runner: &Runner,
) -> Res<Vec<OsString>> {
    let Some(head) = basis.head() else {
        return Ok(Vec::new());
    };
    let view = View::with_own_index(folder, clone, basis)?;
    let on_view = |argv: &[OsString]| view.run(runner, argv);
    let on_view: Option<&Runner> = Some(&on_view);
    quiet(clone, &["read-tree", head], on_view)?;
    let args = [
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=no",
        "--no-renames",
    ];
    let out = quiet(clone, &args, on_view)?;
    let mut changed = Vec::new();
    for entry in records(&out) {
        let path = named(entry.get(3..).unwrap_or_default());
        if !entry.starts_with(b" M") || !has_same_lines(clone, head, path, on_view)? {
            changed.push(path.into());
        }
    }
    Ok(changed)
}

fn has_same_lines(clone: &Path, head: &str, path: &Path, on_view: Option<&Runner>) -> Res<bool> {
    let file = clone.join(path);
    if !file.symlink_metadata().is_ok_and(|info| info.is_file()) {
        return Ok(false);
    }
    let mut object = OsString::from(format!("{head}:"));
    object.push(path);
    let args = [OsStr::new("cat-file"), OsStr::new("blob"), &object];
    let (_, blob) = read(clone, &args, on_view, 0)?;
    Ok(line_ends_as_one(&at(&file, fs::read(&file))?) == line_ends_as_one(&blob))
}

/// The text with each `\r\n` as `\n`.
fn line_ends_as_one(text: &[u8]) -> Vec<u8> {
    let mut one = Vec::with_capacity(text.len());
    for (index, byte) in text.iter().enumerate() {
        if *byte != b'\r' || text.get(index + 1) != Some(&b'\n') {
            one.push(*byte);
        }
    }
    one
}

/// The ignored paths of the clone that the rules of the commit `base` do not ignore. A folder that is
/// ignored as a whole is one path, with a slash at its end. `on_view` runs Git on the [`View`] of the clone.
///
/// The rules of `base` are laid out at `folder`, for the time of the look, with an empty file or folder for
/// each of the paths, and Git is asked there with `ask`. So a rule that was added, changed, moved or removed counts as
/// Git takes it.
pub fn newly_ignored_paths(
    clone: &Path,
    base: &str,
    folder: &Path,
    on_view: &Runner,
    ask: &Asker,
) -> Res<Vec<OsString>> {
    let args = [
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignored=matching",
        "--no-renames",
    ];
    let args = [&NO_FILE_OF_THE_SETTINGS[..], &args].concat();
    let out = quiet(clone, &args, Some(on_view))?;
    let ignored: Vec<&[u8]> = records(&out)
        .filter_map(|entry| entry.strip_prefix(b"!! "))
        .collect();
    if ignored.is_empty() {
        return Ok(Vec::new());
    }
    let rules = Rules::lay_out(folder, clone, base, on_view)?;
    for path in &ignored {
        rules.stand_in(path)?;
    }
    let empty = View::with_own_index(&rules.0.join("git"), &rules.tree(), &Basis::default())?;
    let asked: Vec<Vec<u8>> = ignored.iter().map(|path| [b"./", *path].concat()).collect();
    let mut input = asked.join(&0);
    input.push(0);
    let command = [
        "check-ignore",
        "--no-index",
        "--verbose",
        "--non-matching",
        "-z",
        "--stdin",
    ];
    let command = NO_FILE_OF_THE_SETTINGS.iter().chain(&command);
    let command: Vec<&OsStr> = command.map(OsStr::new).collect();
    let given = |argv: &[OsString]| ask(argv, &input);
    let in_rules = |argv: &[OsString]| empty.run(&given, argv);
    // 1: no rule for any of them.
    let (_, out) = read(&rules.tree(), &command, Some(&in_rules), 1)?;
    // For each path the file of the rule, its line, the rule and the path; without a rule the first three
    // are empty.
    let mut fields: Vec<&[u8]> = out.split(|byte| *byte == 0).collect();
    fields.pop();
    let is_answered = |(fields, path): (&[&[u8]], &Vec<u8>)| fields.last() == Some(&&path[..]);
    if fields.len() != 4 * asked.len() || !fields.chunks(4).zip(&asked).all(is_answered) {
        let message = "git check-ignore did not answer for each path";
        return Err(failure(message, &[], None, &[]));
    }
    let answers = ignored.iter().zip(fields.chunks(4));
    let new = answers.filter(|(_, fields)| fields[0].is_empty() || fields[2].starts_with(b"!"));
    Ok(new.map(|(path, _)| OsString::from(named(path))).collect())
}

/// A folder with the files of rules of a commit, removed at the end.
struct Rules(PathBuf);

impl Drop for Rules {
    fn drop(&mut self) {
        let _ = super::view::remove(&self.0);
    }
}

impl Rules {
    fn tree(&self) -> PathBuf {
        self.0.join("tree")
    }

    fn lay_out(folder: &Path, clone: &Path, base: &str, on_view: &Runner) -> Res<Self> {
        at(folder, super::view::remove(folder))?;
        let rules = Rules(folder.to_owned());
        // The view of this folder has links to an empty one.
        let objects = rules.tree().join(".git/objects");
        at(&objects, fs::create_dir_all(&objects))?;
        let args = ["ls-tree", "-r", "-z", "--full-tree", base];
        let listing = output(clone, &args, Some(on_view))?;
        for entry in records(&listing) {
            let Some(tab) = entry.iter().position(|byte| *byte == b'\t') else {
                continue;
            };
            let (head, path) = (&entry[..tab], &entry[tab + 1..]);
            let is_rules = named(path).file_name() == Some(OsStr::new(IGNORE_FILE));
            if !is_rules || !head.starts_with(b"100") {
                continue;
            }
            let object = head.rsplit(|byte| *byte == b' ').next();
            let object = String::from_utf8_lossy(object.unwrap_or_default());
            let blob = output(clone, &["cat-file", "blob", &object], Some(on_view))?;
            let file = rules.place(path)?;
            at(&file, fs::write(&file, blob))?;
        }
        Ok(rules)
    }

    /// Where `path` lies here, with the folders above it.
    fn place(&self, path: &[u8]) -> Res<PathBuf> {
        let path = named(path);
        let place = self.tree().join(path);
        let mut parts = path.components();
        if !parts.all(|part| matches!(part, Component::Normal(_))) {
            let error = io::Error::from(io::ErrorKind::InvalidInput);
            return at(&place, Err(error));
        }
        let above = place.parent().unwrap_or(&self.0);
        at(above, fs::create_dir_all(above))?;
        Ok(place)
    }

    fn stand_in(&self, path: &[u8]) -> Res<()> {
        let place = self.place(path)?;
        if path.ends_with(b"/") {
            at(&place, fs::create_dir_all(&place))
        } else if place.exists() {
            Ok(())
        } else {
            at(&place, fs::write(&place, ""))
        }
    }
}

/// The outermost folder of the clone at or above the path that a tool marked as its own, with a
/// `CACHEDIR.TAG` or a `pyvenv.cfg`; never the clone itself, and nothing behind a link.
fn tool_folder(clone: &Path, path: &Path) -> Option<PathBuf> {
    let is_file = |path: &Path| fs::symlink_metadata(path).is_ok_and(|info| info.is_file());
    let mut folder = PathBuf::new();
    for part in path.components() {
        folder.push(part);
        let place = clone.join(&folder);
        if !fs::symlink_metadata(&place).is_ok_and(|info| info.is_dir()) {
            return None;
        }
        let tag = place.join("CACHEDIR.TAG");
        if is_file(&place.join("pyvenv.cfg")) || is_file(&tag) && starts_with_the_tag(&tag) {
            return Some(folder);
        }
    }
    None
}

fn starts_with_the_tag(file: &Path) -> bool {
    use std::io::Read;
    let mut start = Vec::new();
    let opened = fs::File::open(file);
    let read = opened.map(|file| {
        file.take(CACHE_TAG.len() as u64)
            .read_to_end(&mut start)
            .is_ok()
    });
    read.unwrap_or(false) && start == CACHE_TAG
}

/// How many of the paths no tool marked as its own, and the folders of the tools, sorted.
pub fn without_tools(clone: &Path, paths: &[OsString]) -> (usize, Vec<String>) {
    let folders = paths.iter().map(|path| tool_folder(clone, Path::new(path)));
    let folders: Vec<Option<PathBuf>> = folders.collect();
    let others = folders.iter().filter(|folder| folder.is_none()).count();
    let tools: BTreeSet<OsString> = folders.into_iter().flatten().map(Into::into).collect();
    let shown = |tool: &OsString| tool.to_string_lossy().into_owned();
    (others, tools.iter().map(shown).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_ends_are_one() {
        assert_eq!(line_ends_as_one(b"a\r\nb\r\r\nc\r"), b"a\nb\r\nc\r");
    }
}
