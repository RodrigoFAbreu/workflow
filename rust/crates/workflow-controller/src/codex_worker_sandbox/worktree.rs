//! What the worktree of a job must be: a repository of its own, with no other one in it.

use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{
    path_text, py_is_dir, py_is_file, py_is_symlink, py_join, str_units,
};

use crate::review::{refuse, Result};
use crate::runtime::{raw_text, scandir};
use crate::value::Value;

/// Refuses a worktree that is no folder, or whose `.git` is not one. A `.git` that is a link or a file
/// keeps its objects elsewhere, so a commit would have to write outside the worktree.
pub fn check_worktree(path: &Path) -> Result<()> {
    let refused = |message: String, entry: &str| {
        let evidence = vec![
            ("check", Value::Str("worktree".into())),
            ("entry", Value::Str(entry.to_owned())),
        ];
        Err(refuse(message, evidence))
    };
    if !py_is_dir(path) || py_is_symlink(path) {
        let path = path_text(path);
        return refused(format!("the worktree {path} is not a directory"), &path);
    }
    let git = py_join(path, Path::new(".git"));
    let shown = path_text(&git);
    let problem = if py_is_symlink(&git) {
        format!("the worktree's .git is a symlink ({shown})")
    } else if py_is_file(&git) {
        format!(
            "the worktree's .git is a file, not a directory ({shown}): a linked worktree or submodule keeps \
             its git directory outside the tree"
        )
    } else if !py_is_dir(&git) {
        format!("the worktree has no .git directory ({shown})")
    } else {
        return Ok(());
    };
    refused(problem, ".git")
}

/// Every entry with the name `.git` below the worktree but its own, whatever it is, by its path in the
/// worktree. No link is followed.
pub fn nested_git_entries(worktree: &Path) -> Result<Vec<PathBuf>, WorkflowError> {
    let mut found = Vec::new();
    let mut folders = vec![PathBuf::new()];
    while let Some(folder) = folders.pop() {
        let mut children = scandir(&py_join(worktree, &folder))?;
        // The order decides which unreadable folder is met first.
        children.sort_by_cached_key(|(name, _)| str_units(name.as_bytes()));
        for (name, kind) in children {
            let path = folder.join(&name);
            if name == ".git" {
                if folder == Path::new("") {
                    continue;
                }
                found.push(path.clone());
            }
            if kind.is_dir() {
                folders.push(path);
            }
        }
    }
    found.sort_by_cached_key(|path| str_units(path.as_os_str().as_bytes()));
    Ok(found)
}

/// Refuses a worktree with another repository in it: its hooks and its configuration would run later,
/// outside the sandbox.
pub fn check_nested(worktree: &Path) -> Result<()> {
    let nested = nested_git_entries(worktree)?;
    let Some(first) = nested.first() else {
        return Ok(());
    };
    let first = raw_text(first);
    let message = format!("the worktree holds a nested git entry ({first})");
    let evidence = vec![
        ("check", Value::Str("nested".into())),
        ("entry", Value::Str(first)),
    ];
    Err(refuse(message, evidence))
}
