//! Backlog command operations shared by the CLI and the parity shim.

use std::path::Path;

use serde_json::{json, Value};

use crate::backlog::{
    parse_and_validate, render_roadmap, select_next, set_status_text, BacklogError, BacklogInput,
};
pub use crate::backlog_io::GeneratorRunner;
use crate::backlog_io::{
    abs, builtin_replaceable, check_page, file_snapshot, generator_failed, page_state,
    read_backlog, restore, run_declared_generator, snapshot, write_atomic, Result,
};
use crate::errors::{Attr, WorkflowError};
use crate::git::{GitCommand, GitOutput, GitRunner, RunFailure, SystemGit};
use crate::programs::HostPrograms;
use crate::pure_state::backlog_decl::{check_declaration_conflict, load_declaration, Declaration};
use crate::pyfmt::os::py_is_file;
use crate::temp::TempRoot;

pub struct BacklogSeams<'a> {
    pub temp: &'a dyn TempRoot,
    pub run_generator: &'a GeneratorRunner<'a>,
}

fn attr<'a>(error: &'a WorkflowError, name: &str) -> &'a str {
    match error.attr(name) {
        Some(Attr::Str(text)) => text,
        _ => "",
    }
}

pub(crate) fn code(error: &WorkflowError) -> &str {
    attr(error, "code")
}

pub(crate) fn next_step(error: &WorkflowError) -> &str {
    attr(error, "next_step")
}

fn refusal(error: &WorkflowError) -> bool {
    error.class() == "BacklogError"
}

fn diagnostic(error: &WorkflowError) -> Value {
    json!({"code": code(error), "message": error.message(), "next_step": next_step(error)})
}

pub(crate) fn generate_page(
    seams: &BacklogSeams<'_>,
    root: &Path,
    declaration: &Declaration,
    data: &Value,
    file: &[u8],
    replace: bool,
) -> Result<&'static str> {
    let page = page_state(root, declaration)?;
    if declaration.generator.is_some() {
        run_declared_generator(seams.run_generator, seams.temp, root, declaration, file)?;
        return Ok("declared");
    }
    builtin_replaceable(page.as_deref(), declaration, replace)?;
    let text = render_roadmap(data, &declaration.file, &declaration.roadmap)?;
    write_atomic(
        seams.temp,
        &abs(root, &declaration.roadmap),
        text.as_bytes(),
        None,
    )?;
    Ok("built-in")
}

/// The [`BacklogSeams::run_generator`] of the commands: a program of the host for the repository that
/// the generator runs in.
pub fn run_host_generator(
    program: &str,
    cmd: &GitCommand,
) -> std::result::Result<GitOutput, RunFailure> {
    let root = cmd.cwd.as_deref().unwrap_or(Path::new("."));
    SystemGit::host_program(program, root).run(cmd)
}

pub(crate) fn item<'a>(data: &'a Value, item_id: &str) -> Result<&'a Value> {
    data["items"].as_array().into_iter().flatten().find(|item| item["id"] == item_id)
        .ok_or_else(|| BacklogError::new(
            "item_unknown", format!("`{item_id}` is not an item of the backlog file"),
            "add an item with that id and status `in-progress` (an item in flight from before 2.17.0 also needs the backlog paths classified: `docs/ai-workflow/BACKLOG_FILE.md`, \"Items in flight at adoption\")",
        ).into())
}

pub(crate) fn acceptable<'a>(data: &'a Value, item_id: &str) -> Result<&'a Value> {
    let item = item(data, item_id)?;
    if item["status"] == "idea" {
        return Err(BacklogError::new(
            "status_not_acceptable",
            format!("`{item_id}` is an `idea` and cannot be accepted"),
            "set the item to `next`, then accept",
        )
        .into());
    }
    Ok(item)
}

pub(crate) fn generator_resolvable(root: &Path, declaration: &Declaration) -> Result<()> {
    let argv0 = &declaration.generator.as_ref().expect("declared generator")[0];
    let ok = if argv0.contains('/') {
        let candidate = abs(root, argv0);
        py_is_file(&candidate) && crate::sys_access::executable(&candidate)?
    } else {
        HostPrograms::of(root)
            .map_err(WorkflowError::from)?
            .which(argv0, std::env::var_os("PATH").as_deref())?
            .is_some()
    };
    if !ok {
        return Err(generator_failed(format!(
            "the declared generator `{argv0}` cannot be found or executed"
        )));
    }
    Ok(())
}

pub fn cmd_status(root: &Path) -> Result<Value> {
    let declaration = match load_declaration(root) {
        Ok(None) => return Ok(json!({"declared": false})),
        Ok(Some(declaration)) => declaration,
        Err(error) if refusal(&error) => {
            return Ok(json!({
                "declared": true, "valid": false, "error": diagnostic(&error),
            }))
        }
        Err(error) => return Err(error),
    };
    let mut out = json!({
        "declared": true, "file": declaration.file, "roadmap": declaration.roadmap,
        "generator": declaration.generator,
    });
    let (raw, data, _) = match read_backlog(root, &declaration) {
        Ok(read) => read,
        Err(error) if refusal(&error) => {
            out["valid"] = json!(false);
            out["error"] = diagnostic(&error);
            return Ok(out);
        }
        Err(error) => return Err(error),
    };
    let items = data["items"].as_array().expect("validated items");
    let mut counts = json!({"idea": 0, "next": 0, "in-progress": 0, "done": 0});
    for item in items {
        let count = &mut counts[item["status"].as_str().expect("validated status")];
        *count = json!(count.as_u64().unwrap_or_default() + 1);
    }
    out["valid"] = json!(true);
    out["items"] = json!(items.len());
    out["counts"] = counts;
    match check_page(root, &declaration, &data, &raw) {
        Ok(()) => out["roadmap_fresh"] = json!(true),
        Err(error) if refusal(&error) => {
            out["roadmap_fresh"] = json!(false);
            out["roadmap_problem"] = json!(error.message());
        }
        Err(error) => return Err(error),
    }
    Ok(out)
}

pub fn cmd_next(root: &Path) -> Result<Value> {
    let Some(declaration) = load_declaration(root)? else {
        return Ok(json!({"declared": false}));
    };
    let (_, data, _) = read_backlog(root, &declaration)?;
    let mut out = select_next(&data)?;
    out["declared"] = json!(true);
    out["file"] = json!(declaration.file);
    Ok(out)
}

pub fn cmd_preflight_accept(root: &Path, item_id: &str) -> Result<Value> {
    let Some(declaration) = load_declaration(root)? else {
        return Ok(json!({"declared": false}));
    };
    check_declaration_conflict(root, &declaration, item_id)?;
    let (raw, data, lines) = read_backlog(root, &declaration)?;
    let item = acceptable(&data, item_id)?;
    set_status_text(backlog_text(&raw), &data, &lines, item_id, "done", None)?;
    if declaration.generator.is_some() {
        generator_resolvable(root, &declaration).map_err(|mut error| {
            let next = next_step(&error).replace("<id>", item_id);
            error.set_attr("next_step", Attr::Str(next));
            error
        })?;
        page_state(root, &declaration)?;
    } else {
        builtin_replaceable(
            page_state(root, &declaration)?.as_deref(),
            &declaration,
            false,
        )?;
    }
    Ok(
        json!({"declared": true, "ok": true, "item": item_id, "status": item["status"],
        "paths": [declaration.file, declaration.roadmap]}),
    )
}

pub(crate) fn with_recovery(mut error: WorkflowError, item_id: &str) -> WorkflowError {
    if refusal(&error) {
        let next = next_step(&error);
        let mut recovered = next.to_owned();
        if !next.contains("continue the acceptance at step 4") {
            recovered.push_str(&format!(", then run `python3 scripts/workflow_backlog.py accept {item_id}` and continue the acceptance at step 4"));
        }
        error.set_attr("next_step", Attr::Str(recovered.replace("<id>", item_id)));
    }
    error
}

fn backlog_text(raw: &[u8]) -> &str {
    std::str::from_utf8(raw).expect("parsed backlog is UTF-8")
}

pub fn cmd_accept(
    seams: &BacklogSeams<'_>,
    root: &Path,
    item_id: &str,
    release: Option<&str>,
) -> Result<Value> {
    let accept = || {
        let Some(declaration) = load_declaration(root)? else {
            return Ok(json!({"declared": false}));
        };
        let file_path = abs(root, &declaration.file);
        let page_path = abs(root, &declaration.roadmap);
        check_declaration_conflict(root, &declaration, item_id)?;
        let (raw, data, lines) = read_backlog(root, &declaration)?;
        acceptable(&data, item_id)?;
        let new_bytes =
            set_status_text(backlog_text(&raw), &data, &lines, item_id, "done", release)?
                .into_bytes();
        let (new_data, _) =
            parse_and_validate(BacklogInput::Bytes(&new_bytes), root, &declaration.file)?;
        if declaration.generator.is_none() {
            builtin_replaceable(
                page_state(root, &declaration)?.as_deref(),
                &declaration,
                false,
            )?;
        }
        let file = file_snapshot(&file_path, raw)?;
        let page = snapshot(&page_path, &declaration.roadmap)?;
        let publish = || {
            if new_bytes != file.data {
                write_atomic(seams.temp, &file_path, &new_bytes, None)?;
            }
            generate_page(seams, root, &declaration, &new_data, &new_bytes, false)?;
            Ok(())
        };
        if let Err(error) = publish() {
            restore(seams.temp, &file_path, Some(&file))?;
            restore(seams.temp, &page_path, page.as_ref())?;
            return Err(error);
        }
        let mut out = json!({"declared": true, "item": item_id, "status": "done",
            "paths": [declaration.file, declaration.roadmap]});
        if let Some(release) = release {
            out["release"] = json!(release);
        }
        Ok(out)
    };
    accept().map_err(|error| with_recovery(error, item_id))
}

pub fn cmd_generate(seams: &BacklogSeams<'_>, root: &Path, replace: bool) -> Result<Value> {
    let Some(declaration) = load_declaration(root)? else {
        return Ok(json!({"declared": false}));
    };
    let (raw, data, _) = read_backlog(root, &declaration)?;
    let file_path = abs(root, &declaration.file);
    let page_path = abs(root, &declaration.roadmap);
    let file = file_snapshot(&file_path, raw)?;
    let page = snapshot(&page_path, &declaration.roadmap)?;
    match generate_page(seams, root, &declaration, &data, &file.data, replace) {
        Ok(kind) => {
            Ok(json!({"declared": true, "generated": declaration.roadmap, "generator": kind}))
        }
        Err(error) => {
            restore(seams.temp, &file_path, Some(&file))?;
            restore(seams.temp, &page_path, page.as_ref())?;
            Err(error)
        }
    }
}

pub fn cmd_check(root: &Path) -> Result<Value> {
    let Some(declaration) = load_declaration(root)? else {
        return Ok(json!({"declared": false}));
    };
    let (raw, data, _) = read_backlog(root, &declaration)?;
    check_page(root, &declaration, &data, &raw)?;
    Ok(json!({"declared": true, "fresh": true, "roadmap": declaration.roadmap}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_restore_backlog_before_page_when_both_fail() {
        for generate in [false, true] {
            use std::cell::{Cell, RefCell};
            use std::path::{Path, PathBuf};
            struct FailingTemp {
                inner: crate::temp::FixedRootTemp,
                fail: Cell<bool>,
                attempts: RefCell<Vec<PathBuf>>,
            }
            impl crate::temp::TempRoot for FailingTemp {
                fn root(&self) -> std::io::Result<PathBuf> {
                    self.inner.root()
                }
                fn make_dir(&self, prefix: &str) -> std::io::Result<PathBuf> {
                    self.inner.make_dir(prefix)
                }
                fn make_file(
                    &self,
                    dir: Option<&Path>,
                    prefix: &str,
                    suffix: &str,
                ) -> std::io::Result<(PathBuf, std::fs::File)> {
                    if self.fail.get() {
                        self.attempts.borrow_mut().push(dir.unwrap().to_path_buf());
                        return Err(std::io::Error::from_raw_os_error(24));
                    }
                    self.inner.make_file(dir, prefix, suffix)
                }
            }
            let root = crate::testdir::TestDir::new("bk2-restore-order");
            let temp = FailingTemp {
                inner: crate::temp::FixedRootTemp::new(root.to_path_buf()),
                fail: Cell::new(false),
                attempts: RefCell::new(Vec::new()),
            };
            std::fs::create_dir_all(root.join("docs/ai-workflow")).unwrap();
            std::fs::create_dir_all(root.join("pages")).unwrap();
            std::fs::write(root.join("docs/ai-workflow/WORKFLOW_CONFIG.json"), r#"{"backlog":{"file":"docs/backlog.yaml","roadmap":"pages/ROADMAP.md","generator":["./gen"]}}"#).unwrap();
            let file = root.join("docs/backlog.yaml");
            let page = root.join("pages/ROADMAP.md");
            std::fs::write(&file, b"version: 1\nitems:\n  - id: alpha\n    title: Alpha\n    order: 1\n    status: next\n").unwrap();
            std::fs::write(&page, b"old page").unwrap();
            let run = |_: &str, _: &crate::git::GitCommand| {
                std::fs::write(&file, b"changed backlog").unwrap();
                std::fs::write(&page, b"changed page").unwrap();
                temp.fail.set(true);
                Err(crate::git::RunFailure::TimedOut)
            };
            let seams = BacklogSeams {
                temp: &temp,
                run_generator: &run,
            };
            assert!(if generate {
                cmd_generate(&seams, &root, false)
            } else {
                cmd_accept(&seams, &root, "alpha", None)
            }
            .is_err());
            assert_eq!(*temp.attempts.borrow(), vec![root.join("docs")]);
            assert_eq!(std::fs::read(page).unwrap(), b"changed page");
        }
    }

    #[test]
    fn accept_restores_both_files_after_generator_timeout() {
        let root = crate::testdir::TestDir::new("bk2-timeout");
        let temp = crate::temp::FixedRootTemp::new(root.to_path_buf());
        std::fs::create_dir_all(root.join("docs/ai-workflow")).unwrap();
        std::fs::write(
            root.join("docs/ai-workflow/WORKFLOW_CONFIG.json"),
            r#"{"backlog":{"file":"docs/backlog.yaml","generator":["./gen"]}}"#,
        )
        .unwrap();
        let original = b"version: 1\nitems:\n  - id: alpha\n    title: Alpha\n    order: 1\n    status: next\n";
        let file = root.join("docs/backlog.yaml");
        let page = root.join("docs/ROADMAP.md");
        write_atomic(&temp, &file, original, Some(0o751)).unwrap();
        write_atomic(&temp, &page, b"old page", Some(0o660)).unwrap();
        let run = |program: &str, cmd: &crate::git::GitCommand| {
            assert_eq!(program, "./gen");
            assert_eq!(cmd.cwd.as_deref(), Some(root.as_ref()));
            assert_eq!(cmd.timeout, Some(crate::git::Timeout::Int(120)));
            let published = std::fs::read(&file).unwrap();
            assert!(published.ends_with(b"status: done\n"));
            assert_eq!(
                cmd.env_set,
                [(
                    "WORKFLOW_BACKLOG_SHA256".into(),
                    crate::pyfmt::digest::sha256_hex(&published)
                )]
            );
            std::fs::remove_file(&file).unwrap();
            std::fs::remove_file(&page).unwrap();
            std::fs::create_dir(&page).unwrap();
            Err(crate::git::RunFailure::TimedOut)
        };
        let seams = BacklogSeams {
            temp: &temp,
            run_generator: &run,
        };
        let error = cmd_accept(&seams, &root, "alpha", None).unwrap_err();
        assert_eq!(code(&error), "generator_failed");
        assert!(next_step(&error).contains("accept alpha"));
        assert_eq!(snapshot(&file, "file").unwrap().unwrap().data, original);
        let page = snapshot(&page, "page").unwrap().unwrap();
        assert_eq!(page.data, b"old page");
        assert_eq!(page.mode, 0o660);
    }
}
