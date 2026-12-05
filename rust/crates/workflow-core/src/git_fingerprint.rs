//! The functions of `workflow_fingerprint.py` whose own code runs git (port
//! step 4b, `state_layers.json` key `direct_git_workflow_fingerprint`).
//! Same conventions as [`crate::git_state`].

use std::path::Path;

use serde_json::{Map, Value};

use crate::git::{
    pinned_git_diff as seam_pinned_git_diff, run_unchecked, run_with_input, subprocess_run,
    Captured, CwdRepr, GitEnv, GitRunner, SubprocessCall,
};
use crate::pyfmt::py_path_join;
use crate::pyfmt::{py_repr_str, py_strip};
use crate::wferr::{os_error_for_path, Error};

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

/// `subprocess.run(argv, cwd=repo_root, [check=True,] capture_output=True, text=True, [env=literal_pathspec_env()])`.
fn text_call(
    git: &dyn GitRunner,
    repo_root: &Path,
    parts: &[&str],
    env: GitEnv,
    check: bool,
) -> Result<(i32, String), Error> {
    let done = subprocess_run(
        git,
        &SubprocessCall {
            argv: argv(parts),
            cwd: Some((repo_root.to_path_buf(), CwdRepr::Path)),
            env,
            input: None,
            text: true,
            check,
            timeout: None,
        },
    )?;
    match done.stdout {
        Captured::Text(s) => Ok((done.returncode, s)),
        Captured::Bytes(_) => unreachable!("text mode"),
    }
}

/// `resolve_base(repo_root, base)` (workflow_fingerprint.py:741): the full
/// 40-character commit id of any spelling of a base.
pub fn resolve_base(git: &dyn GitRunner, repo_root: &Path, base: &str) -> Result<String, Error> {
    resolve_base_shown(git, repo_root, base, &py_repr_str(base))
}

/// `resolve_base(repo_root, base)` for a base that is any decoded JSON value (the declared
/// `base_commit` of a work item): the argument is `f"{base}^{{commit}}"` and the messages show
/// `repr(base)`.
pub fn resolve_base_value(
    git: &dyn GitRunner,
    repo_root: &Path,
    base: &serde_json::Value,
) -> Result<String, Error> {
    resolve_base_shown(
        git,
        repo_root,
        &crate::pyfmt::py_str_value(base),
        &crate::pyfmt::py_repr_value(base),
    )
}

fn resolve_base_shown(
    git: &dyn GitRunner,
    repo_root: &Path,
    base: &str,
    shown: &str,
) -> Result<String, Error> {
    let out = match text_call(
        git,
        repo_root,
        &[
            "git",
            "rev-parse",
            "--verify",
            &format!("{base}^{{commit}}"),
        ],
        GitEnv::Inherit,
        true,
    ) {
        Ok((_, out)) => out,
        Err(e) if e.is_called_process() => {
            return Err(Error::workflow(
                "AmbiguousBaseError",
                format!("base {shown} does not resolve to exactly one commit"),
            ))
        }
        Err(e) => return Err(e),
    };
    let resolved = py_strip(&out);
    if resolved.chars().count() != 40 {
        return Err(Error::workflow(
            "AmbiguousBaseError",
            format!(
                "base {shown} resolved to unexpected value: {}",
                py_repr_str(resolved)
            ),
        ));
    }
    Ok(resolved.to_owned())
}

/// `_hash_object(repo_root, rel_path)` (workflow_fingerprint.py:762): `git hash-object -- <path>`
/// run in `repo_root` (check=True, text mode), stripped. Not the stdin variant of `workflow_state`.
pub fn hash_object(git: &dyn GitRunner, repo_root: &Path, rel_path: &str) -> Result<String, Error> {
    let (_, out) = text_call(
        git,
        repo_root,
        &["git", "hash-object", "--", rel_path],
        GitEnv::Inherit,
        true,
    )?;
    Ok(py_strip(&out).to_owned())
}

/// `_hash_blob_bytes(repo_root, data)` (workflow_fingerprint.py:766): `git hash-object --stdin -t
/// blob` run in `repo_root` with `data` on stdin (bytes mode, stdout strictly decoded), stripped.
pub fn hash_blob_bytes(
    git: &dyn GitRunner,
    repo_root: &Path,
    data: &[u8],
) -> Result<String, Error> {
    let out = run_with_input(
        git,
        &["git", "hash-object", "--stdin", "-t", "blob"],
        repo_root,
        data,
    )?;
    Ok(py_strip(&out).to_owned())
}

/// `_core_file_mode_enabled(repo_root)` (workflow_fingerprint.py:792): `git
/// config --type=bool core.fileMode`; a failing config read means git's default, `true`.
pub fn core_file_mode_enabled(git: &dyn GitRunner, repo_root: &Path) -> Result<bool, Error> {
    let (rc, out) = text_call(
        git,
        repo_root,
        &["git", "config", "--type=bool", "core.fileMode"],
        GitEnv::Inherit,
        false,
    )?;
    if rc != 0 {
        return Ok(true);
    }
    Ok(py_strip(&out) == "true")
}

/// `_read_bytes_at_source(repo_root, rel_path, at_commit)` (workflow_fingerprint.py:822):
/// the file's bytes from the worktree (`at_commit` `None`) or `git show <commit>:<path>`.
pub fn read_bytes_at_source(
    git: &dyn GitRunner,
    repo_root: &Path,
    rel_path: &str,
    at_commit: Option<&str>,
) -> Result<Vec<u8>, Error> {
    let Some(commit) = at_commit else {
        let full = py_path_join(&repo_root.to_string_lossy(), rel_path);
        return std::fs::read(&full).map_err(|e| os_error_for_path(&e, &full));
    };
    let out = run_unchecked(
        git,
        &["show", &format!("{commit}:{rel_path}")],
        repo_root,
        GitEnv::Inherit,
    )?;
    if out.status != 0 {
        return Err(Error::builtin(
            "FileNotFoundError",
            format!(
                "{} not found at {}",
                py_repr_str(rel_path),
                py_repr_str(commit)
            ),
        ));
    }
    Ok(out.stdout)
}

/// `_path_exists_at_source(repo_root, rel_path, at_commit)` (workflow_fingerprint.py:840):
/// a regular, non-symlink file in the worktree, or `git cat-file -e <commit>:<path>`.
pub fn path_exists_at_source(
    git: &dyn GitRunner,
    repo_root: &Path,
    rel_path: &str,
    at_commit: Option<&str>,
) -> Result<bool, Error> {
    let Some(commit) = at_commit else {
        let full = py_path_join(&repo_root.to_string_lossy(), rel_path);
        let is_file = std::fs::metadata(&full).is_ok_and(|m| m.is_file());
        let is_link = std::fs::symlink_metadata(&full).is_ok_and(|m| m.file_type().is_symlink());
        return Ok(is_file && !is_link);
    };
    let out = run_unchecked(
        git,
        &["cat-file", "-e", &format!("{commit}:{rel_path}")],
        repo_root,
        GitEnv::Inherit,
    )?;
    Ok(out.status == 0)
}

fn invalid_path(msg: String) -> Error {
    Error::workflow("InvalidPlanStageMetadataPathError", msg)
}

/// `_validate_repo_relative_path_grammar(field_name, value)` (workflow_fingerprint.py:924):
/// repo-relative, POSIX separators, no empty, `.` or `..` component.
pub fn validate_repo_relative_path_grammar(field_name: &str, value: &str) -> Result<(), Error> {
    let shown = py_repr_str(value);
    if value.starts_with('/') {
        return Err(invalid_path(format!(
            "{field_name} {shown} is not repo-relative"
        )));
    }
    if value.contains('\\') {
        return Err(invalid_path(format!(
            "{field_name} {shown} must use POSIX separators"
        )));
    }
    if value
        .split('/')
        .any(|p| p == "." || p == ".." || p.is_empty())
    {
        return Err(invalid_path(format!(
            "{field_name} {shown} must contain no '.'/'..' path component"
        )));
    }
    Ok(())
}

/// `_validate_repo_relative_file(repo_root, field_name, value)` (workflow_fingerprint.py:938):
/// the one port, [`crate::fingerprint_io::validate_repo_relative_file`] (`Path.resolve()` is
/// `os.path.realpath`, so a link loop or a dangling link resolves as Python resolves it).
fn validate_repo_relative_file(
    repo_root: &Path,
    field_name: &str,
    value: &str,
) -> Result<(), Error> {
    crate::fingerprint_io::validate_repo_relative_file(repo_root, field_name, value)?;
    Ok(())
}

/// `_validate_plan_stage_metadata_path(repo_root, field_name, value, at_commit)`
/// (workflow_fingerprint.py:973).
pub fn validate_plan_stage_metadata_path(
    git: &dyn GitRunner,
    repo_root: &Path,
    field_name: &str,
    value: &str,
    at_commit: Option<&str>,
) -> Result<(), Error> {
    let Some(commit) = at_commit else {
        validate_repo_relative_file(repo_root, field_name, value)?;
        let tracked = run_unchecked(
            git,
            &[
                "--literal-pathspecs",
                "ls-files",
                "--error-unmatch",
                "--",
                value,
            ],
            repo_root,
            GitEnv::LiteralPathspec,
        )?;
        if tracked.status != 0 {
            return Err(invalid_path(format!(
                "{field_name} {} is not a tracked path",
                py_repr_str(value)
            )));
        }
        return Ok(());
    };
    validate_repo_relative_path_grammar(field_name, value)?;
    let (_, stdout) = text_call(
        git,
        repo_root,
        &["git", "--literal-pathspecs", "ls-tree", commit, "--", value],
        GitEnv::LiteralPathspec,
        true,
    )?;
    let out = py_strip(&stdout);
    if out.is_empty() {
        return Err(invalid_path(format!(
            "{field_name} {} does not exist as a tracked regular file at {commit}",
            py_repr_str(value)
        )));
    }
    let meta = out.split('\t').next().unwrap_or("");
    let (mode, obj_type) = split_meta(meta)?;
    if obj_type != "blob" || mode == "120000" {
        return Err(invalid_path(format!(
            "{field_name} {} is not a regular file at {commit}",
            py_repr_str(value)
        )));
    }
    Ok(())
}

/// `mode, obj_type, blob = meta.split(" ")`: the first two fields, or the `ValueError`.
fn split_meta(meta: &str) -> Result<(&str, &str), Error> {
    let parts: Vec<&str> = meta.split(' ').collect();
    match parts.len().cmp(&3) {
        std::cmp::Ordering::Less => Err(Error::builtin(
            "ValueError",
            format!(
                "not enough values to unpack (expected 3, got {})",
                parts.len()
            ),
        )),
        std::cmp::Ordering::Greater => Err(Error::builtin(
            "ValueError",
            format!(
                "too many values to unpack (expected 3, got {})",
                parts.len()
            ),
        )),
        std::cmp::Ordering::Equal => Ok((parts[0], parts[1])),
    }
}

/// `_snapshot_commit(repo_root, commit, rel_path)` (workflow_fingerprint.py:1620):
/// `{"exists", "mode", "blob"}` of one path at a commit, through `git ls-tree`.
pub fn snapshot_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    rel_path: &str,
) -> Result<Value, Error> {
    let (_, stdout) = text_call(
        git,
        repo_root,
        &[
            "git",
            "--literal-pathspecs",
            "ls-tree",
            commit,
            "--",
            rel_path,
        ],
        GitEnv::LiteralPathspec,
        true,
    )?;
    let out = py_strip(&stdout);
    let mut m = Map::new();
    if out.is_empty() {
        m.insert("exists".into(), Value::Bool(false));
        m.insert("mode".into(), Value::Null);
        m.insert("blob".into(), Value::Null);
        return Ok(Value::Object(m));
    }
    let meta = out.split('\t').next().unwrap_or("");
    let parts: Vec<&str> = meta.split(' ').collect();
    let (mode, obj_type) = split_meta(meta)?;
    if obj_type != "blob" {
        return Err(Error::workflow("UnsupportedPathTypeError", rel_path));
    }
    m.insert("exists".into(), Value::Bool(true));
    m.insert("mode".into(), Value::String(mode.to_owned()));
    m.insert("blob".into(), Value::String(parts[2].to_owned()));
    Ok(Value::Object(m))
}

/// `_pinned_git_diff(args, cwd, prefixes=...)` (workflow_fingerprint.py:3224).
pub fn pinned_git_diff(
    git: &dyn GitRunner,
    args: &[&str],
    cwd: &Path,
    prefixes: (&str, &str),
) -> Result<Vec<u8>, Error> {
    Ok(seam_pinned_git_diff(git, args, cwd, prefixes)?)
}
