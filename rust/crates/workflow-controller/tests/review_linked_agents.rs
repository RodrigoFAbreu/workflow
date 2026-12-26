//! `LinkedAgentsCopyTest` of the Controller's `tests/test_review_job.py`: a worktree whose `.agents` is a
//! link cannot be copied for a review, whichever of its entries the harness would not load. The parity
//! case `c17a-copy-errors` has the entry `.agents/skills`, with the entries of Codex together; here each
//! one is asked alone.

mod scratch_repo;

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::symlink;

use scratch_repo::{git, Folder};
use workflow_controller::errors::ErrorKind;
use workflow_controller::review::{build_copy, settle_job_dir, ReviewError};
use workflow_controller::runtime::Raised;
use workflow_controller::value::Value;
use workflow_platform::process::Interrupts;

#[test]
fn a_linked_agents_folder_is_refused_for_each_entry_that_is_taken_out() {
    let folder = Folder::new();
    let repo = folder.path().join("repo");
    folder.write("repo/tracked.txt", "v1\n");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let real = folder.path().join("agents-real");
    folder.write("agents-real/skills/f.txt", "skills");
    folder.write("agents-real/plugins/f.txt", "plugins");
    symlink(&real, repo.join(".agents")).unwrap();
    let runtime = repo.join(".controller/runtime");
    fs::create_dir_all(&runtime).unwrap();
    let job = OsStr::new("jobx");
    for entry in [".agents/skills", ".agents/plugins"] {
        let done = build_copy(&repo, &runtime, job, &[entry], &Interrupts::never());
        let Err(ReviewError::Raised(Raised::Refusal(error))) = done else {
            panic!("{entry}: {done:?}");
        };
        assert_eq!(error.kind, ErrorKind::RuntimeContainmentError, "{entry}");
        assert!(
            error.message.contains("is a symbolic link"),
            "{entry}: {}",
            error.message
        );
        let text = |name: &str| {
            let found = error.evidence.iter().find(|(key, _)| key == name);
            match found {
                Some((_, Value::Str(text))) => text.clone(),
                other => panic!("{entry}: {name} is {other:?}"),
            }
        };
        assert!(text("path").ends_with(entry), "{entry}: {}", text("path"));
        assert!(
            text("link").ends_with("/tree/.agents"),
            "{entry}: {}",
            text("link")
        );
        settle_job_dir(&runtime, job, true).unwrap();
        assert!(!runtime.join("reviews/jobx/tree").exists(), "{entry}");
    }
    assert_eq!(
        fs::read_to_string(real.join("skills/f.txt")).unwrap(),
        "skills"
    );
    assert_eq!(
        fs::read_to_string(real.join("plugins/f.txt")).unwrap(),
        "plugins"
    );
}
