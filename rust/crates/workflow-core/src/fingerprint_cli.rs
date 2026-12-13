//! The command line of `scripts/workflow_fingerprint.py` (slice FG3, plan row 7 of the step 7
//! Phase 0 plan): the module's `__main__` (workflow_fingerprint.py:5296-5555 of Workflow 2.29.22),
//! on [`crate::pyargparse`], dispatching to the functions slices B2, S1, FG1 and FG2 ported.
//!
//! The parse is the frozen parser's, byte for byte (`prog` given by the caller). Then, as Python
//! does, in this order and the first that applies:
//!
//! 1. `git rev-parse --show-toplevel` in the working directory is the repository root (a failure
//!    escapes as `CalledProcessError`);
//! 2. `--resolve-feedback-path ID`: one JSON line (`json.dumps(..., sort_keys=True)`), status 0;
//! 3. `--derive-plan-stage-document`: the pin and `PLAN.md`, four lines, status 0;
//! 4. `--finalize-bundle D A` with `--staging-token`: the staged finalizer (the two paths unused);
//! 5. `--finalize-bundle D A`: the in-place finalizer; both print `status: ...` and the other keys,
//!    status 0 for `ok`, else 1;
//! 6. `--write-manifest`: the plan-stage (in place or staged) or implementation-stage writer, five
//!    lines, status 0;
//! 7. otherwise the read-only inspection: the plan-stage `review_content_id` and its projection,
//!    then the bundle's recorded and recomputed identifiers, status 0.
//!
//! `raise SystemExit("error: ...")` is the message on stderr and status 1. An exception Python
//! lets escape is status 1 with what was printed before it on stdout, and the traceback's header
//! and last line on stderr (the parity cases compare a traceback by its class,
//! `py-runtime-exception`). See `docs/protocol/fg3.md`.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::fingerprint::plan_stage_staging_paths;
use crate::fingerprint_constants::MANIFEST_FILENAME;
use crate::fingerprint_finalize::{
    finalize_bundle_generation, finalize_staged_plan_bundle_generation,
    write_manifest_with_verified_identifiers_for_work_item,
    write_manifest_with_verified_identifiers_implementation_stage_for_work_item, Outcome,
};
use crate::fingerprint_git::{
    current_worktree_root_and_head, load_workflow_state_work_items, resolve_plan_stage_metadata,
};
use crate::fingerprint_io::{resolve_bundle_dir, resolve_feedback_path_contract};
use crate::fingerprint_manifest::{
    compute_bundle_id, read_manifest_generation_metadata, read_manifest_identifiers,
};
use crate::fingerprint_staging::{
    capture_plan_stage_pin, derive_plan_stage_document, PlanStageFields,
};
use crate::fingerprint_worktree::compute_review_content_id_plan_stage_for_work_item;
use crate::git::{run_text, GitEnv, GitRunner};
use crate::git_transitions_5g3::{dumps_sorted_default, CliOutcome};
use crate::ids::IdSource;
use crate::pyargparse::{Arg, ArgValue, ArgumentParser, FormatEnv, Namespace, ParseError};
use crate::pyfmt::os::{path_text, py_is_dir, py_join};
use crate::pyfmt::{py_str_value, py_strip};
use crate::temp::TempRoot;
use crate::wferr::Error;

/// The parser's `description=`.
const DESCRIPTION: &str = "Compute a work item's plan-stage review_content_id/bundle_id \
(D-Fingerprint-Generalization). Read-only by default (OPUS-R18-002): prints identifiers and \
writes nothing. Pass --write-manifest to (re)generate MANIFEST.md -- the one invocation that \
mutates the bundle directory; a reviewer inspecting a bundle should never need it.";

/// Everything the command line reaches: git, the closing check's scratch directory
/// (`tempfile.TemporaryDirectory()`), the quarantine name (`uuid.uuid4().hex`) and the temporary
/// manifest's name (`os.getpid()`).
pub struct FingerprintCliSeams<'a> {
    pub git: &'a dyn GitRunner,
    pub temp: &'a dyn TempRoot,
    pub ids: &'a dyn IdSource,
    pub pid: u32,
}

/// The frozen parser (workflow_fingerprint.py:5299-5400), `prog` given by the caller.
pub fn fingerprint_parser(prog: &str) -> ArgumentParser {
    let mut p = ArgumentParser::new(prog).description(DESCRIPTION);
    p.add_argument(Arg::optional_positional("base").help(
        "base commit/ref override (default: the resolved work item's own declared base_commit \
         -- never a literal naming any other item, OPUS-R26-003)",
    ));
    p.add_argument(
        Arg::new(["--write-manifest"])
            .store_true()
            .help("write MANIFEST.md (the only invocation that writes anything)"),
    );
    p.add_argument(Arg::new(["--work-item-id"]).help(
        "work item to resolve. For the read-only inspection path, omitted resolves to the live \
         active_work_item_id (WORKFLOW_STATE.json), never a hardcoded literal (OPUS-R25-005). \
         For --write-manifest, this argument is required and is never defaulted (OPUS-R28-010).",
    ));
    p.add_argument(Arg::new(["--rebind"]).store_true().help(
        "one-time migration use only: bind an existing, currently-unbound MANIFEST.md to \
         --work-item-id instead of refusing on disagreement. Never the ordinary write path's \
         default.",
    ));
    p.add_argument(
        Arg::new(["--stage"])
            .choices(["plan", "implementation"])
            .default("plan")
            .help(
                "which manifest to (re)generate with --write-manifest (GPT-R30-001/002). 'plan' \
                 (default) is the only mode every existing caller uses. 'implementation' requires \
                 the positional base argument (no resolved default -- the caller always already \
                 has it) and anchors review_content_id at the current HEAD, recorded as \
                 reviewed_implementation_head.",
            ),
    );
    p.add_argument(
        Arg::new(["--derive-plan-stage-document"])
            .store_true()
            .help(
            "WFR-67 generator-side stage-document binding, plan-stage-only pre-generation step: \
         captures a private pinned snapshot of every plan-stage protected path and derives \
         bundle_dir/PLAN.md unconditionally from it. Must run before any other file under \
         bundle_dir is written; --write-manifest later in the same generation run automatically \
         consumes the same pin. Requires --work-item-id.",
        ),
    );
    p.add_argument(
        Arg::new(["--finalize-bundle"])
            .nargs(2)
            .metavars(["BUNDLE_DIR", "ARCHIVE_PATH"])
            .help(
                "closing half of one generation run (WFR-67): the pre-existing three-way \
                 bundle_id reproducibility check, the plan-stage byte-identity binding check when \
                 a pin was captured, REJECTED-marker withdrawal on failure, and REJECTED-marker \
                 clearing on success. --generation-stage/--work-item-id select the mode.",
            ),
    );
    p.add_argument(
        Arg::new(["--generation-stage"])
            .choices(["plan", "implementation", "post-fix", "functional-review"])
            .default("plan")
            .help(
                "the bundle stage being finalized with --finalize-bundle (mirrors \
                 prepare-ai-review.sh's own $STAGE)",
            ),
    );
    p.add_argument(Arg::new(["--staging-token"]).help(
        "workflow-2.6.0 plan-stage staging (D-Plan-Review-Bundle-Binding): with \
         --derive-plan-stage-document, --write-manifest (plan stage) or --finalize-bundle \
         --generation-stage plan, act on the staged generation \
         .ai-review/<id>/current.staging-<token>/ and its .pin.staging-<token>/ instead of the \
         in-place current/ and .pin. --finalize-bundle then promotes on success and discards the \
         staging area on failure (no withdrawal, no REJECTED marker).",
    ));
    p.add_argument(
        Arg::new(["--resolve-feedback-path"])
            .metavar("WORK_ITEM_ID")
            .help(
                "D-Feedback-Layout's machine-readable contract: print one JSON object \
                 {work_item_id, layout, feedback_dir, review_feedback_path, \
                 functional_review_path} for WORK_ITEM_ID (repo-root-relative POSIX paths; layout \
                 is scoped, legacy-scoped or legacy-flat) and exit. Read-only: creates nothing.",
            ),
    );
    p
}

/// How the command line ends early.
enum Stop {
    /// `raise SystemExit("<message>")`: the message on stderr, status 1.
    Exit(&'static str),
    /// An exception escapes `__main__`.
    Raised(Error),
}

impl<E: Into<Error>> From<E> for Stop {
    fn from(e: E) -> Self {
        Stop::Raised(e.into())
    }
}

/// The traceback's last line for an exception escaping `__main__`: the class bare for a builtin
/// and for a class of `workflow_fingerprint.py` (the script is `__main__`), else qualified by
/// its module (`workflow_state.X`, `subprocess.CalledProcessError`).
fn traceback(e: &Error) -> String {
    let class = e.class_name();
    let module = crate::exception_table::EXCEPTION_CLASSES
        .iter()
        .chain(crate::exception_table::BUILTIN_EXCEPTION_CLASSES)
        .find(|(name, _, _)| *name == class)
        .map(|(_, _, module)| *module);
    let qualified = match module {
        Some("workflow_fingerprint") | Some("builtins") | None => class.to_string(),
        Some(m) => format!("{m}.{class}"),
    };
    let message = e.message();
    let last = if message.is_empty() {
        qualified
    } else {
        format!("{qualified}: {message}")
    };
    format!("Traceback (most recent call last):\n{last}\n")
}

/// `print(line)`.
fn print(out: &mut String, line: &str) {
    out.push_str(line);
    out.push('\n');
}

/// `str(value)` of a namespace string (`None` when absent).
fn text(ns: &Namespace, dest: &str) -> Option<String> {
    ns.get(dest).and_then(ArgValue::as_str).map(str::to_owned)
}

fn flag(ns: &Namespace, dest: &str) -> bool {
    matches!(ns.get(dest), Some(ArgValue::Bool(true)))
}

/// The command line of `workflow_fingerprint.py` over `argv` in `cwd` (`None` when the working
/// directory no longer exists: git then fails there as Python's does).
pub fn fingerprint_cli(
    s: &FingerprintCliSeams<'_>,
    cwd: Option<&Path>,
    prog: &str,
    argv: &[String],
    env: &FormatEnv,
    colorize: bool,
) -> CliOutcome {
    let ns = match fingerprint_parser(prog)
        .colorize(colorize)
        .parse_args(argv, env)
    {
        Ok(ns) => ns,
        Err(ParseError::Exit {
            status,
            stdout,
            stderr,
        }) => {
            return CliOutcome {
                status,
                stdout,
                stderr,
            }
        }
        Err(ParseError::Raised(message)) => unreachable!("an exiting parser raised {message}"),
    };
    let mut out = String::new();
    match run(s, cwd, &ns, &mut out) {
        Ok(status) => CliOutcome {
            status,
            stdout: out,
            stderr: String::new(),
        },
        Err(Stop::Exit(message)) => CliOutcome {
            status: 1,
            stdout: out,
            stderr: format!("{message}\n"),
        },
        Err(Stop::Raised(e)) => CliOutcome {
            status: 1,
            stdout: out,
            stderr: traceback(&e),
        },
    }
}

/// The `status: ...` line and the other keys of a finalizer's result; status 0 for `ok`.
fn print_outcome(out: &mut String, result: &Outcome) -> i32 {
    let status = result
        .iter()
        .find(|(k, _)| *k == "status")
        .map(|(_, v)| py_str_value(v))
        .unwrap_or_default();
    print(out, &format!("status: {status}"));
    for (key, value) in result {
        if *key != "status" {
            print(out, &format!("{key}: {}", py_str_value(value)));
        }
    }
    i32::from(status != "ok")
}

/// `repo_root / ".ai-review" / work_item_id / "current"`.
fn scoped_current(repo_root: &Path, work_item_id: &str) -> PathBuf {
    [".ai-review", work_item_id, "current"]
        .iter()
        .fold(repo_root.to_path_buf(), |p, part| {
            py_join(&p, Path::new(part))
        })
}

/// `plan_stage_staging_paths(repo_root, work_item_id, token)`'s `bundle_dir` and `pin_dir`.
fn staging(repo_root: &Path, work_item_id: &str, token: &str) -> Result<(PathBuf, PathBuf), Stop> {
    let paths = plan_stage_staging_paths(
        &path_text(repo_root),
        work_item_id,
        &Value::String(token.to_owned()),
    )?;
    Ok((
        PathBuf::from(&paths["bundle_dir"]),
        PathBuf::from(&paths["pin_dir"]),
    ))
}

fn run(
    s: &FingerprintCliSeams<'_>,
    cwd: Option<&Path>,
    ns: &Namespace,
    out: &mut String,
) -> Result<i32, Stop> {
    let git = s.git;
    // `subprocess.run(["git", "rev-parse", "--show-toplevel"], check=True, ...)` in the
    // process's working directory; a removed one is still entered (`.`), where git fails.
    let here = cwd.unwrap_or(Path::new("."));
    let top = run_text(
        git,
        &["git", "rev-parse", "--show-toplevel"],
        here,
        GitEnv::Inherit,
    )?;
    let repo_root = PathBuf::from(py_strip(&top));

    if let Some(id) = text(ns, "resolve_feedback_path") {
        let contract = resolve_feedback_path_contract(&repo_root, &id)?;
        print(out, &dumps_sorted_default(&contract)?);
        return Ok(0);
    }

    let work_item_id = text(ns, "work_item_id");
    let staging_token = text(ns, "staging_token");
    // `not args.work_item_id`: absent or empty.
    let given_id = work_item_id.as_deref().filter(|id| !id.is_empty());

    if flag(ns, "derive_plan_stage_document") {
        let Some(id) = given_id else {
            return Err(Stop::Exit(
                "error: --work-item-id is required with --derive-plan-stage-document",
            ));
        };
        let mut bundle_dir = scoped_current(&repo_root, id);
        let mut staging_pin_dir = None;
        if let Some(token) = &staging_token {
            let (b, p) = staging(&repo_root, id, token)?;
            bundle_dir = b;
            staging_pin_dir = Some(p);
        }
        let metadata = resolve_plan_stage_metadata(git, &repo_root, id, None)?;
        let protected = metadata.protected_paths.str_members();
        let fields = PlanStageFields {
            plan_path: &metadata.plan_path,
            plan_revision: &metadata.plan_revision,
            protected_paths: &protected,
        };
        let pin_dir = capture_plan_stage_pin(&repo_root, id, &fields, staging_pin_dir.as_deref())?;
        derive_plan_stage_document(&pin_dir, &bundle_dir, &fields)?;
        print(out, "=== derived plan-stage document (WFR-67) ===");
        print(out, &format!("work_item_id: {id}"));
        print(out, &format!("pinned snapshot: {}", path_text(&pin_dir)));
        let plan = py_join(&bundle_dir, Path::new("PLAN.md"));
        print(out, &format!("wrote: {}", path_text(&plan)));
        return Ok(0);
    }

    let finalize = match ns.get("finalize_bundle") {
        Some(ArgValue::List(items)) => Some(
            items
                .iter()
                .map(|v| v.as_str().unwrap_or_default().to_owned())
                .collect::<Vec<_>>(),
        ),
        _ => None,
    };
    let generation_stage = text(ns, "generation_stage").unwrap_or_default();

    if let (Some(_), Some(token)) = (&finalize, &staging_token) {
        let id =
            match given_id {
                Some(id) if generation_stage == "plan" => id,
                _ => return Err(Stop::Exit(
                    "error: --staging-token with --finalize-bundle requires --generation-stage \
                     plan and --work-item-id",
                )),
            };
        let result = finalize_staged_plan_bundle_generation(
            git,
            &repo_root,
            id,
            &Value::String(token.clone()),
            s.temp,
        )?;
        return Ok(print_outcome(out, &result));
    }

    if let Some(paths) = &finalize {
        let result = finalize_bundle_generation(
            git,
            &repo_root,
            Path::new(&paths[0]),
            Path::new(&paths[1]),
            &generation_stage,
            work_item_id.as_deref(),
            s.temp,
            s.ids,
        )?;
        return Ok(print_outcome(out, &result));
    }

    let base = text(ns, "base");
    let stage = text(ns, "stage").unwrap_or_default();

    if flag(ns, "write_manifest") {
        let Some(id) = given_id else {
            return Err(Stop::Exit(
                "error: --work-item-id is required with --write-manifest -- never resolved from \
                 the live active_work_item_id on the write path",
            ));
        };
        let rebind = flag(ns, "rebind");
        let base_value = base.clone().map(Value::String);
        let (digest, bundle_id) = if stage == "implementation" {
            let Some(base) = base_value.as_ref().filter(|b| b.as_str() != Some("")) else {
                return Err(Stop::Exit(
                    "error: the base positional argument is required with --write-manifest \
                     --stage implementation -- there is no resolved implementation-stage base \
                     commit to fall back to",
                ));
            };
            write_manifest_with_verified_identifiers_implementation_stage_for_work_item(
                git,
                &repo_root,
                id,
                base,
                &Value::String("HEAD".into()),
                rebind,
                s.pid,
            )?
        } else if let Some(token) = &staging_token {
            let (bundle_dir, pin_dir) = staging(&repo_root, id, token)?;
            write_manifest_with_verified_identifiers_for_work_item(
                git,
                &repo_root,
                id,
                base_value.as_ref(),
                rebind,
                Some(&bundle_dir),
                Some(&pin_dir),
                s.pid,
            )?
        } else {
            write_manifest_with_verified_identifiers_for_work_item(
                git,
                &repo_root,
                id,
                base_value.as_ref(),
                rebind,
                None,
                None,
                s.pid,
            )?
        };
        let mut manifest_path = py_join(
            &scoped_current(&repo_root, id),
            Path::new(MANIFEST_FILENAME),
        );
        if let (Some(token), "plan") = (&staging_token, stage.as_str()) {
            manifest_path = py_join(
                &staging(&repo_root, id, token)?.0,
                Path::new(MANIFEST_FILENAME),
            );
        }
        print(out, &format!("=== wrote MANIFEST.md (stage: {stage}) ==="));
        print(out, &format!("work_item_id: {id}"));
        print(out, &format!("wrote: {}", path_text(&manifest_path)));
        print(
            out,
            &format!("review_content_id (write -> recompute -> equal): {digest}"),
        );
        print(
            out,
            &format!("bundle_id (write -> recompute -> equal): {bundle_id}"),
        );
        return Ok(0);
    }

    inspect(s, &repo_root, work_item_id, base.as_deref(), out)
}

/// The read-only inspection (workflow_fingerprint.py:5502-5555).
fn inspect(
    s: &FingerprintCliSeams<'_>,
    repo_root: &Path,
    work_item_id: Option<String>,
    base: Option<&str>,
    out: &mut String,
) -> Result<i32, Stop> {
    let git = s.git;
    let work_item_id = match work_item_id {
        Some(id) => id,
        None => {
            let (_work_items, active) = load_workflow_state_work_items(git, repo_root, None)?;
            match active {
                Value::Null => {
                    return Err(Stop::Exit(
                        "error: --work-item-id was omitted and WORKFLOW_STATE.json has no \
                         active_work_item_id to fall back to",
                    ))
                }
                Value::String(id) => id,
                // A non-string id fails the first thing Python does with it,
                // `validate_work_item_id` in `resolve_plan_stage_metadata`.
                other => {
                    crate::fingerprint::validate_work_item_id(&other)?;
                    unreachable!("a value that is not a str never validates")
                }
            }
        }
    };

    let (digest, projection) =
        compute_review_content_id_plan_stage_for_work_item(git, repo_root, &work_item_id, base)?;
    let field = |key: &str| py_str_value(projection.get(key).unwrap_or(&Value::Null));
    print(
        out,
        "=== compute_review_content_id_plan_stage_for_work_item ===",
    );
    print(out, &format!("work_item_id: {work_item_id}"));
    print(
        out,
        &format!("base_commit (resolved, full): {}", field("base_commit")),
    );
    print(
        out,
        &format!(
            "plan_revision (from registry JSON, cross-checked against plan title): {}",
            field("plan_revision")
        ),
    );
    print(out, &format!("review_content_id: {digest}"));
    print(
        out,
        &format!("protected_paths: {}", field("protected_paths")),
    );
    print(out, &format!("excluded_paths: {}", field("excluded_paths")));
    print(
        out,
        &format!("excluded_prefixes: {}", field("excluded_prefixes")),
    );
    print(out, "review_content_manifest:");
    if let Some(Value::Array(entries)) = projection.get("review_content_manifest") {
        for entry in entries {
            print(out, &format!("  {}", py_str_value(entry)));
        }
    }

    let bundle_dir = py_join(
        repo_root,
        &resolve_bundle_dir(repo_root, &work_item_id, Some("plan"))?,
    );
    let manifest_path = py_join(&bundle_dir, Path::new("MANIFEST.md"));
    let bundle_text = path_text(&bundle_dir);
    let manifest_text = path_text(&manifest_path);
    print(out, "");

    print(
        out,
        "=== read-only bundle inspection (no files written) ===",
    );
    if !py_is_dir(&bundle_dir) {
        print(out, &format!("no bundle directory at {bundle_text}"));
        return Ok(0);
    }
    let existing = read_manifest_identifiers(&manifest_path)?;
    let recorded = |key: &str| {
        existing
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    };
    match recorded("review_content_id") {
        Some(id) => {
            let verdict = if id == digest {
                "matches"
            } else {
                "DIFFERS -- protected content changed since MANIFEST.md was last written"
            };
            print(
                out,
                &format!("MANIFEST.md's recorded review_content_id: {id} ({verdict})"),
            );
        }
        None => print(
            out,
            &format!(
                "{manifest_text} has no recorded review_content_id yet -- run with \
                 --write-manifest first"
            ),
        ),
    }
    match compute_bundle_id(&bundle_dir, None) {
        Ok((bundle_id, entries)) => {
            print(
                out,
                &format!("bundle_id (recomputed from {bundle_text}, not written): {bundle_id}"),
            );
            print(out, &format!("file count: {}", entries.len()));
            if let Some(id) = recorded("bundle_id") {
                let verdict = if id == bundle_id {
                    "matches"
                } else {
                    "DIFFERS -- bundle changed since MANIFEST.md was last written"
                };
                print(
                    out,
                    &format!("MANIFEST.md's recorded bundle_id: {id} ({verdict})"),
                );
            }
        }
        Err(e) if e.is_a("MissingRequiredBundleFileError") && !e.is_domain_refusal() => print(
            out,
            &format!("{manifest_text} does not exist yet -- run with --write-manifest first"),
        ),
        Err(e) => return Err(e.into()),
    }
    let generation_meta = read_manifest_generation_metadata(&manifest_path)?;
    if !generation_meta.is_empty() {
        let (current_root, current_head) = current_worktree_root_and_head(git, repo_root)?;
        let meta = |key: &str| {
            generation_meta
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.clone())
        };
        let compare = |recorded: &Option<String>, current: &str| {
            if recorded.as_deref() == Some(current) {
                "matches"
            } else {
                "DIFFERS -- see WorktreeOrHeadMismatchError"
            }
        };
        let shown = |v: &Option<String>| v.clone().unwrap_or_else(|| "None".to_owned());
        let root = meta("worktree_root");
        let head = meta("generation_head");
        print(
            out,
            &format!(
                "MANIFEST.md's recorded worktree_root: {} (current: {current_root}, {})",
                shown(&root),
                compare(&root, &current_root)
            ),
        );
        print(
            out,
            &format!(
                "MANIFEST.md's recorded generation_head: {} (current: {current_head}, {})",
                shown(&head),
                compare(&head, &current_head)
            ),
        );
        print(
            out,
            "(diagnostic only here -- a repository-local command like /approve-review enforces \
             this via assert_local_generation_matches; an external reviewer consuming a portable \
             archive ignores it, WFR-17)",
        );
    }
    print(out, "");
    print(
        out,
        &format!(
            "This command never writes to {bundle_text} -- safe to re-run at any time. Verify \
             from an extracted archive copy for a second, independent check."
        ),
    );
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{FakeGit, GitOutput};
    use crate::ids::SequenceIds;
    use crate::temp::FixedRootTemp;

    fn argv(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn parse(v: &[&str]) -> Namespace {
        fingerprint_parser("workflow fingerprint")
            .parse_args(&argv(v), &FormatEnv::default())
            .unwrap_or_else(|e| panic!("{v:?}: {e:?}"))
    }

    /// Run the command line with a git that answers `answers` in order.
    fn cli(v: &[&str], answers: Vec<GitOutput>) -> (CliOutcome, Vec<Vec<String>>) {
        let git = FakeGit::new();
        for a in answers {
            git.push(Ok(a));
        }
        let temp = FixedRootTemp::new("/nonexistent/fg3-tmp");
        let ids = SequenceIds::new();
        let seams = FingerprintCliSeams {
            git: &git,
            temp: &temp,
            ids: &ids,
            pid: 4242,
        };
        let out = fingerprint_cli(
            &seams,
            Some(Path::new("/nonexistent/fg3-cwd")),
            "workflow fingerprint",
            &argv(v),
            &FormatEnv::default(),
            false,
        );
        (out, git.calls().into_iter().map(|c| c.args).collect())
    }

    fn failed(status: i32) -> GitOutput {
        GitOutput {
            status,
            stdout: Vec::new(),
            stderr: b"fatal: not a git repository\n".to_vec(),
        }
    }

    #[test]
    fn the_namespace_has_python_s_defaults() {
        let ns = parse(&[]);
        let names: Vec<&str> = ns.items().iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            names,
            [
                "base",
                "write_manifest",
                "work_item_id",
                "rebind",
                "stage",
                "derive_plan_stage_document",
                "finalize_bundle",
                "generation_stage",
                "staging_token",
                "resolve_feedback_path"
            ]
        );
        assert_eq!(ns.get("base"), None);
        assert_eq!(ns.get("write_manifest"), Some(&ArgValue::Bool(false)));
        assert_eq!(ns.get("stage"), Some(&ArgValue::Str("plan".into())));
        assert_eq!(
            ns.get("generation_stage"),
            Some(&ArgValue::Str("plan".into()))
        );
        assert_eq!(ns.get("finalize_bundle"), None);
    }

    #[test]
    fn values_land_where_python_puts_them() {
        let ns = parse(&[
            "--write-manifest",
            "v0",
            "--finalize-bundle",
            "--rebind",
            "a",
            "--stage=implementation",
        ]);
        assert_eq!(ns.get("base"), Some(&ArgValue::Str("v0".into())));
        assert_eq!(ns.get("write_manifest"), Some(&ArgValue::Bool(true)));
        // `nargs=2` takes an option string as a value (`[AO]{2}`).
        assert_eq!(
            ns.get("finalize_bundle"),
            Some(&ArgValue::List(vec![
                ArgValue::Str("--rebind".into()),
                ArgValue::Str("a".into())
            ]))
        );
        assert_eq!(ns.get("rebind"), Some(&ArgValue::Bool(false)));
        assert_eq!(
            ns.get("stage"),
            Some(&ArgValue::Str("implementation".into()))
        );
        assert_eq!(
            parse(&["--", "--x"]).get("base"),
            Some(&ArgValue::Str("--x".into()))
        );
    }

    #[test]
    fn a_failing_git_is_the_traceback_of_called_process_error() {
        let (out, calls) = cli(&["--write-manifest"], vec![failed(128)]);
        assert_eq!(calls, [argv(&["rev-parse", "--show-toplevel"])]);
        assert_eq!(out.status, 1);
        assert_eq!(out.stdout, "");
        assert_eq!(
            out.stderr,
            "Traceback (most recent call last):\nsubprocess.CalledProcessError: Command '['git', \
             'rev-parse', '--show-toplevel']' returned non-zero exit status 128.\n"
        );
    }

    #[test]
    fn a_missing_work_item_id_is_a_system_exit_after_git() {
        let top = || GitOutput::ok(b"/nonexistent/repo\n");
        for (args, message) in [
            (
                &["--write-manifest"][..],
                "error: --work-item-id is required with --write-manifest -- never resolved from \
                 the live active_work_item_id on the write path\n",
            ),
            (
                &["--write-manifest", "--work-item-id="],
                "error: --work-item-id is required with --write-manifest -- never resolved from \
                 the live active_work_item_id on the write path\n",
            ),
            (
                &["--derive-plan-stage-document"],
                "error: --work-item-id is required with --derive-plan-stage-document\n",
            ),
            (
                &[
                    "--finalize-bundle",
                    "a",
                    "b",
                    "--staging-token",
                    "t",
                    "--work-item-id",
                    "wi",
                    "--generation-stage",
                    "post-fix",
                ],
                "error: --staging-token with --finalize-bundle requires --generation-stage plan \
                 and --work-item-id\n",
            ),
            (
                &[
                    "--write-manifest",
                    "--work-item-id",
                    "wi",
                    "--stage",
                    "implementation",
                ],
                "error: the base positional argument is required with --write-manifest --stage \
                 implementation -- there is no resolved implementation-stage base commit to fall \
                 back to\n",
            ),
        ] {
            let (out, calls) = cli(args, vec![top()]);
            assert_eq!(calls.len(), 1, "{args:?}");
            assert_eq!((out.status, out.stdout.as_str()), (1, ""), "{args:?}");
            assert_eq!(out.stderr, message, "{args:?}");
        }
    }

    #[test]
    fn a_parse_error_runs_no_git() {
        let (out, calls) = cli(&["--stage", "x"], vec![]);
        assert!(calls.is_empty());
        assert_eq!(out.status, 2);
        assert!(out.stderr.ends_with(
            "workflow fingerprint: error: argument --stage: invalid choice: 'x' (choose from \
             'plan', 'implementation')\n"
        ));
    }

    #[test]
    fn the_traceback_qualifies_only_foreign_classes() {
        let tb = |e: Error| traceback(&e);
        assert_eq!(
            tb(Error::workflow("UnknownWorkItemError", "wi")),
            "Traceback (most recent call last):\nUnknownWorkItemError: wi\n"
        );
        assert_eq!(
            tb(Error::builtin("ValueError", "")),
            "Traceback (most recent call last):\nValueError\n"
        );
    }

    #[test]
    fn a_finalizer_result_prints_status_first() {
        let mut out = String::new();
        let status = print_outcome(
            &mut out,
            &vec![
                ("message", Value::String("m".into())),
                ("status", Value::String("withdrawn".into())),
                ("n", Value::Null),
            ],
        );
        assert_eq!(status, 1);
        assert_eq!(out, "status: withdrawn\nmessage: m\nn: None\n");
        let mut out = String::new();
        assert_eq!(
            print_outcome(&mut out, &vec![("status", Value::String("ok".into()))]),
            0
        );
    }
}
