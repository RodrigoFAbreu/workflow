//! Backlog file publication, recovery and roadmap freshness (BK2).

use std::fs::{self, Metadata, Permissions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::backlog::{parse_and_validate, render_roadmap, BacklogError, BacklogInput};
use crate::errors::WorkflowError;
use crate::git::{CwdRepr, GitCommand, GitRunner, RunFailure, SystemGit, Timeout};
use crate::pure_state::backlog_decl::{declaration_error, Declaration};
use crate::pyfmt::digest::sha256_hex as sha;
use crate::pyfmt::os::{
    is_not_found, mkdir_parents_exist_ok, oserror, py_join, py_parent, read_bytes,
};
use crate::pyfmt::py_strip;
use crate::pyfmt::shutil::rmtree;
use crate::state_io::{make_temp, replace};
use crate::temp::TempRoot;

pub(crate) type Result<T> = std::result::Result<T, WorkflowError>;
pub(crate) type ReadBacklog = (Vec<u8>, Value, Value);

pub(crate) fn abs(root: &Path, rel: &str) -> PathBuf {
    py_join(root, Path::new(rel))
}

fn lstat(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if is_not_found(&error) => Ok(None),
        Err(error) => Err(oserror(&error, Some(path), None)),
    }
}

fn bytes(path: &Path) -> Result<Vec<u8>> {
    read_bytes(path).map_err(|error| error.exception(path))
}

pub(crate) fn read_backlog(root: &Path, declaration: &Declaration) -> Result<ReadBacklog> {
    let path = abs(root, &declaration.file);
    if !lstat(&path)?.is_some_and(|meta| meta.is_file()) {
        return Err(BacklogError::new(
            "backlog_missing",
            format!(
                "the declared backlog file `{}` does not exist",
                declaration.file
            ),
            "create the file (`docs/ai-workflow/BACKLOG_FILE.md` has a starter), or remove the key",
        )
        .into());
    }
    let raw = bytes(&path)?;
    let (data, lines) = parse_and_validate(BacklogInput::Bytes(&raw), root, &declaration.file)?;
    Ok((raw, data, lines))
}

fn default_mode() -> Result<u32> {
    // Read the mask without changing a process-wide setting.
    let mask = fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("Umask:"))
                .and_then(|mask| u32::from_str_radix(mask.trim(), 8).ok())
        });
    let mask = match mask {
        Some(mask) => mask,
        None => {
            let cmd = GitCommand {
                args: vec!["-c".into(), "umask".into()],
                cwd: None,
                cwd_repr: CwdRepr::Str,
                env_remove: vec![],
                env_set: vec![],
                stdin: None,
                timeout: Some(Timeout::Int(30)),
            };
            SystemGit::with_program("/bin/sh")
                .run(&cmd)
                .ok()
                .filter(|out| out.status == 0)
                .and_then(|out| {
                    u32::from_str_radix(String::from_utf8_lossy(&out.stdout).trim(), 8).ok()
                })
                .ok_or_else(|| {
                    WorkflowError::builtin("OSError", "could not read the process umask")
                })?
        }
    };
    Ok(0o666 & !mask)
}

fn mode(meta: &Metadata) -> u32 {
    meta.permissions().mode() & 0o7777
}

pub(crate) fn publish_mode(path: &Path) -> Result<u32> {
    match lstat(path)? {
        Some(meta) if meta.is_file() => Ok(mode(&meta)),
        _ => default_mode(),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) data: Vec<u8>,
    pub(crate) mode: u32,
}

pub(crate) fn write_atomic(
    temp: &dyn TempRoot,
    path: &Path,
    data: &[u8],
    mode: Option<u32>,
) -> Result<()> {
    let parent = py_parent(path);
    mkdir_parents_exist_ok(&parent)?;
    let mode = match mode {
        Some(mode) => mode,
        None => publish_mode(path)?,
    };
    let (tmp, mut file) = make_temp(temp, &parent, ".backlog-", "")?;
    let written = (|| {
        file.set_permissions(Permissions::from_mode(mode))
            .map_err(|e| oserror(&e, None, None))?;
        file.write_all(data).map_err(|e| oserror(&e, None, None))
    })();
    drop(file);
    let result = written.and_then(|()| replace(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn roadmap_non_file(shown: &str) -> WorkflowError {
    declaration_error(format!(
        "`backlog.roadmap` `{shown}` exists and is not a regular file"
    ))
}

pub(crate) fn snapshot(path: &Path, shown: &str) -> Result<Option<Snapshot>> {
    let Some(meta) = lstat(path)? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err(roadmap_non_file(shown));
    }
    Ok(Some(Snapshot {
        data: bytes(path)?,
        mode: mode(&meta),
    }))
}

pub(crate) fn file_snapshot(path: &Path, raw: Vec<u8>) -> Result<Snapshot> {
    let meta = fs::metadata(path).map_err(|e| oserror(&e, Some(path), None))?;
    Ok(Snapshot {
        data: raw,
        mode: mode(&meta),
    })
}

/// `_clear(path)`: whatever is at `path` is removed; the first `OSError` ends it, unreported.
pub(crate) fn clear(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.is_dir() {
            let _ = rmtree(path);
        } else {
            let _ = fs::remove_file(path);
        }
    }
}

pub(crate) fn restore(temp: &dyn TempRoot, path: &Path, saved: Option<&Snapshot>) -> Result<()> {
    let Some(saved) = saved else {
        clear(path);
        return Ok(());
    };
    if fs::symlink_metadata(path).is_ok_and(|meta| !meta.is_file()) {
        clear(path);
    } else if fs::read(path).is_ok_and(|raw| raw == saved.data) {
        let restored = fs::metadata(path).and_then(|meta| {
            if mode(&meta) != saved.mode {
                fs::set_permissions(path, Permissions::from_mode(saved.mode))?;
            }
            Ok(())
        });
        if restored.is_ok() {
            return Ok(());
        }
    }
    write_atomic(temp, path, &saved.data, Some(saved.mode))
}

pub(crate) fn split_lines(raw: &[u8]) -> Vec<&[u8]> {
    raw.split_inclusive(|&byte| byte == b'\n').collect()
}

const MARKER: &[u8] = b"<!-- backlog-sha256: ";
const PAGE_DIGEST: &[u8] = b" page-sha256: ";
const MARKER_END: &[u8] = b" -->";

fn digest(raw: &[u8]) -> Option<&str> {
    (raw.len() == 64 && raw.iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')))
        .then(|| std::str::from_utf8(raw).expect("ASCII digest"))
}

fn marker(line: &[u8]) -> Option<(&str, Option<&str>)> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let body = line.strip_prefix(MARKER)?.strip_suffix(MARKER_END)?;
    if let Some(file) = digest(body) {
        return Some((file, None));
    }
    let (file, page) = body.split_at_checked(64)?;
    Some((
        digest(file)?,
        Some(digest(page.strip_prefix(PAGE_DIGEST)?)?),
    ))
}

pub(crate) struct Markers<'a> {
    pub(crate) generator: Vec<usize>,
    pub(crate) stamped: Vec<usize>,
    pub(crate) lines: Vec<&'a [u8]>,
}

pub(crate) fn marker_lines(raw: &[u8]) -> Markers<'_> {
    let lines = split_lines(raw);
    let mut generator = Vec::new();
    let mut stamped = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        match marker(line) {
            Some((_, None)) => generator.push(index),
            Some((_, Some(_))) => stamped.push(index),
            None => {}
        }
    }
    Markers {
        generator,
        stamped,
        lines,
    }
}

pub(crate) fn page_state(root: &Path, declaration: &Declaration) -> Result<Option<Vec<u8>>> {
    let path = abs(root, &declaration.roadmap);
    match lstat(&path)? {
        None => Ok(None),
        Some(meta) if meta.is_file() => bytes(&path).map(Some),
        Some(_) => Err(roadmap_non_file(&declaration.roadmap)),
    }
}

pub(crate) fn builtin_replaceable(
    page: Option<&[u8]>,
    declaration: &Declaration,
    replace: bool,
) -> Result<()> {
    if let Some(page) = page.filter(|_| !replace) {
        if !page
            .split(|&byte| byte == b'\n')
            .any(|line| line.starts_with(b"<!-- Generated from "))
        {
            return Err(BacklogError::new(
                "roadmap_not_generated",
                format!("`{}` exists and was not generated by the Workflow", declaration.roadmap),
                "run `python3 scripts/workflow_backlog.py generate --replace` once (the old page stays in Git history), commit it, retry",
            ).into());
        }
    }
    Ok(())
}

pub(crate) fn generator_failed(message: impl Into<String>) -> WorkflowError {
    BacklogError::new("generator_failed", message,
        "fix the generator (the file and the page are restored), run `python3 scripts/workflow_backlog.py accept <id>`, and continue the acceptance at step 4").into()
}

pub type GeneratorRunner<'a> =
    dyn Fn(&str, &GitCommand) -> std::result::Result<crate::git::GitOutput, RunFailure> + 'a;

pub(crate) const GENERATOR_TIMEOUT: u64 = 120;

pub(crate) fn run_declared_generator(
    run: &GeneratorRunner<'_>,
    temp: &dyn TempRoot,
    root: &Path,
    declaration: &Declaration,
    file: &[u8],
) -> Result<()> {
    let argv = declaration.generator.as_ref().expect("declared generator");
    let file_digest = sha(file);
    if argv.iter().any(|arg| arg.contains('\0')) || root.as_os_str().as_encoded_bytes().contains(&0)
    {
        return Err(WorkflowError::builtin("ValueError", "embedded null byte"));
    }
    let cmd = GitCommand {
        args: argv[1..].to_vec(),
        cwd: Some(root.into()),
        cwd_repr: CwdRepr::Str,
        env_remove: vec![],
        env_set: vec![("WORKFLOW_BACKLOG_SHA256".into(), file_digest.clone())],
        stdin: None,
        timeout: Some(Timeout::Int(GENERATOR_TIMEOUT)),
    };
    let done = match run(&argv[0], &cmd) {
        Ok(done) => done,
        Err(RunFailure::TimedOut) => {
            return Err(generator_failed(format!(
                "the declared generator timed out after {GENERATOR_TIMEOUT} s"
            )))
        }
        Err(RunFailure::Value(text)) => return Err(WorkflowError::builtin("ValueError", text)),
        Err(RunFailure::Spawn(error)) => {
            return Err(generator_failed(format!(
                "the declared generator could not run: {error}"
            )));
        }
    };
    if done.status != 0 {
        let output = [done.stdout, done.stderr].concat();
        let text = String::from_utf8_lossy(&output);
        let shown = py_strip(&text);
        let suffix = if shown.is_empty() {
            String::new()
        } else {
            format!(":\n{shown}")
        };
        return Err(generator_failed(format!(
            "the declared generator exited {}{suffix}",
            done.status
        )));
    }
    let file_path = abs(root, &declaration.file);
    let unchanged = fs::symlink_metadata(&file_path).is_ok_and(|meta| meta.is_file())
        && fs::read(&file_path).is_ok_and(|raw| raw == file);
    if !unchanged {
        return Err(generator_failed(
            "the declared generator changed the backlog file",
        ));
    }
    let page = &declaration.roadmap;
    let path = abs(root, page);
    let Some(meta) = lstat(&path)? else {
        return Err(generator_failed(format!(
            "the declared generator wrote no page at `{page}`"
        )));
    };
    if !meta.is_file() {
        return Err(generator_failed(format!(
            "`{page}` is not a regular file after the generator ran"
        )));
    }
    let raw = bytes(&path)?;
    let markers = marker_lines(&raw);
    if !markers.stamped.is_empty() {
        return Err(generator_failed("the page still carries a stamped `backlog-sha256` line: the generator must write its own line, not copy the previous one forward"));
    }
    let [index] = markers.generator.as_slice() else {
        return Err(generator_failed(format!("the page must contain exactly one line `<!-- backlog-sha256: <digest> -->` (found {}; a carriage-return line does not count)", markers.generator.len())));
    };
    let line = markers.lines[*index];
    if marker(line).expect("marker").0 != file_digest {
        return Err(generator_failed("the page's `backlog-sha256` line is not the digest of the current backlog file (`WORKFLOW_BACKLOG_SHA256`)"));
    }
    let (before, after) = without_marker(&markers.lines, *index);
    let page_digest = sha(&[before.as_slice(), after.as_slice()].concat());
    let terminator = if line.ends_with(b"\n") { "\n" } else { "" };
    let stamp =
        format!("<!-- backlog-sha256: {file_digest} page-sha256: {page_digest} -->{terminator}");
    write_atomic(
        temp,
        &path,
        &[&before, stamp.as_bytes(), &after].concat(),
        None,
    )
}

fn without_marker(lines: &[&[u8]], index: usize) -> (Vec<u8>, Vec<u8>) {
    (lines[..index].concat(), lines[index + 1..].concat())
}

pub(crate) fn stale(message: impl Into<String>) -> WorkflowError {
    BacklogError::new(
        "roadmap_stale",
        message,
        "run `python3 scripts/workflow_backlog.py generate` and commit the page",
    )
    .into()
}

pub(crate) fn check_page(
    root: &Path,
    declaration: &Declaration,
    data: &Value,
    file: &[u8],
) -> Result<()> {
    let page = &declaration.roadmap;
    let path = abs(root, page);
    let Some(meta) = lstat(&path)? else {
        return Err(stale(format!("`{page}` does not exist")));
    };
    if !meta.is_file() {
        return Err(stale(format!("`{page}` is not a regular file")));
    }
    let raw = bytes(&path)?;
    if declaration.generator.is_none() {
        let expected = render_roadmap(data, &declaration.file, page)?;
        if raw != expected.as_bytes() {
            let have = raw.split(|&b| b == b'\n');
            let want = expected.as_bytes().split(|&b| b == b'\n');
            let first = have.zip(want).take_while(|(a, b)| a == b).count() + 1;
            return Err(stale(format!(
                "`{page}` differs from the generated page at line {first}"
            )));
        }
        return Ok(());
    }
    let markers = marker_lines(&raw);
    if markers.stamped.is_empty() {
        let suffix = if markers.generator.is_empty() {
            ""
        } else {
            " (the marker is not stamped)"
        };
        return Err(stale(format!(
            "`{page}` has no stamped `backlog-sha256` line{suffix}"
        )));
    }
    if markers.stamped.len() > 1 || !markers.generator.is_empty() {
        return Err(stale(format!(
            "`{page}` must carry exactly one stamped `backlog-sha256` line"
        )));
    }
    let index = markers.stamped[0];
    let (file_digest, page_digest) = marker(markers.lines[index]).expect("stamped marker");
    if file_digest != sha(file) {
        return Err(stale(format!(
            "the page was generated from a different `{}` (file digest mismatch)",
            declaration.file
        )));
    }
    let (before, after) = without_marker(&markers.lines, index);
    if page_digest.expect("page digest") != sha(&[before, after].concat()) {
        return Err(stale(format!(
            "`{page}` was edited after it was generated (page digest mismatch)"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn relative_readonly_parent_reports_absolute_attempt() {
        let root = crate::testdir::TestDir::new("bk2-relative-temp-error");
        let locked = root.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, Permissions::from_mode(0o555)).unwrap();
        let cwd = std::env::current_dir().unwrap();
        let mut relative = PathBuf::new();
        for _ in cwd.components().skip(1) {
            relative.push("..");
        }
        relative.push(locked.strip_prefix("/").unwrap());
        let temp = crate::temp::FixedRootTemp::new(root.to_path_buf());
        let error =
            write_atomic(&temp, &relative.join("ROADMAP.md"), b"x", Some(0o644)).unwrap_err();
        assert_eq!(error.class(), "PermissionError");
        assert_eq!(
            error.message(),
            format!(
                "[Errno 13] Permission denied: '{}'",
                locked.join(".backlog-00000001").display()
            )
        );
    }

    #[test]
    fn restore_keeps_inode_for_equal_bytes_and_repairs_mode() {
        let root = crate::testdir::TestDir::new("bk2-restore");
        let temp = crate::temp::FixedRootTemp::new(root.to_path_buf());
        let path = root.join("roadmap");
        write_atomic(&temp, &path, b"text", Some(0o751)).unwrap();
        let saved = snapshot(&path, "roadmap").unwrap().unwrap();
        let inode = fs::metadata(&path).unwrap().ino();
        fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
        restore(&temp, &path, Some(&saved)).unwrap();
        assert_eq!(snapshot(&path, "roadmap").unwrap(), Some(saved));
        assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
        fs::write(&path, "changed").unwrap();
        restore(
            &temp,
            &path,
            Some(&Snapshot {
                data: b"text".to_vec(),
                mode: 0o751,
            }),
        )
        .unwrap();
        assert_ne!(fs::metadata(&path).unwrap().ino(), inode);
        assert_eq!(fs::read(&path).unwrap(), b"text");
    }
}
