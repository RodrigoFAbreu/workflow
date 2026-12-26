//! `retention-cleanup` with the frozen `workflow_retention.py`, in a scratch home and a
//! scratch repository. Only the script's question to the forge is answered by the test.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use workflow_pyvalue::value::{loads, Value};

use workflow_manager::release::{CLAUDE_TEMPLATE, GITIGNORE_TEMPLATE, STATE_TEMPLATES};

#[path = "../../workflow-core/tests/frozen/mod.rs"]
mod frozen;

/// Started as the release's script: the real one, with the answers of its two seams. The file
/// `hook` in the home names one call, and what comes before it: a shell command, or `hang`, which
/// waits for SIGTERM and then says in `ended` who ended and whether it still had its file.
const DRIVER: &str = r#"import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

HOME = Path(os.environ["HOME"])
with open(HOME / "started", "a") as started:
    print(os.path.realpath(__file__), sys.argv[1], file=started)


def ending(*_):
    time.sleep(0.5)
    (HOME / "ended").write_text(f"{os.getpid()} {os.path.isfile(__file__)}")
    sys.exit(0)


if (HOME / "hook").exists():
    wanted, _, action = (HOME / "hook").read_text().partition("\n")
    call = sys.argv[1] + (" --apply" if "--apply" in sys.argv else "")
    if wanted == call and action == "hang":
        signal.signal(signal.SIGTERM, ending)
        (HOME / "hangs").touch()
        while True:
            time.sleep(1)
    elif wanted == call:
        subprocess.run(["/bin/sh", "-ec", action], cwd=HOME, check=True)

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
const UNATTENDED: &str = r#"{"schema_version":1,"mode":"cleanup","thresholds":{"finished_items":2},
    "unattended":{"cleanup":true,"prune":true,"keep_recent":3,"ttl_days":30,"prune_max_per_run":5}}"#;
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

/// Why this machine cannot run the script, if it cannot; under CI that is a failure.
fn missing() -> Option<&'static str> {
    let why = lacks();
    let ci = ["CI", "GITHUB_ACTIONS"]
        .iter()
        .any(|key| std::env::var(key).as_deref() == Ok("true"));
    assert!(!ci || why.is_none(), "{why:?}");
    why
}

fn lacks() -> Option<&'static str> {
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
        Scratch::with_policy(name, origin, POLICY)
    }

    fn with_policy(name: &str, origin: Option<&str>, policy: &str) -> Scratch {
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
        scratch.put("target/.workflow-manager/retention-policy.json", policy);
        let preview = scratch.good(&["adopt-retention-policy", "target"]);
        let mut lines = preview.lines().map(str::trim);
        let sentence = lines.rfind(|line| line.starts_with("Adopt the ")).unwrap();
        scratch.good(&["adopt-retention-policy", "target", "--confirm", sentence]);
        if let Some(origin) = origin {
            sh(
                &format!("git -C target remote add origin {origin}"),
                &scratch.0,
            );
        }
        let commit = "git -C target add -A; \
                      git -C target -c maintenance.auto=false -c gc.auto=0 \
                      -c user.name=t -c user.email=t@example.com commit -q -m state";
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
        self.command(arguments).output().unwrap()
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_workflow-manager-parity-cli"));
        command
            .args(["--pins", "pins.json"])
            .args(["--release-source", "source", "--release-cache", "cache"])
            .args(arguments)
            .current_dir(&self.0)
            .env("HOME", self.0.join("home"))
            .env_remove("XDG_STATE_HOME")
            .env_remove("WORKFLOW_MANAGER_PINNED_ONLY");
        command
    }

    /// The archives in the store.
    fn stored(&self) -> Vec<String> {
        let mut names = self.names(STORE);
        names.retain(|name| name.ends_with(".tar.zst"));
        names
    }

    fn make_old(&self, item: &str, days: u32) {
        sh(
            &format!("touch -c -d '{days} days ago' '{STORE}/{item}.tar.zst'"),
            &self.0,
        );
    }

    /// The step, the result and the item of each audit line.
    fn audit(&self) -> Vec<[String; 3]> {
        let path = "home/.local/state/workflow-manager/retention-audit.jsonl";
        let text = fs::read_to_string(self.0.join(path)).unwrap();
        let line = |line: &str| {
            let line = loads(line).unwrap();
            ["step", "result", "item_id"].map(|key| match line.get(key) {
                Some(Value::Str(text)) => text.clone(),
                _ => "-".to_owned(),
            })
        };
        text.lines().map(line).collect()
    }

    /// The calls since the last look were `verbs`, all of one copy of the script, which was
    /// outside the repository and is gone.
    fn one_copy(&self, verbs: &[&str]) {
        let log = self.0.join("home/started");
        let text = fs::read_to_string(&log).unwrap();
        fs::remove_file(log).unwrap();
        let mut copies = Vec::new();
        let mut made = Vec::new();
        for line in text.lines() {
            let (copy, verb) = line.rsplit_once(' ').unwrap();
            copies.push(copy);
            made.push(verb);
        }
        copies.dedup();
        made.sort_unstable();
        made.dedup();
        assert_eq!(made, verbs);
        assert_eq!(copies.len(), 1, "{copies:?}");
        let target = fs::canonicalize(self.0.join("target")).unwrap();
        assert!(!Path::new(copies[0]).starts_with(target), "{copies:?}");
        assert!(!Path::new(copies[0]).exists(), "{copies:?}");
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

const RUN: [&str; 3] = ["retention-cleanup", "target", "--unattended"];

fn lines(audit: &[[String; 3]]) -> Vec<String> {
    audit.iter().map(|line| line.join(" ")).collect()
}

#[test]
fn it_cleans_and_prunes_unattended() {
    if let Some(why) = missing() {
        eprintln!("skipped: {why}");
        return;
    }
    let scratch = Scratch::with_policy("unattended", ORIGIN, UNATTENDED);
    // Only the release's copy of the script is started, and it loads none of these.
    let own = "open(__file__ + '.loaded', 'w').close()\n";
    let argparse = "target/scripts/argparse.py";
    scratch.put(argparse, own);
    let before = scratch.git();
    let done = scratch.good(&RUN);
    scratch.one_copy(&["archive", "remove", "report"]);
    let stored = scratch.stored();
    assert!(stored.len() > 2, "{done}");
    let total = format!("done, {0} of {0} items", stored.len());
    assert!(done.contains(&total), "{done}");
    assert!(done.contains("retention prune: nothing to prune"), "{done}");
    let left = scratch.names(REVIEWS);
    assert_eq!(left.len() + stored.len(), ITEMS as usize);
    let mut told = vec!["plan started -".to_owned()];
    for n in 1..=stored.len() {
        let steps = ["archive", "verify", "remove"];
        told.extend(steps.map(|step| format!("{step} ok item-{n}")));
    }
    assert_eq!(lines(&scratch.audit()), told);

    // The archive that is not old enough stays.
    scratch.make_old("item-1", 90);
    scratch.make_old("item-2", 60);
    scratch.make_old("item-3", 10);
    let done = scratch.good(&[RUN[0], RUN[1], RUN[2], "--json"]);
    let document = loads(&done).unwrap();
    let text = |key: &str| document.get(key).cloned();
    assert_eq!(text("outcome"), Some(Value::Str("nothing-to-do".into())));
    let pruned = document.get("prune").unwrap();
    let ids = ["item-1", "item-2"].map(|id| Value::Str(id.into()));
    assert_eq!(pruned.get("ids"), Some(&Value::List(ids.to_vec())));
    assert_eq!(scratch.stored(), &stored[2..]);
    scratch.one_copy(&["prune", "report"]);
    told.extend(["prune started -", "prune ok item-1", "prune ok item-2"].map(str::to_owned));
    assert_eq!(lines(&scratch.audit()), told);
    assert_eq!(scratch.names(REVIEWS), left);
    assert_eq!(scratch.git(), before);
    assert!(!scratch.0.join(format!("{argparse}.loaded")).exists());
}

/// The script looks at each archive again at every call.
#[test]
fn an_archive_that_became_young_is_not_pruned() {
    if let Some(why) = missing() {
        eprintln!("skipped: {why}");
        return;
    }
    let scratch = Scratch::with_policy("young", ORIGIN, UNATTENDED);
    scratch.good(&RUN);
    let stored = scratch.stored();
    for (item, days) in [("item-1", 90), ("item-2", 60), ("item-3", 40)] {
        scratch.make_old(item, days);
    }
    let touch = |days: u32| {
        let store = STORE.strip_prefix("home/").unwrap();
        format!("touch -c -d '{days} days ago' '{store}/item-2.tar.zst'")
    };
    let refused = |hook: &str| {
        scratch.put("home/hook", hook);
        let done = scratch.manager(&RUN);
        let said = String::from_utf8(done.stderr).unwrap();
        assert!(said.contains("not_prunable"), "{said}");
        (done.status.code(), lines(&scratch.audit()).pop().unwrap())
    };

    let (code, last) = refused(&format!("prune\n{}", touch(5)));
    assert_eq!((code, &last[..]), (Some(2), "prune refused -"));
    assert_eq!(scratch.stored(), stored);

    // Before the first apply: that one succeeds, and the second is refused.
    scratch.make_old("item-2", 60);
    let (code, last) = refused(&format!("prune --apply\n{}", touch(5)));
    assert_eq!((code, &last[..]), (Some(1), "prune failed item-2"));
    assert_eq!(scratch.stored(), &stored[1..]);

    // Another age that is old enough changes nothing.
    scratch.make_old("item-2", 60);
    scratch.put("home/hook", &format!("prune\n{}", touch(45)));
    scratch.good(&RUN);
    assert_eq!(scratch.stored(), &stored[3..]);
}

/// A script that is still ending may read its own file.
#[test]
fn the_copy_of_the_script_stays_until_the_script_has_ended() {
    if let Some(why) = missing() {
        eprintln!("skipped: {why}");
        return;
    }
    let scratch = Scratch::with_policy("copy", ORIGIN, UNATTENDED);
    let interrupted = |arguments: &[&str], call: &str| {
        scratch.put("home/hook", &format!("{call}\nhang"));
        let mut command = scratch.command(arguments);
        // Whatever started this program may ignore the signal, but the Manager handles it.
        let run = command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let run = run.spawn().unwrap();
        let end = Instant::now() + Duration::from_secs(60);
        while !scratch.0.join("home/hangs").exists() {
            assert!(Instant::now() < end, "{call} was never made");
            std::thread::sleep(Duration::from_millis(10));
        }
        sh(&format!("kill -INT {}", run.id()), &scratch.0);
        let done = run.wait_with_output().unwrap();
        let ended = fs::read_to_string(scratch.0.join("home/ended")).unwrap();
        let (pid, had_its_file) = ended.split_once(' ').unwrap();
        assert_eq!(had_its_file, "True", "{call}");
        assert!(!Path::new("/proc").join(pid).exists(), "{call}");
        sh("rm home/hook home/hangs home/ended", &scratch.0);
        done.status.code()
    };
    let sentence = quoted(&scratch.good(&["retention-cleanup", "target"]));
    let confirmed = ["retention-cleanup", "target", "--confirm", &sentence];
    assert_eq!(interrupted(&confirmed, "archive --apply"), Some(1));
    // Nothing has started, so the Ctrl-C ends the program.
    let status = ["status", "--retention", "target"];
    assert_eq!(interrupted(&status, "report"), None);
    assert_eq!(interrupted(&RUN, "report"), None);
    for call in ["archive --apply", "remove", "remove --apply"] {
        assert_eq!(interrupted(&RUN, call), Some(1), "{call}");
        let last = lines(&scratch.audit()).pop().unwrap();
        assert!(last.ends_with(" interrupted item-1"), "{last}");
    }
    scratch.good(&RUN);
    let stored = scratch.stored();
    scratch.make_old("item-1", 90);
    assert_eq!(interrupted(&RUN, "prune"), Some(2));
    assert_eq!(interrupted(&RUN, "prune --apply"), Some(1));
    assert_eq!(scratch.stored(), stored);
    scratch.good(&RUN);
    assert_eq!(scratch.stored(), &stored[1..]);
}
