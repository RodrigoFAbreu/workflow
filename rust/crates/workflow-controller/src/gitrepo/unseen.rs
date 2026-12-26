//! What a clone holds that neither its commits nor its `git status` show.

use std::fs;
use std::path::Path;

use super::{clone_git, diff_name_status, nul_fields, probe, show, Mode, Res, Runner};

/// How many paths one `git check-ignore` gets.
const PATHS_PER_COMMAND: usize = 1000;
/// Only the rules of the project and of `.git/info/exclude`.
const NO_FILE_OF_THE_SETTINGS: [&str; 2] = ["-c", "core.excludesFile=/dev/null"];
const IGNORE_FILE: &str = ".gitignore";
/// The start of a `CACHEDIR.TAG`, with which a tool marks a folder that it can make again.
const CACHE_TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// The refs of the clone that hold something other than what landed from `base` to `tip`, sorted: those at
/// another object, every replacement of an object, and `branch` when it is not at `tip` with `HEAD` on it.
pub fn other_refs(
    clone: &Path,
    branch: &str,
    base: &str,
    tip: &str,
    runner: Option<&Runner>,
) -> Res<Vec<String>> {
    let args = ["for-each-ref", "--format=%(objectname) %(refname)%(HEAD)"];
    let out = clone_git(clone, &args, runner)?;
    let own = format!("refs/heads/{branch}");
    let mut has_own = false;
    let mut others = Vec::new();
    for line in out.split('\n').filter(|line| !line.is_empty()) {
        let (at, name) = line.split_once(' ').unwrap_or(("", line));
        // `*` for the branch of `HEAD`, a space for another ref.
        let (name, is_head) = match name.strip_suffix('*') {
            Some(name) => (name, true),
            None => (name.trim_end_matches(' '), false),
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
pub fn unwatched_paths(repo_root: &Path, runner: Option<&Runner>) -> Res<Vec<String>> {
    let out = clone_git(repo_root, &["ls-files", "-v", "-z"], runner)?;
    let is_unwatched = |tag: char| tag == 'S' || tag.is_ascii_lowercase();
    let entries = nul_fields(&out).into_iter();
    Ok(entries
        .filter(|entry| entry.starts_with(is_unwatched))
        .map(|entry| entry.get(2..).unwrap_or_default().to_owned())
        .collect())
}

/// The ignored paths of the clone that no rule of `base` ignores: a rule that came after it does. A folder
/// that is ignored as a whole is one path. `config` are `-c` options ahead of `git status`.
///
/// What a tool made for itself is left out: a folder with a `CACHEDIR.TAG` or a `pyvenv.cfg`.
pub fn newly_ignored_paths(
    clone: &Path,
    base: &str,
    tip: &str,
    config: &[String],
    runner: Option<&Runner>,
) -> Res<Vec<String>> {
    let mut args: Vec<&str> = config.iter().map(String::as_str).collect();
    args.extend(NO_FILE_OF_THE_SETTINGS);
    args.extend([
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignored=matching",
        "--no-renames",
    ]);
    let out = clone_git(clone, &args, runner)?;
    let of = |mark: &'static str| {
        out.split('\0')
            .filter_map(move |entry| entry.strip_prefix(mark))
    };
    // Ignored only by a file that the settings of the clone name.
    let mut found: Vec<String> = of("?? ").map(str::to_owned).collect();
    let ignored: Vec<&str> = of("!! ").collect();
    if ignored.is_empty() {
        return Ok(found);
    }
    let is_rules = |path: &str| path.rsplit('/').next() == Some(IGNORE_FILE);
    // The files of rules that are not as in `base`: one that a commit changed, and one that ignores itself.
    let mut changed: Vec<String> = Vec::new();
    if base != tip {
        let committed = diff_name_status(clone, base, Some(tip), runner)?;
        changed.extend(committed.into_iter().map(|(_, path)| path));
    }
    changed.extend(ignored.iter().map(|path| (*path).to_owned()));
    changed.retain(|path| is_rules(path));
    let mut rules = Vec::new();
    for path in changed {
        let before = show(clone, base, &path, runner)?.unwrap_or_default();
        let before = String::from_utf8_lossy(&before).into_owned();
        rules.push((format!("{path}:"), before));
    }
    // `SOURCE:LINE:RULE<tab>PATH`, where a source or a path with a special character is quoted.
    let is_new = |answer: &str| {
        let source = answer
            .rsplit_once('\t')
            .map_or(answer, |(source, _)| source);
        let file = source.split(':').next().unwrap_or_default();
        // Not a file of the project, as `.git/info/exclude`.
        let is_elsewhere = file.starts_with(".git/") || !is_rules(file);
        source.starts_with('"')
            || is_elsewhere
            || rules.iter().any(|(path, before)| {
                let rule = source.strip_prefix(path.as_str());
                let rule = rule.and_then(|rule| rule.split_once(':'));
                rule.is_some_and(|(_, rule)| {
                    !before
                        .lines()
                        .any(|line| line.trim_end() == rule.trim_end())
                })
            })
    };
    for paths in ignored.chunks(PATHS_PER_COMMAND) {
        let head = ["-c", "core.quotePath=false", "check-ignore", "-v", "--"];
        let args = [NO_FILE_OF_THE_SETTINGS.as_slice(), &head, paths].concat();
        let out = probe(clone, &args, runner, Mode::Quiet)?.unwrap_or_default();
        let sources: Vec<&str> = out.lines().collect();
        // One line for each path, in their order. Where Git leaves one out, no rule is known.
        let is_whole = sources.len() == paths.len();
        for (index, path) in paths.iter().enumerate() {
            let source = sources.get(index).filter(|_| is_whole);
            if source.is_none_or(|source| is_new(source)) && !is_made_by_a_tool(clone, path) {
                found.push((*path).to_owned());
            }
        }
    }
    Ok(found)
}

/// Whether the path is, or lies in, a folder of the clone that a tool marked as its own.
fn is_made_by_a_tool(clone: &Path, path: &str) -> bool {
    let is_file = |path: &Path| fs::symlink_metadata(path).is_ok_and(|info| info.is_file());
    let mut folders = Path::new(path).ancestors();
    folders.any(|folder| {
        // The clone itself is not a tool's.
        if folder.as_os_str().is_empty() {
            return false;
        }
        let folder = clone.join(folder);
        let tag = folder.join("CACHEDIR.TAG");
        is_file(&folder.join("pyvenv.cfg"))
            || is_file(&tag) && fs::read(&tag).is_ok_and(|data| data.starts_with(CACHE_TAG))
    })
}
