//! `retention-cleanup` with the frozen `workflow_retention.py`, in a scratch home and a
//! scratch repository. Only the script's question to the forge is answered by the test.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use workflow_manager::release::{CLAUDE_TEMPLATE, GITIGNORE_TEMPLATE, STATE_TEMPLATES};

#[path = "../../workflow-core/tests/frozen/mod.rs"]
mod frozen;

/// Started as the release's script: the real one, with the answers of its two seams.
const DRIVER: &str = r#"import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "engine"))
sys.modules.pop("workflow_retention", None)
import workflow_retention


def resolve(repo_root):
    return {"path": "/usr/bin/gh", "sha256": "0" * 64}


def run(argv, timeout):
    commit = argv[argv.index("--search") + 1]
    url = "https://github.com/" + argv[argv.index("--repo") + 1] + "/pull/7"
    return json.dumps([{"number": 7, "url": url, "state": "MERGED", "headRefOid": commit}])


sys.exit(workflow_retention.main(sys.argv[1:], run=run, resolve=resolve))
"#;
const VERSION: &str = "2.30.0";
const POLICY: &str = r#"{"schema_version":1,"mode":"cleanup","thresholds":{"finished_items":3}}"#;
const NO_PINS: &str = r#"{"schema_version":1,"repository":"a/b","releases":{}}"#;
const ITEMS: u32 = 7;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sh(script: &str, folder: &Path) -> String {
    let done = Command::new("/bin/sh")
        .args(["-ec", script])
        .current_dir(folder)
        .envs([("GIT_CONFIG_GLOBAL", "/dev/null")])
        .output()
        .unwrap();
    assert!(done.status.success(), "{script}: {done:?}");
    String::from_utf8(done.stdout).unwrap()
}

/// Why this machine cannot run the script, if it cannot.
fn missing() -> Option<&'static str> {
    let works = |program: &str, arguments: &[&str]| {
        let done = Command::new(program).args(arguments).output();
        done.is_ok_and(|done| done.status.success())
    };
    if !works("zstd", &["--version"]) {
        return Some("zstd is not on the PATH");
    }
    let recent = "import sys; sys.exit(sys.version_info < (3, 11))";
    if !works("python3", &["-c", recent]) {
        return Some("there is no python3 of 3.11 or later");
    }
    frozen::scripts()
        .is_none()
        .then_some("the frozen Python is unavailable")
}

impl Scratch {
    /// The release as a source holds it, and the repository `target` with an adopted policy and
    /// finished items. `origin` is its remote.
    fn new(name: &str, origin: Option<&str>) -> Scratch {
        let folder = std::env::temp_dir().join(format!("wm-engine-{name}-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        let scratch = Scratch(folder);
        scratch.release();
        scratch.put("pins.json", NO_PINS);
        scratch.put("target/README.md", "a file\n");
        scratch.put("target/.gitignore", ".ai-review/\n");
        fs::create_dir(scratch.0.join("home")).unwrap();
        sh("git init -q target", &scratch.0);
        scratch.good(&["--release-version", VERSION, "bootstrap", "target"]);

        let mut items = Vec::new();
        for n in 1..=ITEMS {
            items.push(format!(
                r#""item-{n}":{{"phase":"MILESTONE_COMPLETE","work_item_type":"process",
                "governing_workflow_version":"2.2","reviewed_implementation_head":"{n:040x}",
                "last_transition":"2026-10-{n:02}T00:00:00Z"}}"#
            ));
            let review = format!("target/.ai-review/item-{n}/REVIEW.md");
            scratch.put(&review, &format!("review {n}\n"));
        }
        let state = format!(
            r#"{{"schema_version":1,"active_work_item_id":null,"work_item_type":null,
            "work_items":{{{}}}}}"#,
            items.join(",")
        );
        scratch.put("target/docs/ai-workflow/WORKFLOW_STATE.json", &state);
        scratch.put("target/.workflow-manager/retention-policy.json", POLICY);
        let preview = scratch.good(&["adopt-retention-policy", "target"]);
        let sentence = preview.lines().last().unwrap().trim();
        scratch.good(&["adopt-retention-policy", "target", "--confirm", sentence]);
        if let Some(origin) = origin {
            sh(
                &format!("git -C target remote add origin {origin}"),
                &scratch.0,
            );
        }
        let commit =
            "git -C target add -A; git -C target -c user.name=t -c user.email=t@example.com \
                      commit -q -m state";
        sh(commit, &scratch.0);
        scratch
    }

    fn put(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn release(&self) {
        let frozen = frozen::scripts().unwrap();
        let read = |name: &str| fs::read_to_string(frozen.join(name)).unwrap();
        let installed = |name: &str| format!("scripts/{name}");
        let (engine, forge) = (read("workflow_retention.py"), read("workflow_forge.py"));
        let files = [
            (installed("workflow_retention.py"), DRIVER),
            (installed("workflow_forge.py"), &forge),
            (installed("engine/workflow_retention.py"), &engine),
            (installed("engine/workflow_forge.py"), &forge),
        ];
        let top = format!("workflow-{VERSION}");
        let record = |folder: &str, path: &str, text: &str| {
            self.put(&format!("{top}/{folder}/{path}"), text);
            let file = self.0.join(format!("{top}/{folder}/{path}"));
            let sum = sh(&format!("sha256sum '{}'", file.display()), &self.0);
            format!(
                r#"{{"target_path":"{path}","location":"{folder}/{path}","sha256":"{}","size":{},
                "executable":false,"category":"distribution","rule":"r","rationale":"r",
                "derivation":"d"}}"#,
                &sum[..64],
                text.len()
            )
        };
        let artifacts = files.map(|(path, text)| record("payload", &path, text));
        let named = STATE_TEMPLATES.iter().copied();
        let templates: Vec<String> = named
            .chain([GITIGNORE_TEMPLATE, CLAUDE_TEMPLATE])
            .map(|path| record("templates", path, "x\n<!-- workflow-manager:end -->\n"))
            .collect();
        let manifest = format!(
            r#"{{"schema_version":1,"workflow_version":"{VERSION}","upstream":{{}},
            "artifacts":[{}],"templates":[{}],"exclusions":[]}}"#,
            artifacts.join(","),
            templates.join(",")
        );
        self.put(&format!("{top}/manifest.json"), &manifest);
        let pack = format!(
            "chmod -R u=rwX,go=rX {top}; mkdir -p source/{VERSION}; \
             tar -czf source/{VERSION}/{top}.tar.gz {top}; \
             cp {top}/manifest.json source/{VERSION}/{top}.manifest.json; \
             cd source/{VERSION}; sha256sum {top}.manifest.json {top}.tar.gz > SHA256SUMS"
        );
        sh(&pack, &self.0);
    }

    fn manager(&self, arguments: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_workflow-manager-parity-cli"))
            .args(["--pins", "pins.json"])
            .args(["--release-source", "source", "--release-cache", "cache"])
            .args(arguments)
            .current_dir(&self.0)
            .env("HOME", self.0.join("home"))
            .env_remove("XDG_STATE_HOME")
            .env_remove("WORKFLOW_MANAGER_PINNED_ONLY")
            .output()
            .unwrap()
    }

    fn good(&self, arguments: &[&str]) -> String {
        let done = self.manager(arguments);
        assert!(done.status.success(), "{arguments:?}: {done:?}");
        String::from_utf8(done.stdout).unwrap()
    }

    /// The names in a folder; none when there is no folder.
    fn names(&self, folder: &str) -> Vec<String> {
        let entries = fs::read_dir(self.0.join(folder)).into_iter().flatten();
        let name = |entry: std::io::Result<fs::DirEntry>| entry.unwrap().file_name();
        let mut names: Vec<_> = entries
            .map(|entry| name(entry).into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn git(&self) -> String {
        let ask = "git -C target rev-parse HEAD; git -C target status --porcelain; \
                   git -C target ls-files -s";
        sh(ask, &self.0)
    }
}

/// The sentence of a preview's `next:` line.
fn quoted(preview: &str) -> String {
    let line = preview.lines().find(|line| line.contains("--confirm \""));
    line.unwrap().split('"').nth(1).unwrap().to_owned()
}

const STORE: &str = "home/.local/share/workflow-archive/example";
const REVIEWS: &str = "target/.ai-review";
const ORIGIN: Option<&str> = Some("https://github.com/octo/example.git");

#[test]
fn it_archives_verifies_and_removes() {
    if let Some(why) = missing() {
        eprintln!("skipped: {why}");
        return;
    }
    let scratch = Scratch::new("run", ORIGIN);
    let before = scratch.git();
    let preview = scratch.good(&["retention-cleanup", "target"]);
    assert!(scratch.names(STORE).is_empty(), "the preview wrote");
    assert_eq!(scratch.names(REVIEWS).len(), ITEMS as usize);

    let sentence = quoted(&preview);
    let done = scratch.good(&["retention-cleanup", "target", "--confirm", &sentence]);
    assert!(done.contains("retention cleanup: done, "), "{done}");
    let removed: Vec<&str> = done
        .lines()
        .filter(|line| line.ends_with(", removed"))
        .map(|line| line.trim_start().split([' ', ':']).nth(1).unwrap())
        .collect();
    assert!(!removed.is_empty(), "{done}");
    assert_eq!(removed[0], "item-1", "the oldest is first");
    let (stored, left) = (scratch.names(STORE), scratch.names(REVIEWS));
    for item in &removed {
        assert!(stored.contains(&format!("{item}.tar.zst")), "{stored:?}");
        assert!(!left.contains(&(*item).to_owned()), "{left:?}");
        let list = format!("zstd -dc '{STORE}/{item}.tar.zst' | tar -xO");
        let kept = sh(&list, &scratch.0);
        let own = format!("review {}\n", item.trim_start_matches("item-"));
        assert!(kept.contains(&own), "{kept}");
    }
    assert_eq!(left.len() + removed.len(), ITEMS as usize);
    assert!(stored.contains(&"index.jsonl".to_owned()));
    assert_eq!(scratch.git(), before);
    let again = scratch.good(&["retention-cleanup", "target"]);
    assert!(
        again.contains("retention cleanup: nothing to do"),
        "{again}"
    );
}

/// The real refusals stop the run, and the folder stays.
#[test]
fn a_damaged_archive_is_never_followed_by_a_removal() {
    if let Some(why) = missing() {
        eprintln!("skipped: {why}");
        return;
    }
    let scratch = Scratch::new("damaged", ORIGIN);
    let sentence = quoted(&scratch.good(&["retention-cleanup", "target"]));
    // The first item is archived, and its folder changes afterwards.
    let archive =
        "cd target; HOME=\"$PWD/../home\" python3 -I scripts/workflow_retention.py archive \
                   item-1 --apply --json --repo-root \"$PWD\"";
    sh(archive, &scratch.0);
    let old = scratch.manager(&["retention-cleanup", "target", "--confirm", &sentence]);
    assert_eq!(old.status.code(), Some(2), "{old:?}");

    let preview = scratch.good(&["retention-cleanup", "target"]);
    assert!(
        preview.contains("item-1: 0 MiB, remove only (already archived)"),
        "{preview}"
    );
    scratch.put("target/.ai-review/item-1/REVIEW.md", "changed\n");
    let sentence = quoted(&preview);
    let done = scratch.manager(&["retention-cleanup", "target", "--confirm", &sentence]);
    assert_eq!(done.status.code(), Some(1), "{done:?}");
    let said = String::from_utf8(done.stdout).unwrap();
    assert!(said.contains("  1. item-1: stopped at verify"), "{said}");
    assert!(said.contains("item-1's folder is untouched"), "{said}");
    assert_eq!(scratch.names(REVIEWS).len(), ITEMS as usize);
}

#[test]
fn it_refuses_for_want_of_an_origin() {
    if let Some(why) = missing() {
        eprintln!("skipped: {why}");
        return;
    }
    let scratch = Scratch::new("origin", None);
    let done = scratch.manager(&["retention-cleanup", "target"]);
    assert_eq!(done.status.code(), Some(2), "{done:?}");
    assert!(done.stdout.is_empty());
    let said = String::from_utf8(done.stderr).unwrap();
    assert!(said.contains("error: repository_unknown: "), "{said}");
}

/// It is refused before the target is looked at, but after the check of the arguments.
#[test]
fn the_unattended_run_is_not_ported_yet() {
    let folder = std::env::temp_dir().join(format!("wm-engine-none-{}", std::process::id()));
    fs::create_dir(&folder).unwrap();
    let scratch = Scratch(folder);
    scratch.put("pins.json", NO_PINS);
    let done = scratch.manager(&["retention-cleanup", "absent", "--unattended"]);
    assert_eq!(done.status.code(), Some(70), "{done:?}");
    assert!(done.stdout.is_empty());
    let confirmed = [
        "retention-cleanup",
        "absent",
        "--unattended",
        "--confirm",
        "x",
    ];
    assert_eq!(scratch.manager(&confirmed).status.code(), Some(2));
    assert_eq!(scratch.names("."), ["pins.json"]);
}
