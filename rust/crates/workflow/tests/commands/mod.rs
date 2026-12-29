//! A repository in which the commands of the Workflow have something to do.

use std::process::Output;

pub const STATE: &str = "docs/ai-workflow/WORKFLOW_STATE.json";
const GENERATOR: &str = r#"import hashlib, os, subprocess
subprocess.run(["git", "--version"], stdout=subprocess.DEVNULL)
with open("docs/ROADMAP.md", "w") as page:
    page.write("<!-- backlog-sha256: " + os.environ["WORKFLOW_BACKLOG_SHA256"] + " -->\n")
"#;
const BACKLOG: &str =
    "version: 1\nitems:\n  - id: wi\n    title: A title\n    status: next\n    order: 1\n";
pub const CONFIG: &str =
    r#"{"backlog": {"file": "docs/backlog.yaml", "generator": ["python3", "tools/page.py"]}}"#;

/// The files of the repository.
pub fn files() -> Vec<(&'static str, &'static str)> {
    vec![
        (".gitignore", ".ai-review/\n"),
        ("docs/ai-workflow/WORKFLOW_CONFIG.json", CONFIG),
        ("docs/backlog.yaml", BACKLOG),
        ("tools/page.py", GENERATOR),
        (
            STATE,
            r#"{"schema_version": 1, "active_work_item_id": "wi",
                    "work_items": {"wi": {"base_commit": "HEAD", "phase": "PLANNING"}}}"#,
        ),
        (
            "scripts/prepare-ai-review.sh",
            "#!/usr/bin/env sh\ngit --version >/dev/null\necho 'after git' >&2\nexit 3\n",
        ),
    ]
}

pub fn shown(done: &Output) -> String {
    // Without the line that holds the time.
    let text = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        let lines = text.lines().map(|line| match line.split_once(" (20") {
            Some((name, _)) => name,
            None => line,
        });
        lines.collect::<Vec<_>>().join("\n")
    };
    format!(
        "{:?}\n{}\n{}",
        done.status.code(),
        text(&done.stdout),
        text(&done.stderr)
    )
}
