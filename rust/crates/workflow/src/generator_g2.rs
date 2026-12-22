//! Orchestration of the frozen prepare-ai-review.sh.

mod files;

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use workflow_core::clock::{Clock, SystemClock};
use workflow_core::generator_g1::{self, Output};
use workflow_core::git::{
    CwdRepr, GitCommand, GitOutput, GitRunner, SystemGit, CONFLICTING_PATHSPEC_ENV,
};
use workflow_core::pyfmt::os::strerror;

type Step<T = ()> = Result<T, i32>;
const MANIFEST: &str = "MANIFEST.md";
const ARCHIVE: &str = "review-bundle.tar.gz";
const AMENDMENT: &str = "AMENDMENT_DIFF.patch";
const CHANGES: &str = "CHANGES_SINCE_REVIEW.md";
const FLAT_ITEM: &str = "(none -- flat compatibility layout)";

pub(super) fn run(argv0: Option<&OsStr>, args: &[OsString], cwd: Option<&Path>) -> Output {
    let prog = argv0
        .filter(|name| Path::new(name).file_name() == Some("prepare-ai-review.sh".as_ref()))
        .unwrap_or_else(|| OsStr::new("workflow prepare-review"));
    let git = SystemGit::default();
    let mut shell = Shell {
        git: &git,
        out: Output::default(),
        cwd: cwd.map(Path::to_path_buf),
        prog,
    };
    // This is a top-level CLI entry point. Apply the script's unset before starting Git
    // or the in-process Python ports, which also read the inherited environment.
    for name in CONFLICTING_PATHSPEC_ENV {
        std::env::remove_var(name);
    }
    shell.out.status = shell.generate(args).err().unwrap_or(0);
    shell.out
}

struct Shell<'a> {
    git: &'a dyn GitRunner,
    out: Output,
    cwd: Option<PathBuf>,
    prog: &'a OsStr,
}

struct Review<'a> {
    stage: &'a str,
    item: &'a str,
    base: String,
    head: String,
    branch: Vec<u8>,
    worktree_status: Vec<u8>,
    root_dir: PathBuf,
    bundle: PathBuf,
    archive_root: PathBuf,
    files: PathBuf,
    staging: Option<Staging>,
    outgoing: Option<PathBuf>,
    untracked: Vec<OsString>,
}

struct Staging {
    token: String,
    root: PathBuf,
    pin: PathBuf,
    done: bool,
}

impl Review<'_> {
    fn plan(&self) -> bool {
        self.stage == "plan"
    }

    fn scoped_implementation(&self) -> bool {
        matches!(self.stage, "implementation" | "post-fix") && !self.item.is_empty()
    }

    fn item_label(&self) -> &str {
        if self.item.is_empty() {
            FLAT_ITEM
        } else {
            self.item
        }
    }
}

impl Shell<'_> {
    fn error(&mut self, message: impl AsRef<[u8]>) -> i32 {
        self.out.stderr.extend_from_slice(message.as_ref());
        self.out.stderr.push(b'\n');
        1
    }

    fn usage(&mut self) -> i32 {
        self.out.stderr.extend_from_slice(b"Usage: ");
        self.out.stderr.extend_from_slice(self.prog.as_bytes());
        self.error(" <base-sha> <stage> [work-item-id]\n  stage: plan | implementation | post-fix | functional-review\n  work-item-id: required for stage 'plan'; optional otherwise")
    }

    fn argument_error(&mut self, prefix: &str, arg: &OsStr, suffix: &str) -> i32 {
        self.out.stderr.extend_from_slice(prefix.as_bytes());
        self.out.stderr.extend_from_slice(arg.as_bytes());
        self.error(suffix)
    }

    fn generate(&mut self, args: &[OsString]) -> Step {
        let (requested_base, stage, item) = match args {
            [base, stage] => (base.as_os_str(), stage.as_os_str(), OsStr::new("")),
            [base, stage, item] => (base.as_os_str(), stage.as_os_str(), item.as_os_str()),
            _ => return Err(self.usage()),
        };
        let stage = match stage.to_str() {
            Some(stage @ ("plan" | "implementation" | "post-fix" | "functional-review")) => stage,
            _ => {
                self.argument_error("error: unknown stage '", stage, "'");
                return Err(self.usage());
            }
        };
        if stage == "plan" && item.is_empty() {
            self.error("error: work-item-id is required for stage 'plan' (D-Fingerprint-Generalization) -- never resolved from the live active_work_item_id");
            return Err(self.usage());
        }
        let item = if item.is_empty() {
            ""
        } else if valid_slug(item.as_bytes()) {
            item.to_str().expect("ASCII slug")
        } else {
            return Err(self.argument_error(
                "error: work-item-id '",
                item,
                "' does not match ^[a-z0-9][a-z0-9_-]{0,63}$",
            ));
        };

        let root = self.git_raw(&["rev-parse", "--show-toplevel"], None);
        if root.status != 0 {
            return Err(self.error("error: not inside a git repository"));
        }
        let root = PathBuf::from(OsString::from_vec(substitution(root.stdout)));
        if let Err(error) = std::env::set_current_dir(&root) {
            return Err(self.argument_error(
                &format!("{}: line 64: cd: ", self.prog.to_string_lossy()),
                root.as_os_str(),
                &format!(": {}", io_message(&error)),
            ));
        }
        self.cwd = Some(root);

        let Some(base) = self.resolve_base(requested_base) else {
            return Err(self.argument_error(
                "error: base-sha '",
                requested_base,
                "' does not resolve to a commit",
            ));
        };
        if stage == "plan" {
            self.plan_preflight(item, requested_base, &base)?;
        }

        let head =
            String::from_utf8_lossy(&substitution(self.git_checked(&["rev-parse", "HEAD"])?))
                .into_owned();
        let mut branch = substitution(self.git_checked(&["branch", "--show-current"])?);
        if branch.is_empty() {
            branch.extend_from_slice(b"(detached)");
        }
        let worktree_status = substitution(self.git_checked(&["status", "--short"])?);
        // Process substitution's exit status is not the status of mapfile.
        let others = self.git_raw(
            &[
                "ls-files",
                "--others",
                "--exclude-standard",
                "-z",
                "--",
                ".",
            ],
            None,
        );
        self.out.stderr.extend(others.stderr);
        let untracked = nul_fields(&others.stdout)
            .map(OsString::from_vec)
            .collect::<Vec<_>>();
        if !untracked.is_empty() {
            self.index_intent("add", &untracked)?;
        }

        let root_dir = if item.is_empty() {
            PathBuf::from(".ai-review")
        } else {
            Path::new(".ai-review").join(item)
        };
        let bundle = root_dir.join("current");
        let mut review = Review {
            stage,
            item,
            base,
            head,
            branch,
            worktree_status,
            files: bundle.join("files"),
            bundle,
            archive_root: root_dir.clone(),
            root_dir,
            staging: None,
            outgoing: None,
            untracked,
        };
        let result = self.assemble(&mut review);
        self.cleanup(&review).and(result)
    }

    fn resolve_base(&self, requested: &OsStr) -> Option<String> {
        let result = if let Some(base) = requested.to_str() {
            self.git_raw(
                &["rev-parse", "--verify", &format!("{base}^{{commit}}")],
                None,
            )
        } else {
            // The Git seam's argv is UTF-8. Batch revision input preserves a ref's
            // original bytes and uses the same commit-peeling expression.
            let mut query = requested.as_bytes().to_vec();
            if query.contains(&b'\n') {
                return None;
            }
            query.extend_from_slice(b"^{commit}\n");
            let result = self.git_raw(&["cat-file", "--batch-check=%(objectname)"], Some(query));
            let sha = result.stdout.strip_suffix(b"\n")?;
            if !matches!(sha.len(), 40 | 64) || !sha.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            result
        };
        (result.status == 0)
            .then(|| String::from_utf8_lossy(&substitution(result.stdout)).into_owned())
    }

    fn plan_preflight(&mut self, item: &str, requested: &OsStr, base: &str) -> Step {
        let root = self.root_arg();
        let result = substitution(self.generator(
            "plan-preflight",
            &[item.as_ref(), base.as_ref(), &root],
            false,
        )?);
        let result = String::from_utf8_lossy(&result);
        if result == "ok" {
            return Ok(());
        }
        if let Some(declared) = result.strip_prefix("mismatch_base::") {
            Err(self.argument_error(
                &format!("error: work item '{item}' declares base_commit '{declared}', but the requested base '"),
                requested,
                &format!("' resolves to '{base}' -- refusing to generate bundle content for a disagreeing base (D-Fingerprint-Generalization, fail-closed matrix condition 13)"),
            ))
        } else if let Some(detail) = result.strip_prefix("mismatch_revision::") {
            let (mirror, registry) = detail.split_once("::").unwrap_or((detail, detail));
            Err(self.error(format!("error: work item '{item}' WORKFLOW_STATE.json plan_revision mirror is '{mirror}', but its registry declares plan_revision '{registry}' -- refusing to generate bundle content for a disagreeing plan-revision mirror (D-Plan-Revision-Publication, WFR-65)")))
        } else if let Some(detail) = result.strip_prefix("error::") {
            Err(self.error(format!(
                "error: could not resolve work item '{item}'s plan-stage metadata: {detail}"
            )))
        } else {
            Err(self.error(format!(
                "error: unexpected plan-stage base-commit/plan-revision check output: {result}"
            )))
        }
    }

    fn prepare_dirs(&mut self, review: &mut Review<'_>) -> Step {
        if review.plan() {
            self.mkdir(&review.root_dir, 200)?;
            for prefix in [
                "current.staging-",
                ".pin.staging-",
                "current.old-",
                ".pin.old-",
            ] {
                for leftover in self.glob_prefix(&review.root_dir, prefix) {
                    self.remove(&leftover)?;
                }
            }
            let token = substitution(self.generator("token", &[], false)?);
            let token = String::from_utf8(token).expect("ASCII staging token");
            let root = review.root_dir.join(format!("current.staging-{token}"));
            let pin = review.root_dir.join(format!(".pin.staging-{token}"));
            review.bundle = root.join("current");
            review.archive_root.clone_from(&root);
            review.files = review.bundle.join("files");
            review.staging = Some(Staging {
                token,
                root,
                pin,
                done: false,
            });
        }
        if review.scoped_implementation() {
            let outgoing = self.make_outgoing()?;
            review.outgoing = Some(outgoing.clone());
            let manifest = review.bundle.join(MANIFEST);
            if manifest.is_file() && !is_link(&manifest) {
                self.copy(&manifest, &outgoing.join(MANIFEST), false)?;
            }
        }
        self.mkdir(&review.files, 226)
    }

    fn cleanup(&mut self, review: &Review<'_>) -> Step {
        if let Some(stage) = &review.staging {
            if !stage.done {
                // Both operands belong to the same rm invocation.
                let root = self.remove(&stage.root);
                let pin = self.remove(&stage.pin);
                root.and(pin)?;
            }
        }
        if let Some(outgoing) = &review.outgoing {
            self.remove(outgoing)?;
        }
        if !review.untracked.is_empty() {
            let _ = self.index_intent("reset", &review.untracked);
        }
        Ok(())
    }

    fn assemble(&mut self, review: &mut Review<'_>) -> Step {
        self.prepare_dirs(review)?;
        let root = self.root_arg();
        let item = OsStr::new(review.item);
        if let Some(stage) = &review.staging {
            self.fingerprint(&[
                &review.base,
                "--work-item-id",
                review.item,
                "--derive-plan-stage-document",
                "--staging-token",
                &stage.token,
            ])?;
            self.generator(
                "plan-check-pin",
                &[&root, item, stage.pin.as_os_str()],
                true,
            )?;
        }
        if review.scoped_implementation() {
            self.implementation_guard(review)?;
        }
        if review.plan() {
            self.generator(
                "plan-seed-inputs",
                &[&root, item, review.bundle.as_os_str()],
                true,
            )?;
        } else {
            for name in [
                "REVIEW_REQUEST.md",
                "IMPLEMENTATION_SUMMARY.md",
                "TEST_RESULTS.md",
                "CONTEXT_FILES.txt",
                "PLAN.md",
            ] {
                let path = review.bundle.join(name);
                if !path.is_file() {
                    self.redirect(&path, 486)?;
                }
            }
        }

        self.write_git_reports(review)?;
        self.copy_changed(review)?;
        if let Some(stage) = &review.staging {
            self.generator(
                "plan-refresh-pin",
                &[
                    &root,
                    item,
                    review.bundle.as_os_str(),
                    stage.pin.as_os_str(),
                ],
                true,
            )?;
        }
        self.copy_context(review)?;
        let manifest_written = self.write_manifest_and_changes(review)?;
        let archive = self.write_archive(review)?;
        self.finish(review, &archive, manifest_written)
    }

    fn implementation_guard(&mut self, review: &Review<'_>) -> Step {
        let manifest = review.bundle.join(MANIFEST);
        let data = if manifest.is_file() {
            fs::read(&manifest).map_err(|error| {
                self.error(format!(
                    "sed: can't read {}: {}",
                    manifest.display(),
                    io_message(&error)
                ));
                2
            })?
        } else {
            Vec::new()
        };
        let mut prev_head = line_fields(&data, b"generation_head: ");
        if prev_head.is_empty() {
            prev_head = line_fields(&data, b"reviewed_implementation_head: ");
        }
        let prev_revision = line_fields(&data, b"implementation_revision: ");
        let result = substitution(self.generator(
            "implementation-guard",
            &[
                &self.root_arg(),
                review.item.as_ref(),
                review.head.as_ref(),
                OsStr::from_bytes(&prev_head),
                OsStr::from_bytes(&prev_revision),
                review.base.as_ref(),
            ],
            false,
        )?);
        if matches!(
            line_fields(&result, b"status: ").as_slice(),
            b"ok" | b"skip"
        ) {
            Ok(())
        } else {
            self.error(format!("error: WORKFLOW_STATE.json work_items['{}'] round identity does not agree with this generation (GPT-R42-001/GPT-R43-001) -- call workflow_state.record_bundle_generation(..., stage=..., head='{}') and persist the result to the working tree BEFORE regenerating this bundle. No file under {} was written by this run:", review.item, review.head, review.bundle.display()));
            Err(self.error(result))
        }
    }

    fn write_git_reports(&mut self, review: &Review<'_>) -> Step {
        let path = review.bundle.join("CHANGED_FILES.txt");
        let mut changed = self.redirect(&path, 509)?;
        self.write(&mut changed, |out| {
            out.write_all(b"branch: ")?;
            out.write_all(&review.branch)?;
            write!(out, "\nbase: {}\nhead: {}\nstage: {}\nwork_item_id: {}\ngenerated: {}\n\n## Diff stat (base -> working tree)\n",
                review.base, review.head, review.stage, review.item_label(), SystemClock.utc_now_stamp())
        })?;
        self.git_redirect(&mut changed, &["diff", "--stat", &review.base, "--", "."])?;
        self.write(&mut changed, |out| {
            out.write_all(b"\n## Changed files (name-status, base -> working tree)\n")
        })?;
        self.git_redirect(
            &mut changed,
            &["diff", "--name-status", &review.base, "--", "."],
        )?;
        self.write(&mut changed, |out| {
            out.write_all(b"\n## Working tree status (git status --short)\n")?;
            out.write_all(&review.worktree_status)?;
            out.write_all(b"\n")
        })?;

        let mut commits = self.redirect(
            &review.bundle.join("COMMITS.txt"),
            if review.base == review.head { 514 } else { 516 },
        )?;
        if review.base == review.head {
            self.write(&mut commits, |out| {
                writeln!(out, "(no commits yet since base {})", review.base)
            })?;
        } else {
            self.git_redirect(
                &mut commits,
                &[
                    "log",
                    "--oneline",
                    "--decorate",
                    &format!("{}..HEAD", review.base),
                ],
            )?;
        }
        let mut patch = self.redirect(&review.bundle.join("DIFF.patch"), 521)?;
        self.git_redirect(&mut patch, &["diff", &review.base, "--", "."])
    }

    fn write_manifest_and_changes(&mut self, review: &Review<'_>) -> Step<bool> {
        let root = self.root_arg();
        let item = OsStr::new(review.item);
        let manifest = review.bundle.join(MANIFEST);
        if let Some(stage) = &review.staging {
            self.fingerprint(&[
                &review.base,
                "--work-item-id",
                review.item,
                "--write-manifest",
                "--staging-token",
                &stage.token,
            ])?;
            self.generator(
                "plan-amendment-diff",
                &[
                    &root,
                    item,
                    review.archive_root.join(AMENDMENT).as_os_str(),
                    manifest.as_os_str(),
                ],
                true,
            )?;
            self.generator(
                "plan-changes",
                &[
                    &root,
                    item,
                    review.archive_root.join(CHANGES).as_os_str(),
                    review.root_dir.join("current").as_os_str(),
                    review.root_dir.join(".pin").as_os_str(),
                    stage.pin.as_os_str(),
                ],
                true,
            )?;
            Ok(true)
        } else if review.scoped_implementation() {
            self.fingerprint(&[
                &review.base,
                "--work-item-id",
                review.item,
                "--stage",
                "implementation",
                "--write-manifest",
            ])?;
            let outgoing = review.outgoing.as_deref().expect("outgoing directory");
            self.generator(
                "implementation-changes",
                &[
                    &root,
                    item,
                    review.root_dir.join(CHANGES).as_os_str(),
                    outgoing.as_os_str(),
                    manifest.as_os_str(),
                ],
                true,
            )?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn finish(&mut self, review: &mut Review<'_>, archive: &Path, manifest_written: bool) -> Step {
        let mut archive = archive.to_path_buf();
        if manifest_written {
            let mut args = vec![
                review.base.as_str(),
                "--finalize-bundle",
                review.bundle.to_str().expect("bundle path"),
                archive.to_str().expect("archive path"),
                "--generation-stage",
                review.stage,
            ];
            if !review.item.is_empty() {
                args.extend(["--work-item-id", review.item]);
            }
            if let Some(stage) = &review.staging {
                args.extend(["--staging-token", &stage.token]);
            }
            let finalized = self.call_fingerprint(&args);
            self.out.stderr.extend(finalized.stderr.into_bytes());
            let result = substitution(finalized.stdout.into_bytes());
            let ok = line_fields(&result, b"status: ") == b"ok";
            if ok {
                if let Some(stage) = &mut review.staging {
                    stage.done = true;
                    review.bundle = review.root_dir.join("current");
                    archive = review.root_dir.join(ARCHIVE);
                }
            }
            if finalized.status != 0 || !ok {
                self.error("error: bundle generation did not finalize cleanly:");
                return Err(self.error(result));
            }
        } else if review.bundle.join(MANIFEST).is_file() {
            self.error(format!("note: stage '{}' writes no MANIFEST.md. The one in {} belongs\n      to a previous round; its bundle_id no longer describes this directory\n      or this archive. Regenerate at a manifest-writing stage (plan, or\n      implementation/post-fix with a work-item-id) before sending either\n      out for identity-bound review.", review.stage, review.bundle.display()));
        }
        self.out.stdout.extend_from_slice(
            format!(
                "Bundle ready:\n  stage:        {}\n  work_item_id: {}\n  branch:       ",
                review.stage,
                review.item_label()
            )
            .as_bytes(),
        );
        self.out.stdout.extend_from_slice(&review.branch);
        self.out.stdout.extend_from_slice(format!("\n  base:         {}\n  head:         {}\n  bundle:       {}\n  archive:      {}\n", review.base, review.head, review.bundle.display(), archive.display()).as_bytes());
        Ok(())
    }

    fn root_arg(&self) -> OsString {
        self.cwd
            .as_deref()
            .expect("repo discovered")
            .as_os_str()
            .to_os_string()
    }

    fn generator(&mut self, name: &str, args: &[&OsStr], emit: bool) -> Step<Vec<u8>> {
        let mut argv = vec![name.into()];
        argv.extend(args.iter().map(|arg| arg.to_os_string()));
        let result = generator_g1::run(&argv);
        self.out.stderr.extend(result.stderr);
        if emit {
            self.out.stdout.extend_from_slice(&result.stdout);
        }
        status(result.status)?;
        Ok(result.stdout)
    }

    fn call_fingerprint(&self, args: &[&str]) -> crate::Outcome {
        crate::fingerprint::run(
            "workflow_fingerprint.py",
            args.iter().map(OsString::from).collect(),
            self.cwd.as_deref(),
        )
    }

    fn fingerprint(&mut self, args: &[&str]) -> Step {
        let result = self.call_fingerprint(args);
        self.out.stderr.extend(result.stderr.into_bytes());
        self.out.stdout.extend(result.stdout.into_bytes());
        status(result.status)
    }

    fn git_raw(&self, args: &[&str], input: Option<Vec<u8>>) -> GitOutput {
        let command = GitCommand {
            args: args.iter().map(|arg| (*arg).into()).collect(),
            cwd: self.cwd.clone(),
            cwd_repr: CwdRepr::Str,
            env_remove: Vec::new(),
            env_set: Vec::new(),
            stdin: input,
            timeout: None,
        };
        self.git
            .run(&command)
            .unwrap_or_else(|_| GitOutput::failed(127, b"git: command not found\n"))
    }

    fn git_checked(&mut self, args: &[&str]) -> Step<Vec<u8>> {
        let result = self.git_raw(args, None);
        self.out.stderr.extend(result.stderr);
        status(result.status)?;
        Ok(result.stdout)
    }

    fn git_redirect(&mut self, out: &mut File, args: &[&str]) -> Step {
        let result = self.git_raw(args, None);
        self.out.stderr.extend(result.stderr);
        self.write(out, |out| out.write_all(&result.stdout))?;
        status(result.status)
    }

    fn index_intent(&mut self, verb: &str, files: &[OsString]) -> Step {
        let mut args = vec!["--literal-pathspecs", verb];
        if verb == "add" {
            args.push("-N");
        }
        let result = if let Some(text) = files
            .iter()
            .map(|file| file.to_str())
            .collect::<Option<Vec<_>>>()
        {
            args.push("--");
            args.extend(text);
            self.git_raw(&args, None)
        } else {
            // The seam stores UTF-8 argv. Git accepts all path bytes through its
            // NUL-delimited pathspec input without using shell quoting.
            args.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
            let input = files
                .iter()
                .flat_map(|file| file.as_bytes().iter().copied().chain([0]))
                .collect();
            self.git_raw(&args, Some(input))
        };
        if verb == "add" {
            self.out.stderr.extend(result.stderr);
            self.out.stdout.extend(result.stdout);
        }
        status(result.status)
    }
}

fn valid_slug(id: &[u8]) -> bool {
    id.len() <= 64
        && id[0].is_ascii_alphanumeric()
        && id
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

fn status(code: i32) -> Step {
    if code == 0 {
        Ok(())
    } else if code < 0 {
        Err(128 - code)
    } else {
        Err(code)
    }
}

fn substitution(mut bytes: Vec<u8>) -> Vec<u8> {
    bytes.retain(|byte| *byte != 0);
    while bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    bytes
}

fn line_fields(data: &[u8], prefix: &[u8]) -> Vec<u8> {
    let mut joined = Vec::new();
    for field in data
        .split(|byte| *byte == b'\n')
        .filter_map(|line| line.strip_prefix(prefix))
    {
        joined.extend_from_slice(field);
        joined.push(b'\n');
    }
    substitution(joined)
}

fn nul_fields(bytes: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    bytes
        .split_inclusive(|b| *b == 0)
        .filter_map(|field| field.strip_suffix(b"\0").map(<[u8]>::to_vec))
}

fn is_link(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|meta| meta.is_symlink())
}

fn io_message(error: &io::Error) -> String {
    error
        .raw_os_error()
        .map_or_else(|| error.to_string(), |errno| strerror(errno).to_string())
}
