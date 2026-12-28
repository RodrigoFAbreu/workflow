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
    CwdRepr, GitCommand, GitOutput, GitRunner, RunFailure, SpawnError, SystemGit,
    CONFLICTING_PATHSPEC_ENV,
};
use workflow_core::git_environment;
use workflow_core::programs::HostPrograms;
use workflow_core::pyfmt::os::strerror;
use workflow_core::sys_access::{close_on_exec, inherited_files, keep_over_exec};

type Step<T = ()> = Result<T, i32>;
const MANIFEST: &str = "MANIFEST.md";
const ARCHIVE: &str = "review-bundle.tar.gz";
const AMENDMENT: &str = "AMENDMENT_DIFF.patch";
const CHANGES: &str = "CHANGES_SINCE_REVIEW.md";
/// The script's line of `git add -N`.
const INTENT_LINE: usize = 273;
/// The script's line of the first `echo` of its closing words.
const CLOSING_LINE: usize = 1177;
const EPIPE: i32 = 32;
const EFBIG: i32 = 27;
const SIGXFSZ: i32 = 25;

/// A command of the script that writes a file, as Bash shows it when a signal ends it: the line
/// that Bash names (in a loop or a group the last one of an inner command) and the text.
struct Written(usize, &'static str);
const ADD: Written = Written(
    274,
    r#"git --literal-pathspecs add -N -- "${UNTRACKED_FILES[@]}""#,
);
const STAT: Written = Written(637, r#"git diff --stat "$BASE_SHA" -- ."#);
const NAME_STATUS: Written = Written(637, r#"git diff --name-status "$BASE_SHA" -- ."#);
const LOG: Written = Written(
    645,
    r#"git log --oneline --decorate "${BASE_SHA}..HEAD" > "$COMMITS_FILE""#,
);
const DIFF: Written = Written(649, r#"git diff "$BASE_SHA" -- . > "$DIFF_FILE""#);
const COPY_MANIFEST: Written = Written(
    350,
    r#"cp -- "$BUNDLE_DIR/MANIFEST.md" "$OUTGOING_DIR/MANIFEST.md""#,
);
const COPY_CHANGED: Written = Written(753, r#"cp -- "$path" "$FILES_DIR/$path""#);
const COPY_CONTEXT: Written = Written(829, r#"cp -P -- "$ctx_path" "$FILES_DIR/$ctx_path""#);
const FLAT_ITEM: &str = "(none -- flat compatibility layout)";
/// The programs that the script looks at in each folder of `PATH`.
const PROGRAMS: [&str; 14] = [
    "git", "python3", "cp", "date", "diff", "dirname", "grep", "mkdir", "mktemp", "mv", "rm",
    "sed", "tar", "gzip",
];

pub(super) fn run(argv0: Option<&OsStr>, args: &[OsString], cwd: Option<&Path>) -> Output {
    let prog = argv0
        .filter(|name| Path::new(name).file_name() == Some("prepare-ai-review.sh".as_ref()))
        .unwrap_or_else(|| OsStr::new("workflow prepare-review"));
    let git = SystemGit::as_a_shell();
    let mut sink = write_streams;
    let mut shell = Shell {
        git: &git,
        out: Output::default(),
        sink: &mut sink,
        cwd: cwd.map(Path::to_path_buf),
        prog,
    };
    // This is a top-level CLI entry point. Apply the script's unset before starting Git
    // or the in-process Python ports, which also read the inherited environment.
    for name in CONFLICTING_PATHSPEC_ENV {
        std::env::remove_var(name);
    }
    // The script's own `PATH`, which everything that it starts gets: `tar` looks for `gzip` on it.
    let programs = HostPrograms::of_shell(cwd.unwrap_or(Path::new(".")));
    let path = std::env::var_os("PATH");
    if let Some(path) = programs.path_of_script(&PROGRAMS, path.as_deref()) {
        std::env::set_var("PATH", path);
    }
    shell.out.status = shell.generate(args).err().unwrap_or(0);
    shell.out
}

/// Writes what is given to the process's own stderr, then to its stdout. As in a script, only
/// stdout can fail.
fn write_streams(out: &Output) -> io::Result<()> {
    let mut stderr = io::stderr().lock();
    let _ = stderr.write_all(&out.stderr).and_then(|()| stderr.flush());
    let mut stdout = io::stdout().lock();
    stdout.write_all(&out.stdout).and_then(|()| stdout.flush())
}

/// Does in this process what a Python program of the script does. The programs that the script
/// starts get the files that it inherited; those that its Python programs start do not.
fn as_python<T>(body: impl FnOnce() -> T) -> T {
    let inherited = inherited_files().unwrap_or_default();
    for fd in &inherited {
        let _ = close_on_exec(*fd);
    }
    let result = body();
    for fd in &inherited {
        let _ = keep_over_exec(*fd);
    }
    result
}

struct Shell<'a> {
    git: &'a dyn GitRunner,
    /// What is not written yet: messages, and output that no step has followed so far.
    out: Output,
    sink: &'a mut dyn FnMut(&Output) -> io::Result<()>,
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

    /// Writes out what is collected. Output that cannot be written is lost, as the script's is.
    fn flush(&mut self) -> io::Result<()> {
        (self.sink)(&std::mem::take(&mut self.out))
    }

    /// The streams of a program that the script runs on its own stdout. Such a program writes its
    /// output when it ends, and the script goes on only if it could: a bundle is replaced only
    /// after the words before it are out.
    fn program_output(&mut self, stdout: &[u8], stderr: &[u8]) -> Step {
        self.out.stderr.extend_from_slice(stderr);
        if stdout.is_empty() {
            return Ok(());
        }
        self.out.stdout.extend_from_slice(stdout);
        self.flush().map_err(|error| {
            self.out
                .stderr
                .extend_from_slice(crate::unwritten(&error).as_bytes());
            i32::from(crate::UNWRITTEN_STATUS)
        })
    }

    /// `echo` of the script itself, at `line`.
    fn echo(&mut self, line: usize, words: &[u8]) -> Step {
        self.out.stdout.extend_from_slice(words);
        self.out.stdout.push(b'\n');
        self.flush().map_err(|error| match error.raw_os_error() {
            // The signals SIGPIPE and SIGXFSZ, whose default action ends the script.
            Some(EPIPE) => 128 + 13,
            Some(EFBIG) => 128 + SIGXFSZ,
            _ => self.error(format!(
                "{}: line {line}: echo: write error: {}",
                self.prog.to_string_lossy(),
                io_message(&error)
            )),
        })
    }

    /// The limit on file sizes ends `command`, which the script starts: Bash says so and stops. The
    /// port writes the file itself, so the process number is its own.
    fn over_limit(&mut self, Written(line, command): &Written) -> i32 {
        self.error(format!(
            "{}: line {line}: {:>5} File size limit exceeded{command}",
            self.prog.to_string_lossy(),
            std::process::id()
        ));
        128 + SIGXFSZ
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

        if self.git_program().is_none() {
            return Err(
                self.error("error: no git in an absolute folder of PATH outside this repository")
            );
        }
        let root = self.git_raw(&["rev-parse", "--show-toplevel"], None);
        if root.status != 0 {
            let note = git_environment::unused_repository().unwrap_or_default();
            self.out.stderr.extend(note.into_bytes());
            return Err(self.error("error: not inside a git repository"));
        }
        let root = PathBuf::from(OsString::from_vec(substitution(root.stdout)));
        if let Err(error) = std::env::set_current_dir(&root) {
            return Err(self.argument_error(
                &format!("{}: line 188: cd: ", self.prog.to_string_lossy()),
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
            self.mkdir(&review.root_dir, 325)?;
            for prefix in [
                "current.staging-",
                ".pin.staging-",
                "current.old-",
                ".pin.old-",
            ] {
                for leftover in self.glob_prefix(&review.root_dir, prefix) {
                    self.remove(&[&leftover])?;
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
                self.copy(&manifest, &outgoing.join(MANIFEST), false, &COPY_MANIFEST)?;
            }
        }
        self.mkdir(&review.files, 351)
    }

    fn cleanup(&mut self, review: &Review<'_>) -> Step {
        if let Some(stage) = &review.staging {
            if !stage.done {
                self.remove(&[&stage.root, &stage.pin])?;
            }
        }
        if let Some(outgoing) = &review.outgoing {
            self.remove(&[outgoing])?;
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
                    self.redirect(&path, 614)?;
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
        let mut changed = self.redirect(&path, 637)?;
        self.write(&mut changed, |out| {
            out.write_all(b"branch: ")?;
            out.write_all(&review.branch)?;
            write!(out, "\nbase: {}\nhead: {}\nstage: {}\nwork_item_id: {}\ngenerated: {}\n\n## Diff stat (base -> working tree)\n",
                review.base, review.head, review.stage, review.item_label(), SystemClock.utc_now_stamp())
        })?;
        self.git_redirect(
            &mut changed,
            &STAT,
            &["diff", "--stat", &review.base, "--", "."],
        )?;
        self.write(&mut changed, |out| {
            out.write_all(b"\n## Changed files (name-status, base -> working tree)\n")
        })?;
        self.git_redirect(
            &mut changed,
            &NAME_STATUS,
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
                &LOG,
                &[
                    "log",
                    "--oneline",
                    "--decorate",
                    &format!("{}..HEAD", review.base),
                ],
            )?;
        }
        let mut patch = self.redirect(&review.bundle.join("DIFF.patch"), 649)?;
        self.git_redirect(&mut patch, &DIFF, &["diff", &review.base, "--", "."])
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
        let mut branch = b"  branch:       ".to_vec();
        branch.extend_from_slice(&review.branch);
        let words = [
            b"Bundle ready:".to_vec(),
            format!("  stage:        {}", review.stage).into_bytes(),
            format!("  work_item_id: {}", review.item_label()).into_bytes(),
            branch,
            format!("  base:         {}", review.base).into_bytes(),
            format!("  head:         {}", review.head).into_bytes(),
            format!("  bundle:       {}", review.bundle.display()).into_bytes(),
            format!("  archive:      {}", archive.display()).into_bytes(),
        ];
        for (line, words) in (CLOSING_LINE..).zip(&words) {
            self.echo(line, words)?;
        }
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
        let result = as_python(|| generator_g1::run(&argv));
        let shown = if emit { &result.stdout[..] } else { b"" };
        self.program_output(shown, &result.stderr)?;
        status(result.status)?;
        Ok(result.stdout)
    }

    fn call_fingerprint(&self, args: &[&str]) -> crate::Outcome {
        let args = args.iter().map(OsString::from).collect();
        as_python(|| crate::fingerprint::run("workflow_fingerprint.py", args, self.cwd.as_deref()))
    }

    fn fingerprint(&mut self, args: &[&str]) -> Step {
        let result = self.call_fingerprint(args);
        self.program_output(result.stdout.as_bytes(), result.stderr.as_bytes())?;
        status(result.status)
    }

    fn git_raw(&self, args: &[&str], input: Option<Vec<u8>>) -> GitOutput {
        self.git_run(args, input)
            .unwrap_or_else(|failure| self.not_started(&failure))
    }

    fn git_run(&self, args: &[&str], input: Option<Vec<u8>>) -> Result<GitOutput, RunFailure> {
        let command = GitCommand {
            args: args.iter().map(|arg| (*arg).into()).collect(),
            cwd: self.cwd.clone(),
            cwd_repr: CwdRepr::Str,
            env_remove: Vec::new(),
            env_set: Vec::new(),
            stdin: input,
            timeout: None,
        };
        self.git.run(&command)
    }

    /// The `git` that is started.
    fn git_program(&self) -> Option<OsString> {
        let place = self.cwd.as_deref().unwrap_or(Path::new("."));
        let path = std::env::var_os("PATH");
        let found = HostPrograms::of_shell(place).which("git", path.as_deref());
        found.ok().flatten()
    }

    /// What Bash says and answers when it cannot start `git`: a list of arguments that is too long is
    /// not a missing program.
    fn not_started(&self, failure: &RunFailure) -> GitOutput {
        match failure {
            RunFailure::Spawn(error) if error.errno != SpawnError::ENOENT => {
                let mut text = self
                    .git_program()
                    .unwrap_or_else(|| "git".into())
                    .into_vec();
                text.extend_from_slice(format!(": {}\n", strerror(error.errno)).as_bytes());
                GitOutput::failed(126, &text)
            }
            _ => GitOutput::failed(127, b"git: command not found\n"),
        }
    }

    fn git_checked(&mut self, args: &[&str]) -> Step<Vec<u8>> {
        let result = self.git_raw(args, None);
        self.out.stderr.extend(result.stderr);
        status(result.status)?;
        Ok(result.stdout)
    }

    fn git_redirect(&mut self, out: &mut File, command: &Written, args: &[&str]) -> Step {
        let result = self.git_raw(args, None);
        self.out.stderr.extend(result.stderr);
        match out.write_all(&result.stdout) {
            Err(error) if error.raw_os_error() == Some(EFBIG) => {
                return Err(self.over_limit(command))
            }
            written => self.write(out, |_| written)?,
        }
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
            self.git_run(&args, None)
        } else {
            // The seam stores UTF-8 argv. Git accepts all path bytes through its
            // NUL-delimited pathspec input without using shell quoting.
            args.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
            let input = files
                .iter()
                .flat_map(|file| file.as_bytes().iter().copied().chain([0]))
                .collect();
            self.git_run(&args, Some(input))
        };
        let result = result.unwrap_or_else(|failure| {
            let mut result = self.not_started(&failure);
            let place = format!("{}: line {INTENT_LINE}: ", self.prog.to_string_lossy());
            result.stderr.splice(..0, place.into_bytes());
            result
        });
        if verb == "add" {
            self.out.stderr.extend(result.stderr);
            self.out.stdout.extend(result.stdout);
            if result.status == -SIGXFSZ {
                return Err(self.over_limit(&ADD));
            }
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

#[cfg(test)]
mod output_tests {
    use super::*;

    /// Runs `body` with a stdout that fails with `errno`, or works for 0; gives its result, what
    /// was written and what is still collected.
    fn with_stdout(
        errno: i32,
        body: impl FnOnce(&mut Shell) -> Step,
    ) -> (Step, Vec<(String, String)>, Output) {
        let git = SystemGit::default();
        let mut written = Vec::new();
        let mut sink = |out: &Output| {
            let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
            written.push((text(&out.stderr), text(&out.stdout)));
            match errno {
                0 => Ok(()),
                errno => Err(io::Error::from_raw_os_error(errno)),
            }
        };
        let mut shell = Shell {
            git: &git,
            out: Output::default(),
            sink: &mut sink,
            cwd: None,
            prog: OsStr::new("script"),
        };
        let result = body(&mut shell);
        let left = shell.out;
        (result, written, left)
    }

    #[test]
    fn program_output_is_written_at_once() {
        let (result, written, left) = with_stdout(0, |shell| shell.program_output(b"a\n", b"b\n"));
        assert_eq!(result, Ok(()));
        assert_eq!(written, [("b\n".into(), "a\n".into())]);
        assert!(left.stdout.is_empty() && left.stderr.is_empty());
    }

    #[test]
    fn a_program_that_prints_nothing_writes_nothing() {
        let (result, written, left) = with_stdout(28, |shell| shell.program_output(b"", b"b\n"));
        assert_eq!(result, Ok(()));
        assert!(written.is_empty());
        assert_eq!(left.stderr, b"b\n");
    }

    #[test]
    fn program_output_that_cannot_be_written_stops_the_run() {
        let (result, _, left) = with_stdout(28, |shell| shell.program_output(b"a\n", b""));
        assert_eq!(result, Err(120));
        assert!(left.stdout.is_empty());
        assert_eq!(
            String::from_utf8(left.stderr).unwrap(),
            "Exception ignored while flushing sys.stdout:\nOSError: [Errno 28] No space left on device\n"
        );
    }

    #[test]
    fn an_echo_ends_as_in_bash() {
        for (errno, status, stderr) in [
            (0, Ok(()), ""),
            (
                28,
                Err(1),
                "script: line 1177: echo: write error: No space left on device\n",
            ),
            (EPIPE, Err(141), ""),
            (EFBIG, Err(153), ""),
        ] {
            let (result, written, left) =
                with_stdout(errno, |shell| shell.echo(CLOSING_LINE, b"Bundle ready:"));
            assert_eq!(result, status, "{errno}");
            assert_eq!(written, [(String::new(), "Bundle ready:\n".into())]);
            assert_eq!(String::from_utf8(left.stderr).unwrap(), stderr);
        }
    }

    #[test]
    fn a_file_over_the_size_limit_ends_the_script_as_in_bash() {
        let mut file = File::open("/dev/null").unwrap();
        let too_large = |_: &mut File| Err(io::Error::from_raw_os_error(EFBIG));
        let (result, _, left) = with_stdout(0, |shell| shell.write(&mut file, too_large));
        assert_eq!(result, Err(153));
        assert!(left.stderr.is_empty());

        let (result, _, left) = with_stdout(0, |shell| Err(shell.over_limit(&COPY_CHANGED)));
        assert_eq!(result, Err(153));
        let stderr = String::from_utf8(left.stderr).unwrap();
        let number = format!("{:>5}", std::process::id());
        assert_eq!(
            stderr.replace(&number, "N"),
            "script: line 753: N File size limit exceededcp -- \"$path\" \"$FILES_DIR/$path\"\n"
        );
    }

    struct Refusing(i32);

    impl GitRunner for Refusing {
        fn run(&self, _: &GitCommand) -> Result<GitOutput, RunFailure> {
            Err(RunFailure::Spawn(SpawnError {
                errno: self.0,
                filename_repr: String::new(),
            }))
        }
    }

    #[test]
    fn too_many_untracked_names_are_not_a_missing_git() {
        for (errno, status, text) in [
            (7, 126, "/git: Argument list too long\n"),
            (SpawnError::ENOENT, 127, " git: command not found\n"),
        ] {
            let mut shell = Shell {
                git: &Refusing(errno),
                out: Output::default(),
                sink: &mut |_| unreachable!(),
                cwd: None,
                prog: OsStr::new("script"),
            };
            assert_eq!(shell.index_intent("add", &["a".into()]), Err(status));
            let stderr = String::from_utf8(shell.out.stderr).unwrap();
            assert!(stderr.starts_with("script: line 273: "), "{stderr}");
            assert!(stderr.ends_with(text), "{stderr}");
        }
    }
}
